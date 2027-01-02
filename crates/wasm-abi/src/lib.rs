//! Isolated linear-memory FFI runtime for `moonwater-abi-v1`, `moonwater-abi-v2`,
//! `moonwater-stream-v1`, and `moonwater-stream-v2`.
//!
//! Contracts:
//! - `specs/types/moonwater-abi-v1.md` (approved in ADR-0002)
//! - `specs/types/moonwater-abi-v2.md` (approved in ADR-0007)
//! - `specs/types/moonwater-stream-v1.md` (approved in ADR-0013)
//! - `specs/types/moonwater-stream-v2.md` (approved in ADR-0026)
//!
//! License: `MIT OR Apache-2.0`.
//!
//! This crate owns the single `unsafe` WebAssembly linear-memory boundary so
//! that scientific microtool crates remain `#![forbid(unsafe_code)]` and
//! cleanly copy-pasteable.

use std::alloc::{alloc, dealloc, Layout};
use std::cell::RefCell;
use std::fmt::Write as _;

/// `moonwater-abi-v1` version identifier returned by `mw_abi_version`.
pub const ABI_VERSION: u32 = 1;
/// `moonwater-abi-v2` version identifier returned by `mw_abi_version`.
pub const ABI_VERSION_V2: u32 = 2;
/// `moonwater-stream-v1` version identifier returned by `mw_stream_abi_version`.
pub const STREAM_ABI_VERSION: u32 = 1;
/// `moonwater-stream-v2` version identifier returned by `mw_stream_abi_version`.
pub const STREAM_ABI_VERSION_V2: u32 = 2;

/// Execution succeeded; output buffer holds canonical result bytes.
pub const STATUS_OK: u32 = 0;
/// Scientific or format input rejection; output buffer holds structured JSON.
pub const STATUS_INPUT: u32 = 2;
/// Invalid configuration or ABI protocol error; output buffer holds structured JSON.
pub const STATUS_CONFIG: u32 = 3;
/// Execution resource or arithmetic limit exceeded; output buffer holds structured JSON.
pub const STATUS_LIMIT: u32 = 4;
/// Additive ADR-0038 spill-sort status: output buffer holds one sorted temporary run ready to spill.
pub const STATUS_SPILL_RUN_READY: u32 = 10;
/// Additive ADR-0038 demand-merge status: output buffer holds `{"shardIndex":N}` requesting next chunk.
pub const STATUS_NEED_SHARD: u32 = 11;
/// Additive ADR-0038 demand-merge status: output buffer holds an emitted BGZF chunk; call `mw_merge_step` again.
pub const STATUS_OUTPUT_CHUNK: u32 = 12;
/// Additive ADR-0038 spill-sort finish status: output buffer holds the final spilled run (empty if none remaining) and host must merge spilled runs.
pub const STATUS_FINAL_SPILL_RUN: u32 = 13;

/// Maximum single allocation permitted through `mw_alloc` (16 MiB).
pub const MAX_ALLOC_BYTES: usize = 16 * 1024 * 1024;

/// Non-null sentinel returned for zero-length allocations.
const ZERO_LEN_SENTINEL: u32 = 1;

/// Structured error returned by a tool handler to the ABI boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiError {
    pub status: u32,
    pub kind: &'static str,
    pub message: String,
    pub line: Option<u64>,
    pub record: Option<u64>,
}

impl AbiError {
    pub fn input(
        kind: &'static str,
        message: impl Into<String>,
        line: Option<u64>,
        record: Option<u64>,
    ) -> Self {
        Self {
            status: STATUS_INPUT,
            kind,
            message: message.into(),
            line,
            record,
        }
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::config_kind("invalid_config", message)
    }

    pub fn config_kind(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: STATUS_CONFIG,
            kind,
            message: message.into(),
            line: None,
            record: None,
        }
    }

    pub fn limit(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: STATUS_LIMIT,
            kind,
            message: message.into(),
            line: None,
            record: None,
        }
    }

    /// Canonical JSON representation with keys sorted lexicographically.
    pub fn to_canonical_json(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push('{');
        let _ = write!(out, "\"kind\":{}", json_string(self.kind));
        if let Some(line) = self.line {
            let _ = write!(out, ",\"line\":{line}");
        }
        let _ = write!(out, ",\"message\":{}", json_string(&self.message));
        if let Some(record) = self.record {
            let _ = write!(out, ",\"record\":{record}");
        }
        out.push('}');
        out.into_bytes()
    }
}

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static STREAM_SESSION: RefCell<Option<ActiveStreamSession>> = const { RefCell::new(None) };
    static DEMAND_MERGE_SESSION: RefCell<Option<Box<dyn DemandMergeSession>>> = const { RefCell::new(None) };
    static SPILL_SORT_SESSION: RefCell<Option<Box<dyn SpillSortSession>>> = const { RefCell::new(None) };
}

fn set_output(bytes: Vec<u8>) {
    OUTPUT.with(|cell| {
        *cell.borrow_mut() = bytes;
    });
}

fn take_output_buf() -> Vec<u8> {
    OUTPUT.with(|cell| {
        let mut buf = std::mem::take(&mut *cell.borrow_mut());
        buf.clear();
        buf
    })
}

fn clear_stream_session() {
    STREAM_SESSION.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// Pointer to the most recent output buffer. Stable until the next ABI call.
pub fn output_ptr() -> u32 {
    OUTPUT.with(|cell| {
        let buf = cell.borrow();
        if buf.is_empty() {
            0
        } else {
            buf.as_ptr() as usize as u32
        }
    })
}

/// Byte length of the most recent output buffer.
pub fn output_len() -> u32 {
    OUTPUT.with(|cell| cell.borrow().len() as u32)
}

/// Clone the bytes currently stored in the module output buffer.
///
/// Useful for native and WASI tests without raw pointer reconstruction.
pub fn output_bytes() -> Vec<u8> {
    OUTPUT.with(|cell| cell.borrow().clone())
}

/// Allocate `len` bytes with alignment 1 in linear memory.
///
/// Returns `0` if `len` exceeds [`MAX_ALLOC_BYTES`] or allocation fails, and
/// returns a non-null sentinel for `len == 0`.
pub fn abi_alloc(len: u32) -> u32 {
    let size = len as usize;
    if size == 0 {
        return ZERO_LEN_SENTINEL;
    }
    if size > MAX_ALLOC_BYTES {
        return 0;
    }
    let Ok(layout) = Layout::from_size_align(size, 1) else {
        return 0;
    };
    // SAFETY: `size > 0` and alignment is 1 (power of two). Caller frees via
    // `abi_dealloc` with the exact same `(ptr, len)` pair.
    let ptr = unsafe { alloc(layout) };
    if ptr.is_null() {
        0
    } else {
        ptr as usize as u32
    }
}

/// Free a buffer previously allocated by [`abi_alloc`].
///
/// # Safety
/// For `len > 0` and `ptr != 0`, `ptr` must have been returned by
/// `abi_alloc(len)` and must not have been freed already.
pub unsafe fn abi_dealloc(ptr: u32, len: u32) {
    let size = len as usize;
    if ptr == 0 || size == 0 || size > MAX_ALLOC_BYTES {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(size, 1) {
        // SAFETY: Upheld by caller contract: `(ptr, len)` came from `abi_alloc`.
        unsafe { dealloc(ptr as usize as *mut u8, layout) };
    }
}

fn output_backing_overlaps(ptr: usize, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    OUTPUT.with(|cell| {
        let buf = cell.borrow();
        let cap = buf.capacity();
        if cap == 0 {
            return false;
        }
        let base = buf.as_ptr() as usize;
        ptr < base.saturating_add(cap) && base < ptr.saturating_add(len)
    })
}

/// Validate a `(ptr, len)` pair at native `usize` width and construct an immutable slice.
///
/// # Safety
/// For `len > 0`, `[ptr .. ptr + len]` must point to valid initialized bytes
/// that are disjoint from `OUTPUT` for the duration of the returned borrow.
unsafe fn borrow_host_slice_usize<'a>(ptr: usize, len: u32) -> Result<&'a [u8], AbiError> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr == 0 {
        return Err(AbiError::config("null pointer with non-zero length"));
    }
    let len_usize = len as usize;
    if ptr.checked_add(len_usize).is_none() {
        return Err(AbiError::config("pointer + length overflowed"));
    }
    if len_usize > MAX_ALLOC_BYTES {
        return Err(AbiError::limit(
            "limit_exceeded",
            format!("input slice exceeds {MAX_ALLOC_BYTES} byte ABI limit"),
        ));
    }
    if ptr == ZERO_LEN_SENTINEL as usize {
        return Err(AbiError::config(
            "zero-length sentinel pointer with non-zero length",
        ));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mem_bytes = (core::arch::wasm32::memory_size(0) as u64) * 65_536;
        if (ptr as u64).saturating_add(u64::from(len)) > mem_bytes {
            return Err(AbiError::config(
                "input slice exceeds WebAssembly linear memory bounds",
            ));
        }
    }
    if output_backing_overlaps(ptr, len_usize) {
        return Err(AbiError::config(
            "input slice overlaps module-owned output buffer",
        ));
    }
    // SAFETY: Non-null, not ZERO_LEN_SENTINEL, checked against pointer+len overflow,
    // MAX_ALLOC_BYTES, wasm32 linear-memory bounds, and OUTPUT backing overlap;
    // host guarantees `[ptr .. ptr + len]` is initialized memory.
    Ok(unsafe { std::slice::from_raw_parts(ptr as *const u8, len_usize) })
}

/// Validate a `(ptr, len)` pair from the WASM host and construct an immutable slice.
///
/// # Safety
/// For `len > 0`, `[ptr .. ptr + len]` must point to valid initialized bytes in
/// linear memory for the duration of the returned borrow.
unsafe fn borrow_host_slice<'a>(ptr: u32, len: u32) -> Result<&'a [u8], AbiError> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.checked_add(len).is_none() {
        return Err(AbiError::config("pointer + length overflowed u32"));
    }
    // SAFETY: `u32` overflow verified above; all remaining invariants are checked
    // in `borrow_host_slice_usize`.
    unsafe { borrow_host_slice_usize(ptr as usize, len) }
}

/// Execute a pure Rust handler against host-supplied linear-memory slices.
///
/// # Safety
/// The host must pass valid linear-memory ranges `(input_ptr, input_len)` and
/// `(config_ptr, config_len)` that remain immutable for the duration of this call.
pub unsafe fn execute_abi<F>(
    input_ptr: u32,
    input_len: u32,
    config_ptr: u32,
    config_len: u32,
    handler: F,
) -> u32
where
    F: FnOnce(&[u8], &[u8]) -> Result<Vec<u8>, AbiError>,
{
    // SAFETY: Upheld by host contract for `mw_execute`.
    let input = match unsafe { borrow_host_slice(input_ptr, input_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    // SAFETY: Upheld by host contract for `mw_execute`.
    let config = match unsafe { borrow_host_slice(config_ptr, config_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    match handler(input, config) {
        Ok(bytes) => {
            set_output(bytes);
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Encode named input ports into the canonical `moonwater-abi-v2` binary envelope.
///
/// Ports are canonicalized in strictly ascending UTF-8 byte order (`name.as_bytes()`).
/// Rejects empty port names, duplicate port names, and lengths exceeding `u32::MAX`
/// with `STATUS_CONFIG = 3`.
pub fn encode_multi_inputs(ports: &[(&str, &[u8])]) -> Result<Vec<u8>, AbiError> {
    let port_count =
        u32::try_from(ports.len()).map_err(|_| AbiError::config("port count exceeds u32::MAX"))?;

    let mut ordered: Vec<(&str, &[u8])> = ports.to_vec();
    ordered.sort_by(|(a, _), (b, _)| a.as_bytes().cmp(b.as_bytes()));

    let mut total_bytes: usize = 4;
    let mut prev_name: Option<&str> = None;
    for &(name, data) in &ordered {
        if name.is_empty() {
            return Err(AbiError::config("input port name must not be empty"));
        }
        if prev_name == Some(name) {
            return Err(AbiError::config(format!(
                "duplicate input port `{name}` in multi-input envelope"
            )));
        }
        prev_name = Some(name);

        let name_len = u32::try_from(name.len())
            .map_err(|_| AbiError::config("input port name length exceeds u32::MAX"))?
            as usize;
        let data_len = u32::try_from(data.len())
            .map_err(|_| AbiError::config("input port data length exceeds u32::MAX"))?
            as usize;
        total_bytes = total_bytes
            .checked_add(4)
            .and_then(|n| n.checked_add(name_len))
            .and_then(|n| n.checked_add(4))
            .and_then(|n| n.checked_add(data_len))
            .ok_or_else(|| AbiError::config("multi-input envelope length overflowed usize"))?;
    }

    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(&port_count.to_le_bytes());
    for (name, data) in ordered {
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
    }
    Ok(out)
}

fn read_u32_le(bytes: &[u8], pos: &mut usize, field: &'static str) -> Result<u32, AbiError> {
    let end = pos
        .checked_add(4)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| {
            AbiError::config(format!(
                "truncated multi-input envelope while reading {field}"
            ))
        })?;
    let arr: [u8; 4] = bytes[*pos..end]
        .try_into()
        .expect("slice length checked to be 4");
    *pos = end;
    Ok(u32::from_le_bytes(arr))
}

/// Decode the canonical `moonwater-abi-v2` named-port binary envelope.
///
/// Validates header framing, non-empty UTF-8 port names, strictly ascending
/// unique UTF-8 port order, payload bounds, and absence of trailing bytes.
/// Any protocol violation returns `STATUS_CONFIG = 3`.
pub fn decode_multi_inputs(bytes: &[u8]) -> Result<Vec<(&str, &[u8])>, AbiError> {
    let mut pos: usize = 0;
    let port_count = read_u32_le(bytes, &mut pos, "port_count")? as usize;

    // Cap preallocation so a corrupt huge `port_count` fails bounds checking without OOMing.
    let mut ports = Vec::with_capacity(port_count.min(1024));
    let mut prev_name: Option<&str> = None;

    for _ in 0..port_count {
        let name_len = read_u32_le(bytes, &mut pos, "name_len")? as usize;
        if name_len == 0 {
            return Err(AbiError::config(
                "multi-input envelope contains an empty port name",
            ));
        }
        let name_end = pos
            .checked_add(name_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| {
                AbiError::config("truncated multi-input envelope while reading port_name")
            })?;
        let port_name = std::str::from_utf8(&bytes[pos..name_end])
            .map_err(|_| AbiError::config("multi-input envelope port name is not valid UTF-8"))?;
        pos = name_end;

        if let Some(prev) = prev_name {
            match prev.as_bytes().cmp(port_name.as_bytes()) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => {
                    return Err(AbiError::config(format!(
                        "duplicate input port `{port_name}` in multi-input envelope"
                    )));
                }
                std::cmp::Ordering::Greater => {
                    return Err(AbiError::config(format!(
                        "multi-input envelope port names are not in strictly ascending UTF-8 order (`{prev}` before `{port_name}`)"
                    )));
                }
            }
        }
        prev_name = Some(port_name);

        let data_len = read_u32_le(bytes, &mut pos, "data_len")? as usize;
        let data_end = pos
            .checked_add(data_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| {
                AbiError::config("truncated multi-input envelope while reading port_bytes")
            })?;
        let port_bytes = &bytes[pos..data_end];
        pos = data_end;

        ports.push((port_name, port_bytes));
    }

    if pos != bytes.len() {
        return Err(AbiError::config(format!(
            "unexpected {} trailing byte(s) in multi-input envelope",
            bytes.len() - pos
        )));
    }

    Ok(ports)
}

/// Execute a pure Rust multi-input handler (`moonwater-abi-v2`) against
/// host-supplied linear-memory slices.
///
/// # Safety
/// The host must pass valid linear-memory ranges `(inputs_ptr, inputs_len)` and
/// `(config_ptr, config_len)` that remain immutable for the duration of this call.
pub unsafe fn execute_abi_v2<F>(
    inputs_ptr: u32,
    inputs_len: u32,
    config_ptr: u32,
    config_len: u32,
    handler: F,
) -> u32
where
    F: FnOnce(&[(&str, &[u8])], &[u8]) -> Result<Vec<u8>, AbiError>,
{
    // SAFETY: Upheld by host contract for `mw_execute`.
    let inputs_raw = match unsafe { borrow_host_slice(inputs_ptr, inputs_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    // SAFETY: Upheld by host contract for `mw_execute`.
    let config = match unsafe { borrow_host_slice(config_ptr, config_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    let decoded_inputs = match decode_multi_inputs(inputs_raw) {
        Ok(ports) => ports,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    match handler(&decoded_inputs, config) {
        Ok(bytes) => {
            set_output(bytes);
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Export the `moonwater-abi-v1` entry points for a `wasm32` `cdylib` crate.
///
/// The handler must have signature `fn(&[u8], &[u8]) -> Result<Vec<u8>, AbiError>`.
#[macro_export]
macro_rules! export_moonwater_abi_v1 {
    ($handler:path) => {
        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_abi_version() -> u32 {
            $crate::ABI_VERSION
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_alloc(len: u32) -> u32 {
            $crate::abi_alloc(len)
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_dealloc(ptr: u32, len: u32) {
            // SAFETY: Host passes exact `(ptr, len)` returned by `mw_alloc`.
            unsafe { $crate::abi_dealloc(ptr, len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_execute(
            input_ptr: u32,
            input_len: u32,
            config_ptr: u32,
            config_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe { $crate::execute_abi(input_ptr, input_len, config_ptr, config_len, $handler) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_output_ptr() -> u32 {
            $crate::output_ptr()
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_output_len() -> u32 {
            $crate::output_len()
        }
    };
}

/// Export the `moonwater-abi-v2` multi-input entry points for a `wasm32` `cdylib` crate.
///
/// The handler must have signature
/// `fn(&[(&str, &[u8])], &[u8]) -> Result<Vec<u8>, AbiError>`.
#[macro_export]
macro_rules! export_moonwater_abi_v2 {
    ($handler:path) => {
        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_abi_version() -> u32 {
            $crate::ABI_VERSION_V2
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_alloc(len: u32) -> u32 {
            $crate::abi_alloc(len)
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_dealloc(ptr: u32, len: u32) {
            // SAFETY: Host passes exact `(ptr, len)` returned by `mw_alloc`.
            unsafe { $crate::abi_dealloc(ptr, len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_execute(
            inputs_ptr: u32,
            inputs_len: u32,
            config_ptr: u32,
            config_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe {
                $crate::execute_abi_v2(inputs_ptr, inputs_len, config_ptr, config_len, $handler)
            }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_output_ptr() -> u32 {
            $crate::output_ptr()
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_output_len() -> u32 {
            $crate::output_len()
        }
    };
}

// ============================================================================
// moonwater-stream-v1 (ADR-0013 / specs/types/moonwater-stream-v1.md)
// ============================================================================

/// Default maximum decompressed bytes permitted in a streaming session (4 GiB).
pub const DEFAULT_MAX_DECOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Default maximum output bytes emitted across a streaming session (4 GiB).
pub const DEFAULT_MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Default maximum single line length for line-oriented streaming parsers (1 MiB).
pub const DEFAULT_MAX_LINE_BYTES: u64 = 1024 * 1024;
/// Default maximum single record size for record-oriented streaming parsers (1 GiB).
pub const DEFAULT_MAX_RECORD_BYTES: u64 = 1024 * 1024 * 1024;
/// Default maximum indexed/buffered records for bounded-state tools (50,000,000).
pub const DEFAULT_MAX_RECORDS: u64 = 50_000_000;
/// Default maximum items permitted across a variadic streaming port (`moonwater-stream-v2`, 100,000).
pub const DEFAULT_MAX_ITEMS: u64 = 100_000;

/// Explicit execution limits passed to `mw_stream_begin` via the `meta` JSON object.
///
/// Strictly execution settings (Constitution Articles 4 & 5)—never scientific
/// configuration. Every field is optional; absent fields fall back to their
/// documented defaults via the `effective_*` accessors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamMeta {
    pub max_decompressed_bytes: Option<u64>,
    pub max_input_bytes: Option<u64>,
    pub max_output_bytes: Option<u64>,
    pub max_line_bytes: Option<u64>,
    pub max_record_bytes: Option<u64>,
    pub max_records: Option<u64>,
    pub max_items: Option<u64>,
}

impl StreamMeta {
    /// Effective `maxDecompressedBytes` ceiling (default: 4 GiB).
    #[inline]
    pub const fn effective_max_decompressed_bytes(&self) -> u64 {
        match self.max_decompressed_bytes {
            Some(v) => v,
            None => DEFAULT_MAX_DECOMPRESSED_BYTES,
        }
    }

    /// Effective `maxInputBytes` ceiling (default: `u64::MAX` / unbounded).
    #[inline]
    pub const fn effective_max_input_bytes(&self) -> u64 {
        match self.max_input_bytes {
            Some(v) => v,
            None => u64::MAX,
        }
    }

    /// Effective `maxOutputBytes` ceiling (default: 4 GiB).
    #[inline]
    pub const fn effective_max_output_bytes(&self) -> u64 {
        match self.max_output_bytes {
            Some(v) => v,
            None => DEFAULT_MAX_OUTPUT_BYTES,
        }
    }

    /// Effective `maxLineBytes` ceiling (default: 1 MiB).
    #[inline]
    pub const fn effective_max_line_bytes(&self) -> u64 {
        match self.max_line_bytes {
            Some(v) => v,
            None => DEFAULT_MAX_LINE_BYTES,
        }
    }

    /// Effective `maxRecordBytes` ceiling (default: 1 GiB).
    #[inline]
    pub const fn effective_max_record_bytes(&self) -> u64 {
        match self.max_record_bytes {
            Some(v) => v,
            None => DEFAULT_MAX_RECORD_BYTES,
        }
    }

    /// Effective `maxRecords` ceiling (default: 50,000,000).
    #[inline]
    pub const fn effective_max_records(&self) -> u64 {
        match self.max_records {
            Some(v) => v,
            None => DEFAULT_MAX_RECORDS,
        }
    }

    /// Effective `maxItems` ceiling for variadic streaming ports (default: 100,000).
    #[inline]
    pub const fn effective_max_items(&self) -> u64 {
        match self.max_items {
            Some(v) => v,
            None => DEFAULT_MAX_ITEMS,
        }
    }

    /// Parse strict execution `meta` JSON into [`StreamMeta`].
    ///
    /// An empty byte slice or `{}` yields [`StreamMeta::default`]. Any invalid
    /// UTF-8, non-object JSON, unknown key, duplicate key, non-integer value,
    /// negative number, overflow, or trailing bytes fails closed with
    /// `STATUS_CONFIG = 3`.
    pub fn parse(bytes: &[u8]) -> Result<Self, AbiError> {
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        let text = std::str::from_utf8(bytes)
            .map_err(|_| AbiError::config("execution meta must be valid UTF-8"))?;
        let mut p = MetaJsonParser::new(text.as_bytes());
        p.skip_ws();
        p.expect_byte(b'{')?;
        p.skip_ws();

        let mut meta = Self::default();

        if p.peek() != Some(b'}') {
            loop {
                p.skip_ws();
                let key = p.parse_string()?;
                p.skip_ws();
                p.expect_byte(b':')?;
                p.skip_ws();

                let slot = match key.as_str() {
                    "maxDecompressedBytes" => &mut meta.max_decompressed_bytes,
                    "maxInputBytes" => &mut meta.max_input_bytes,
                    "maxOutputBytes" => &mut meta.max_output_bytes,
                    "maxLineBytes" => &mut meta.max_line_bytes,
                    "maxRecordBytes" => &mut meta.max_record_bytes,
                    "maxRecords" => &mut meta.max_records,
                    "maxItems" => &mut meta.max_items,
                    other => {
                        return Err(AbiError::config(format!(
                            "unknown execution meta key `{other}`"
                        )));
                    }
                };
                if slot.is_some() {
                    return Err(AbiError::config(format!(
                        "duplicate execution meta key `{key}`"
                    )));
                }
                let parsed = p.parse_u64(&key)?;
                if key == "maxItems" && parsed == 0 {
                    return Err(AbiError::config(
                        "execution meta key `maxItems` must be >= 1",
                    ));
                }
                *slot = Some(parsed);

                p.skip_ws();
                match p.peek() {
                    Some(b',') => p.pos += 1,
                    Some(b'}') => break,
                    _ => {
                        return Err(AbiError::config(
                            "expected `,` or `}` in execution meta JSON object",
                        ));
                    }
                }
            }
        }

        p.expect_byte(b'}')?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(AbiError::config(
                "unexpected trailing bytes after execution meta JSON object",
            ));
        }

        Ok(meta)
    }
}

struct MetaJsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MetaJsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), AbiError> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(AbiError::config(format!(
                "expected `{}` in execution meta JSON",
                expected as char
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, AbiError> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or_else(|| {
                    AbiError::config("unterminated escape sequence in execution meta string")
                })?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        let ch = char::from_u32(u32::from(code)).ok_or_else(|| {
                            AbiError::config("unsupported surrogate escape in execution meta key")
                        })?;
                        out.push(ch);
                    }
                    _ => {
                        return Err(AbiError::config(
                            "invalid escape sequence in execution meta string",
                        ));
                    }
                }
            } else if b < 0x20 {
                return Err(AbiError::config(
                    "unescaped control character in execution meta string",
                ));
            } else {
                // `self.bytes` was validated as UTF-8, so slicing at a non-ASCII
                // char boundary advances cleanly by one UTF-8 scalar.
                let tail = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| AbiError::config("execution meta must be valid UTF-8"))?;
                let ch = tail.chars().next().ok_or_else(|| {
                    AbiError::config("unterminated string in execution meta JSON")
                })?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(AbiError::config(
            "unterminated string in execution meta JSON",
        ))
    }

    fn parse_hex4(&mut self) -> Result<u16, AbiError> {
        let end = self
            .pos
            .checked_add(4)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| AbiError::config("truncated \\uXXXX escape in execution meta JSON"))?;
        let mut val: u16 = 0;
        for &b in &self.bytes[self.pos..end] {
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => {
                    return Err(AbiError::config(
                        "invalid hex digit in \\uXXXX escape in execution meta JSON",
                    ));
                }
            };
            val = (val << 4) | digit;
        }
        self.pos = end;
        Ok(val)
    }

    fn parse_u64(&mut self, key: &str) -> Result<u64, AbiError> {
        let start = self.pos;
        let first = self.peek().ok_or_else(|| {
            AbiError::config(format!(
                "expected non-negative integer for execution meta key `{key}`"
            ))
        })?;
        if !first.is_ascii_digit() {
            return Err(AbiError::config(format!(
                "execution meta key `{key}` must be a non-negative integer"
            )));
        }

        let mut acc: u64 = 0;
        while let Some(b) = self.peek() {
            if !b.is_ascii_digit() {
                break;
            }
            if self.pos == start + 1 && first == b'0' {
                return Err(AbiError::config(format!(
                    "leading zero not permitted in JSON integer for `{key}`"
                )));
            }
            let digit = u64::from(b - b'0');
            acc = acc
                .checked_mul(10)
                .and_then(|v| v.checked_add(digit))
                .ok_or_else(|| {
                    AbiError::config(format!("execution meta key `{key}` overflows u64"))
                })?;
            self.pos += 1;
        }

        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(AbiError::config(format!(
                "execution meta key `{key}` must be an integer, not a floating-point number"
            )));
        }

        Ok(acc)
    }
}

/// Port descriptor for `moonwater-stream-v2` (`specs/types/moonwater-stream-v2.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamPortSpec {
    /// Non-empty UTF-8 port name.
    pub name: &'static str,
    /// Whether this port accepts `min_items..=max_items` sequential items separated by `mw_stream_end_item`.
    pub variadic: bool,
    /// Minimum number of completed items required before `mw_stream_end_port` succeeds.
    pub min_items: u64,
}

impl StreamPortSpec {
    /// Construct a single-stream (non-variadic) port descriptor.
    pub const fn single(name: &'static str) -> Self {
        Self {
            name,
            variadic: false,
            min_items: 1,
        }
    }

    /// Construct a variadic port descriptor requiring at least `min_items` completed items.
    pub const fn variadic(name: &'static str, min_items: u64) -> Self {
        Self {
            name,
            variadic: true,
            min_items,
        }
    }
}

/// Stateful push-streaming session implemented by `moonwater-stream-v1` and `moonwater-stream-v2` tools.
pub trait StreamSession {
    /// Process a chunk of bytes for `port`, appending any newly emitted output bytes to `out`.
    fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError>;

    /// Signal EOF of the current item on a variadic `port` (`moonwater-stream-v2`),
    /// appending any flushed output bytes to `out`.
    fn end_item(&mut self, port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
        Err(AbiError::config(format!(
            "streaming port `{port}` does not support variadic items"
        )))
    }

    /// Signal EOF on `port`, appending any flushed output bytes to `out`.
    fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError>;

    /// Finalize the streaming session after all declared ports reached EOF, appending output bytes to `out`.
    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError>;
}

#[derive(Clone, Copy)]
enum StreamPorts {
    V1(&'static [&'static str]),
    V2(&'static [StreamPortSpec]),
}

impl StreamPorts {
    fn len(self) -> usize {
        match self {
            StreamPorts::V1(p) => p.len(),
            StreamPorts::V2(s) => s.len(),
        }
    }

    fn get(self, idx: usize) -> Option<StreamPortSpec> {
        match self {
            StreamPorts::V1(p) => p.get(idx).map(|&name| StreamPortSpec::single(name)),
            StreamPorts::V2(s) => s.get(idx).copied(),
        }
    }

    fn contains_in_range(self, range: std::ops::Range<usize>, port: &str) -> bool {
        match self {
            StreamPorts::V1(p) => p[range].contains(&port),
            StreamPorts::V2(s) => s[range].iter().any(|spec| spec.name == port),
        }
    }
}

struct ActiveStreamSession {
    ports: StreamPorts,
    next_port_idx: usize,
    item_open: bool,
    completed_items: u64,
    input_bytes: u64,
    output_bytes: u64,
    meta: StreamMeta,
    session: Box<dyn StreamSession>,
}

impl ActiveStreamSession {
    fn account_output(&mut self, len: usize) -> Result<(), AbiError> {
        let next = self
            .output_bytes
            .checked_add(len as u64)
            .ok_or_else(|| AbiError::limit("limit_exceeded", "output byte counter overflowed"))?;
        let limit = self.meta.effective_max_output_bytes();
        if next > limit {
            return Err(AbiError::limit(
                "limit_exceeded",
                format!("streaming output exceeds maxOutputBytes limit ({limit} bytes)"),
            ));
        }
        self.output_bytes = next;
        Ok(())
    }

    fn validate_expected_port(&self, port: &str, op: &str) -> Result<StreamPortSpec, AbiError> {
        let Some(expected) = self.ports.get(self.next_port_idx) else {
            return Err(AbiError::config(format!(
                "cannot {op} port `{port}`: all declared streaming ports have already reached EOF"
            )));
        };
        if port == expected.name {
            return Ok(expected);
        }
        if self.ports.contains_in_range(0..self.next_port_idx, port) {
            return Err(AbiError::config(format!(
                "cannot {op} port `{port}`: port has already reached EOF"
            )));
        }
        if self
            .ports
            .contains_in_range((self.next_port_idx + 1)..self.ports.len(), port)
        {
            return Err(AbiError::config(format!(
                "out-of-order streaming port `{port}` on {op} (expected `{}` first)",
                expected.name
            )));
        }
        Err(AbiError::config(format!(
            "unknown streaming port `{port}` (expected `{}`)",
            expected.name
        )))
    }
}

/// Write the canonical UTF-8 JSON array of streaming port names in required
/// ingestion order (e.g. `["targets","alignments"]`) into the output buffer.
pub fn stream_port_order_abi(ports: &[&str]) -> u32 {
    let mut out = String::new();
    out.push('[');
    for (idx, &port) in ports.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&json_string(port));
    }
    out.push(']');
    set_output(out.into_bytes());
    STATUS_OK
}

/// Write the canonical UTF-8 JSON array of streaming port names from `StreamPortSpec`
/// descriptors (`moonwater-stream-v2`).
pub fn stream_port_order_v2_abi(specs: &[StreamPortSpec]) -> u32 {
    let mut out = String::new();
    out.push('[');
    for (idx, spec) in specs.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&json_string(spec.name));
    }
    out.push(']');
    set_output(out.into_bytes());
    STATUS_OK
}

/// Write the canonical UTF-8 JSON array of `moonwater-stream-v2` port descriptors
/// (lexicographically sorted keys: `minItems`, `name`, `variadic`) into the output buffer.
pub fn stream_port_specs_abi(specs: &[StreamPortSpec]) -> u32 {
    let mut out = String::new();
    out.push('[');
    for (idx, spec) in specs.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let min_items = if spec.variadic { spec.min_items } else { 1 };
        let variadic = if spec.variadic { "true" } else { "false" };
        let _ = write!(
            out,
            "{{\"minItems\":{min_items},\"name\":{},\"variadic\":{variadic}}}",
            json_string(spec.name)
        );
    }
    out.push(']');
    set_output(out.into_bytes());
    STATUS_OK
}

fn stream_begin_internal<F>(ports: StreamPorts, config: &[u8], meta_bytes: &[u8], begin: F) -> u32
where
    F: FnOnce(&[u8], StreamMeta) -> Result<Box<dyn StreamSession>, AbiError>,
{
    clear_stream_session();

    let meta = match StreamMeta::parse(meta_bytes) {
        Ok(m) => m,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    match begin(config, meta) {
        Ok(session) => {
            STREAM_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(ActiveStreamSession {
                    ports,
                    next_port_idx: 0,
                    item_open: false,
                    completed_items: 0,
                    input_bytes: 0,
                    output_bytes: 0,
                    meta,
                    session,
                });
            });
            set_output(Vec::new());
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Safe slice-based driver for `mw_stream_begin` (`moonwater-stream-v1`).
///
/// Resets any prior session, parses `meta_bytes` into [`StreamMeta`], invokes
/// `begin(config, meta)`, clears the output buffer on `STATUS_OK`, and writes
/// canonical `AbiError` JSON on error.
pub fn stream_begin_slice<F>(
    port_order: &'static [&'static str],
    config: &[u8],
    meta_bytes: &[u8],
    begin: F,
) -> u32
where
    F: FnOnce(&[u8], StreamMeta) -> Result<Box<dyn StreamSession>, AbiError>,
{
    stream_begin_internal(StreamPorts::V1(port_order), config, meta_bytes, begin)
}

/// Safe slice-based driver for `mw_stream_begin` (`moonwater-stream-v2`).
pub fn stream_begin_v2_slice<F>(
    port_specs: &'static [StreamPortSpec],
    config: &[u8],
    meta_bytes: &[u8],
    begin: F,
) -> u32
where
    F: FnOnce(&[u8], StreamMeta) -> Result<Box<dyn StreamSession>, AbiError>,
{
    stream_begin_internal(StreamPorts::V2(port_specs), config, meta_bytes, begin)
}

/// Safe slice-based driver for `mw_stream_push`.
pub fn stream_push_slice(port_bytes: &[u8], chunk: &[u8]) -> u32 {
    let port = match std::str::from_utf8(port_bytes) {
        Ok(s) => s,
        Err(_) => {
            clear_stream_session();
            let err = AbiError::config("streaming port name is not valid UTF-8");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    let Some(mut active) = STREAM_SESSION.with(|cell| cell.borrow_mut().take()) else {
        let err = AbiError::config("no active streaming session (call mw_stream_begin first)");
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    };

    let spec = match active.validate_expected_port(port, "push") {
        Ok(spec) => spec,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    if spec.variadic && !active.item_open {
        let max_items = active.meta.effective_max_items();
        let next_items = active.completed_items.checked_add(1);
        if !matches!(next_items, Some(n) if n <= max_items) {
            let err = AbiError::limit(
                "too_many_items",
                format!("variadic port `{port}` exceeds maxItems limit ({max_items})"),
            );
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
        active.item_open = true;
    }

    let next_in = match active.input_bytes.checked_add(chunk.len() as u64) {
        Some(n) if n <= active.meta.effective_max_input_bytes() => n,
        _ => {
            let limit = active.meta.effective_max_input_bytes();
            let err = AbiError::limit(
                "limit_exceeded",
                format!("streaming input exceeds maxInputBytes limit ({limit} bytes)"),
            );
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    active.input_bytes = next_in;

    let mut buf = take_output_buf();
    match active.session.push(port, chunk, &mut buf) {
        Ok(()) => {
            if let Err(err) = active.account_output(buf.len()) {
                let status = err.status;
                set_output(err.to_canonical_json());
                return status;
            }
            STREAM_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(active);
            });
            set_output(buf);
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Safe slice-based driver for `mw_stream_end_item` (`moonwater-stream-v2`).
pub fn stream_end_item_slice(port_bytes: &[u8]) -> u32 {
    let port = match std::str::from_utf8(port_bytes) {
        Ok(s) => s,
        Err(_) => {
            clear_stream_session();
            let err = AbiError::config("streaming port name is not valid UTF-8");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    let Some(mut active) = STREAM_SESSION.with(|cell| cell.borrow_mut().take()) else {
        let err = AbiError::config("no active streaming session (call mw_stream_begin first)");
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    };

    let spec = match active.validate_expected_port(port, "end item on") {
        Ok(spec) => spec,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    if !spec.variadic {
        let err = AbiError::config(format!(
            "cannot call mw_stream_end_item on non-variadic port `{port}`"
        ));
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    }

    let max_items = active.meta.effective_max_items();
    let next_items = active.completed_items.checked_add(1);
    if !matches!(next_items, Some(n) if n <= max_items) {
        let err = AbiError::limit(
            "too_many_items",
            format!("variadic port `{port}` exceeds maxItems limit ({max_items})"),
        );
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    }

    let mut buf = take_output_buf();
    match active.session.end_item(port, &mut buf) {
        Ok(()) => {
            if let Err(err) = active.account_output(buf.len()) {
                let status = err.status;
                set_output(err.to_canonical_json());
                return status;
            }
            active.item_open = false;
            active.completed_items += 1;
            STREAM_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(active);
            });
            set_output(buf);
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Safe slice-based driver for `mw_stream_end_port`.
pub fn stream_end_port_slice(port_bytes: &[u8]) -> u32 {
    let port = match std::str::from_utf8(port_bytes) {
        Ok(s) => s,
        Err(_) => {
            clear_stream_session();
            let err = AbiError::config("streaming port name is not valid UTF-8");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    let Some(mut active) = STREAM_SESSION.with(|cell| cell.borrow_mut().take()) else {
        let err = AbiError::config("no active streaming session (call mw_stream_begin first)");
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    };

    let spec = match active.validate_expected_port(port, "end") {
        Ok(spec) => spec,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    if spec.variadic {
        if active.item_open {
            let err = AbiError::config_kind(
                "unterminated_stream_item",
                format!(
                    "cannot end variadic port `{port}` while an item is open (call mw_stream_end_item first)"
                ),
            );
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
        if active.completed_items < spec.min_items {
            let err = AbiError::config_kind(
                "too_few_input_items",
                format!(
                    "variadic port `{port}` requires at least {} item(s), received {}",
                    spec.min_items, active.completed_items
                ),
            );
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    }

    let mut buf = take_output_buf();
    match active.session.end_port(port, &mut buf) {
        Ok(()) => {
            if let Err(err) = active.account_output(buf.len()) {
                let status = err.status;
                set_output(err.to_canonical_json());
                return status;
            }
            active.next_port_idx += 1;
            active.item_open = false;
            active.completed_items = 0;
            STREAM_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(active);
            });
            set_output(buf);
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_stream_begin` (`moonwater-stream-v1`).
///
/// # Safety
/// The host must pass valid immutable linear-memory ranges `(config_ptr, config_len)`
/// and `(meta_ptr, meta_len)` for the duration of this call.
pub unsafe fn stream_begin_abi<F>(
    port_order: &'static [&'static str],
    config_ptr: u32,
    config_len: u32,
    meta_ptr: u32,
    meta_len: u32,
    begin: F,
) -> u32
where
    F: FnOnce(&[u8], StreamMeta) -> Result<Box<dyn StreamSession>, AbiError>,
{
    clear_stream_session();

    // SAFETY: Upheld by host contract for `mw_stream_begin`.
    let config = match unsafe { borrow_host_slice(config_ptr, config_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    // SAFETY: Upheld by host contract for `mw_stream_begin`.
    let meta_bytes = match unsafe { borrow_host_slice(meta_ptr, meta_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    stream_begin_slice(port_order, config, meta_bytes, begin)
}

/// Linear-memory FFI entry point backing `mw_stream_begin` (`moonwater-stream-v2`).
///
/// # Safety
/// The host must pass valid immutable linear-memory ranges `(config_ptr, config_len)`
/// and `(meta_ptr, meta_len)` for the duration of this call.
pub unsafe fn stream_begin_v2_abi<F>(
    port_specs: &'static [StreamPortSpec],
    config_ptr: u32,
    config_len: u32,
    meta_ptr: u32,
    meta_len: u32,
    begin: F,
) -> u32
where
    F: FnOnce(&[u8], StreamMeta) -> Result<Box<dyn StreamSession>, AbiError>,
{
    clear_stream_session();

    // SAFETY: Upheld by host contract for `mw_stream_begin`.
    let config = match unsafe { borrow_host_slice(config_ptr, config_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    // SAFETY: Upheld by host contract for `mw_stream_begin`.
    let meta_bytes = match unsafe { borrow_host_slice(meta_ptr, meta_len) } {
        Ok(slice) => slice,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    stream_begin_v2_slice(port_specs, config, meta_bytes, begin)
}

/// Linear-memory FFI entry point backing `mw_stream_push`.
///
/// # Safety
/// The host must pass valid immutable linear-memory ranges `(port_ptr, port_len)`
/// and `(chunk_ptr, chunk_len)` for the duration of this call.
pub unsafe fn stream_push_abi(port_ptr: u32, port_len: u32, chunk_ptr: u32, chunk_len: u32) -> u32 {
    // SAFETY: Upheld by host contract for `mw_stream_push`.
    let port_bytes = match unsafe { borrow_host_slice(port_ptr, port_len) } {
        Ok(slice) => slice,
        Err(err) => {
            clear_stream_session();
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    // SAFETY: Upheld by host contract for `mw_stream_push`.
    let chunk = match unsafe { borrow_host_slice(chunk_ptr, chunk_len) } {
        Ok(slice) => slice,
        Err(err) => {
            clear_stream_session();
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    stream_push_slice(port_bytes, chunk)
}

/// Linear-memory FFI entry point backing `mw_stream_end_item` (`moonwater-stream-v2`).
///
/// # Safety
/// The host must pass a valid immutable linear-memory range `(port_ptr, port_len)`
/// for the duration of this call.
pub unsafe fn stream_end_item_abi(port_ptr: u32, port_len: u32) -> u32 {
    // SAFETY: Upheld by host contract for `mw_stream_end_item`.
    let port_bytes = match unsafe { borrow_host_slice(port_ptr, port_len) } {
        Ok(slice) => slice,
        Err(err) => {
            clear_stream_session();
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    stream_end_item_slice(port_bytes)
}

/// Linear-memory FFI entry point backing `mw_stream_end_port`.
///
/// # Safety
/// The host must pass a valid immutable linear-memory range `(port_ptr, port_len)`
/// for the duration of this call.
pub unsafe fn stream_end_port_abi(port_ptr: u32, port_len: u32) -> u32 {
    // SAFETY: Upheld by host contract for `mw_stream_end_port`.
    let port_bytes = match unsafe { borrow_host_slice(port_ptr, port_len) } {
        Ok(slice) => slice,
        Err(err) => {
            clear_stream_session();
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };

    stream_end_port_slice(port_bytes)
}

/// Linear-memory FFI entry point backing `mw_stream_finish`.
///
/// Verifies all declared ports reached EOF, flushes final output bytes into the
/// module output buffer, and clears the session unconditionally.
pub fn stream_finish_abi() -> u32 {
    let Some(active) = STREAM_SESSION.with(|cell| cell.borrow_mut().take()) else {
        let err = AbiError::config("no active streaming session (call mw_stream_begin first)");
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    };

    if active.next_port_idx != active.ports.len() {
        let missing = active
            .ports
            .get(active.next_port_idx)
            .map(|s| s.name)
            .unwrap_or("<unknown>");
        let err = AbiError::config(format!(
            "cannot finish streaming session: port `{missing}` has not reached EOF"
        ));
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    }

    let output_bytes_before = active.output_bytes;
    let max_output = active.meta.effective_max_output_bytes();
    let mut buf = take_output_buf();
    match active.session.finish(&mut buf) {
        Ok(()) => {
            let next = output_bytes_before.checked_add(buf.len() as u64);
            if !matches!(next, Some(n) if n <= max_output) {
                let err = AbiError::limit(
                    "limit_exceeded",
                    format!("streaming output exceeds maxOutputBytes limit ({max_output} bytes)"),
                );
                let status = err.status;
                set_output(err.to_canonical_json());
                return status;
            }
            set_output(buf);
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Export the additive `moonwater-stream-v1` entry points alongside
/// `export_moonwater_abi_v1!` or `export_moonwater_abi_v2!` for a `wasm32`
/// `cdylib` crate.
///
/// `$port_order` must be a `&'static [&'static str]` slice (e.g. `&["alignments"]`
/// or `&["targets", "alignments"]`), and `$begin` must have signature
/// `fn(&[u8], StreamMeta) -> Result<Box<dyn StreamSession>, AbiError>`.
#[macro_export]
macro_rules! export_moonwater_stream_v1 {
    ($port_order:expr, $begin:path) => {
        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_abi_version() -> u32 {
            $crate::STREAM_ABI_VERSION
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_port_order() -> u32 {
            $crate::stream_port_order_abi($port_order)
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_begin(
            config_ptr: u32,
            config_len: u32,
            meta_ptr: u32,
            meta_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe {
                $crate::stream_begin_abi(
                    $port_order,
                    config_ptr,
                    config_len,
                    meta_ptr,
                    meta_len,
                    $begin,
                )
            }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_push(
            port_ptr: u32,
            port_len: u32,
            chunk_ptr: u32,
            chunk_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe { $crate::stream_push_abi(port_ptr, port_len, chunk_ptr, chunk_len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_end_port(port_ptr: u32, port_len: u32) -> u32 {
            // SAFETY: Host passes valid immutable buffer allocated via `mw_alloc`.
            unsafe { $crate::stream_end_port_abi(port_ptr, port_len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_finish() -> u32 {
            $crate::stream_finish_abi()
        }
    };
}

/// Export the standalone `moonwater-stream-v2` (variadic streaming) entry points
/// for a `wasm32` `cdylib` crate (`specs/types/moonwater-stream-v2.md`).
///
/// Includes `mw_alloc`, `mw_dealloc`, `mw_output_ptr`, `mw_output_len`, plus the
/// full `moonwater-stream-v2` streaming surface (`mw_stream_abi_version() == 2`,
/// `mw_stream_port_order`, `mw_stream_port_specs`, `mw_stream_begin`,
/// `mw_stream_push`, `mw_stream_end_item`, `mw_stream_end_port`, `mw_stream_finish`).
///
/// `$port_specs` must be a `&'static [StreamPortSpec]` slice, and `$begin` must
/// have signature `fn(&[u8], StreamMeta) -> Result<Box<dyn StreamSession>, AbiError>`.
#[macro_export]
macro_rules! export_moonwater_stream_v2 {
    ($port_specs:expr, $begin:path) => {
        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_alloc(len: u32) -> u32 {
            $crate::abi_alloc(len)
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_dealloc(ptr: u32, len: u32) {
            // SAFETY: Host passes exact `(ptr, len)` returned by `mw_alloc`.
            unsafe { $crate::abi_dealloc(ptr, len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_output_ptr() -> u32 {
            $crate::output_ptr()
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_output_len() -> u32 {
            $crate::output_len()
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_abi_version() -> u32 {
            $crate::STREAM_ABI_VERSION_V2
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_port_order() -> u32 {
            $crate::stream_port_order_v2_abi($port_specs)
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_port_specs() -> u32 {
            $crate::stream_port_specs_abi($port_specs)
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_begin(
            config_ptr: u32,
            config_len: u32,
            meta_ptr: u32,
            meta_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe {
                $crate::stream_begin_v2_abi(
                    $port_specs,
                    config_ptr,
                    config_len,
                    meta_ptr,
                    meta_len,
                    $begin,
                )
            }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_push(
            port_ptr: u32,
            port_len: u32,
            chunk_ptr: u32,
            chunk_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe { $crate::stream_push_abi(port_ptr, port_len, chunk_ptr, chunk_len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_end_item(port_ptr: u32, port_len: u32) -> u32 {
            // SAFETY: Host passes valid immutable buffer allocated via `mw_alloc`.
            unsafe { $crate::stream_end_item_abi(port_ptr, port_len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_end_port(port_ptr: u32, port_len: u32) -> u32 {
            // SAFETY: Host passes valid immutable buffer allocated via `mw_alloc`.
            unsafe { $crate::stream_end_port_abi(port_ptr, port_len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_stream_finish() -> u32 {
            $crate::stream_finish_abi()
        }
    };
}

// ============================================================================
// Additive ADR-0038 §3.3 zero-host-import demand-paged merge & OPFS spill-sort
// ============================================================================

/// Result of one [`DemandMergeSession::step`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemandMergeStep {
    /// Output buffer contains compressed BGZF bytes ready to drain; call `step` again.
    OutputChunk,
    /// Shard `shard_index` needs more input bytes via `push_shard` or `end_shard`.
    NeedShard(u32),
    /// Merge completed; output buffer contains final BGZF bytes (including EOF).
    Done,
}

/// Zero-host-import demand-paged k-way merge session (`bam-merge-wasm`, ADR-0038 §3.3).
pub trait DemandMergeSession {
    fn step(&mut self, out: &mut Vec<u8>) -> Result<DemandMergeStep, AbiError>;
    fn push_shard(&mut self, shard_index: u32, chunk: &[u8]) -> Result<(), AbiError>;
    fn end_shard(&mut self, shard_index: u32) -> Result<(), AbiError>;
}

fn clear_demand_merge_session() {
    DEMAND_MERGE_SESSION.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// Slice-level entry point for [`demand_merge_begin_abi`].
pub fn demand_merge_begin_slice<F>(
    shard_count: u32,
    config_bytes: &[u8],
    meta_bytes: &[u8],
    begin: F,
) -> u32
where
    F: FnOnce(u32, &[u8], StreamMeta) -> Result<Box<dyn DemandMergeSession>, AbiError>,
{
    clear_demand_merge_session();
    let meta = match StreamMeta::parse(meta_bytes) {
        Ok(m) => m,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    match begin(shard_count, config_bytes, meta) {
        Ok(session) => {
            DEMAND_MERGE_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(Vec::new());
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_merge_begin`.
///
/// # Safety
/// Host must pass valid immutable buffers `(config_ptr, config_len)` and `(meta_ptr, meta_len)`.
pub unsafe fn demand_merge_begin_abi<F>(
    shard_count: u32,
    config_ptr: u32,
    config_len: u32,
    meta_ptr: u32,
    meta_len: u32,
    begin: F,
) -> u32
where
    F: FnOnce(u32, &[u8], StreamMeta) -> Result<Box<dyn DemandMergeSession>, AbiError>,
{
    clear_demand_merge_session();
    let config_bytes = match unsafe { borrow_host_slice(config_ptr, config_len) } {
        Ok(s) => s,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    let meta_bytes = match unsafe { borrow_host_slice(meta_ptr, meta_len) } {
        Ok(s) => s,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    demand_merge_begin_slice(shard_count, config_bytes, meta_bytes, begin)
}

/// Linear-memory FFI entry point backing `mw_merge_step`.
pub fn demand_merge_step_abi() -> u32 {
    let mut session = match DEMAND_MERGE_SESSION.with(|cell| cell.borrow_mut().take()) {
        Some(s) => s,
        None => {
            let err =
                AbiError::config("no active demand-merge session (call mw_merge_begin first)");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    let mut buf = take_output_buf();
    match session.step(&mut buf) {
        Ok(DemandMergeStep::OutputChunk) => {
            DEMAND_MERGE_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(buf);
            STATUS_OUTPUT_CHUNK
        }
        Ok(DemandMergeStep::NeedShard(shard_idx)) => {
            DEMAND_MERGE_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(format!("{{\"shardIndex\":{shard_idx}}}").into_bytes());
            STATUS_NEED_SHARD
        }
        Ok(DemandMergeStep::Done) => {
            set_output(buf);
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Slice-level entry point for [`demand_merge_push_shard_abi`].
pub fn demand_merge_push_shard_slice(shard_index: u32, chunk: &[u8]) -> u32 {
    let mut session = match DEMAND_MERGE_SESSION.with(|cell| cell.borrow_mut().take()) {
        Some(s) => s,
        None => {
            let err =
                AbiError::config("no active demand-merge session (call mw_merge_begin first)");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    match session.push_shard(shard_index, chunk) {
        Ok(()) => {
            DEMAND_MERGE_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(Vec::new());
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_merge_push_shard`.
///
/// # Safety
/// Host must pass valid immutable buffer `(chunk_ptr, chunk_len)`.
pub unsafe fn demand_merge_push_shard_abi(shard_index: u32, chunk_ptr: u32, chunk_len: u32) -> u32 {
    let chunk = match unsafe { borrow_host_slice(chunk_ptr, chunk_len) } {
        Ok(s) => s,
        Err(err) => {
            clear_demand_merge_session();
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    demand_merge_push_shard_slice(shard_index, chunk)
}

/// Linear-memory FFI entry point backing `mw_merge_end_shard`.
pub fn demand_merge_end_shard_abi(shard_index: u32) -> u32 {
    let mut session = match DEMAND_MERGE_SESSION.with(|cell| cell.borrow_mut().take()) {
        Some(s) => s,
        None => {
            let err =
                AbiError::config("no active demand-merge session (call mw_merge_begin first)");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    match session.end_shard(shard_index) {
        Ok(()) => {
            DEMAND_MERGE_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(Vec::new());
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_merge_abort`.
pub fn demand_merge_abort_abi() -> u32 {
    clear_demand_merge_session();
    set_output(Vec::new());
    STATUS_OK
}

/// Export the additive ADR-0038 zero-host-import demand-paged k-way merge entry points.
#[macro_export]
macro_rules! export_moonwater_demand_merge_v1 {
    ($begin:path) => {
        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_merge_begin(
            shard_count: u32,
            config_ptr: u32,
            config_len: u32,
            meta_ptr: u32,
            meta_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe {
                $crate::demand_merge_begin_abi(
                    shard_count,
                    config_ptr,
                    config_len,
                    meta_ptr,
                    meta_len,
                    $begin,
                )
            }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_merge_step() -> u32 {
            $crate::demand_merge_step_abi()
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_merge_push_shard(
            shard_index: u32,
            chunk_ptr: u32,
            chunk_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffer allocated via `mw_alloc`.
            unsafe { $crate::demand_merge_push_shard_abi(shard_index, chunk_ptr, chunk_len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_merge_end_shard(shard_index: u32) -> u32 {
            $crate::demand_merge_end_shard_abi(shard_index)
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_merge_abort() -> u32 {
            $crate::demand_merge_abort_abi()
        }
    };
}

/// Result of one [`SpillSortSession::push`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpillSortStep {
    /// Chunk ingested without hitting `maxMemoryBytes`.
    Continue,
    /// One sorted run was emitted into `out`; host must persist it and call `ack_spill`.
    SpillRunReady,
}

/// Result of [`SpillSortSession::finish`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpillSortFinish {
    /// Zero spills occurred; `out` contains the final sorted BGZF BAM bytes.
    DirectOutput,
    /// At least one run was spilled earlier; `out` contains the final sorted temporary run
    /// (or is empty if no residual records remained) and host must merge all spilled runs.
    FinalSpillRun,
}

/// Zero-host-import chunked OPFS spill-sort session (`bam-sort-wasm`, ADR-0038 §3.3).
pub trait SpillSortSession {
    fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> Result<SpillSortStep, AbiError>;
    fn ack_spill(&mut self) -> Result<(), AbiError>;
    fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<SpillSortFinish, AbiError>;
}

fn clear_spill_sort_session() {
    SPILL_SORT_SESSION.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// Slice-level entry point for [`spill_sort_begin_abi`].
pub fn spill_sort_begin_slice<F>(
    max_memory_bytes: u64,
    config_bytes: &[u8],
    meta_bytes: &[u8],
    begin: F,
) -> u32
where
    F: FnOnce(u64, &[u8], StreamMeta) -> Result<Box<dyn SpillSortSession>, AbiError>,
{
    clear_spill_sort_session();
    let meta = match StreamMeta::parse(meta_bytes) {
        Ok(m) => m,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    match begin(max_memory_bytes, config_bytes, meta) {
        Ok(session) => {
            SPILL_SORT_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(Vec::new());
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_sort_begin`.
///
/// # Safety
/// Host must pass valid immutable buffers `(config_ptr, config_len)` and `(meta_ptr, meta_len)`.
pub unsafe fn spill_sort_begin_abi<F>(
    max_memory_lo: u32,
    max_memory_hi: u32,
    config_ptr: u32,
    config_len: u32,
    meta_ptr: u32,
    meta_len: u32,
    begin: F,
) -> u32
where
    F: FnOnce(u64, &[u8], StreamMeta) -> Result<Box<dyn SpillSortSession>, AbiError>,
{
    clear_spill_sort_session();
    let max_memory_bytes = (max_memory_lo as u64) | ((max_memory_hi as u64) << 32);
    let config_bytes = match unsafe { borrow_host_slice(config_ptr, config_len) } {
        Ok(s) => s,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    let meta_bytes = match unsafe { borrow_host_slice(meta_ptr, meta_len) } {
        Ok(s) => s,
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    spill_sort_begin_slice(max_memory_bytes, config_bytes, meta_bytes, begin)
}

/// Slice-level entry point for [`spill_sort_push_abi`].
pub fn spill_sort_push_slice(chunk: &[u8]) -> u32 {
    let mut session = match SPILL_SORT_SESSION.with(|cell| cell.borrow_mut().take()) {
        Some(s) => s,
        None => {
            let err = AbiError::config("no active spill-sort session (call mw_sort_begin first)");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    let mut buf = take_output_buf();
    match session.push(chunk, &mut buf) {
        Ok(SpillSortStep::Continue) => {
            SPILL_SORT_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(buf);
            STATUS_OK
        }
        Ok(SpillSortStep::SpillRunReady) => {
            SPILL_SORT_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(buf);
            STATUS_SPILL_RUN_READY
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_sort_push`.
///
/// # Safety
/// Host must pass valid immutable buffer `(chunk_ptr, chunk_len)`.
pub unsafe fn spill_sort_push_abi(chunk_ptr: u32, chunk_len: u32) -> u32 {
    let chunk = match unsafe { borrow_host_slice(chunk_ptr, chunk_len) } {
        Ok(s) => s,
        Err(err) => {
            clear_spill_sort_session();
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    spill_sort_push_slice(chunk)
}

/// Linear-memory FFI entry point backing `mw_sort_ack_spill`.
pub fn spill_sort_ack_spill_abi() -> u32 {
    let mut session = match SPILL_SORT_SESSION.with(|cell| cell.borrow_mut().take()) {
        Some(s) => s,
        None => {
            let err = AbiError::config("no active spill-sort session (call mw_sort_begin first)");
            let status = err.status;
            set_output(err.to_canonical_json());
            return status;
        }
    };
    match session.ack_spill() {
        Ok(()) => {
            SPILL_SORT_SESSION.with(|cell| {
                *cell.borrow_mut() = Some(session);
            });
            set_output(Vec::new());
            STATUS_OK
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_sort_finish`.
pub fn spill_sort_finish_abi() -> u32 {
    let Some(session) = SPILL_SORT_SESSION.with(|cell| cell.borrow_mut().take()) else {
        let err = AbiError::config("no active spill-sort session (call mw_sort_begin first)");
        let status = err.status;
        set_output(err.to_canonical_json());
        return status;
    };
    let mut buf = take_output_buf();
    match session.finish(&mut buf) {
        Ok(SpillSortFinish::DirectOutput) => {
            set_output(buf);
            STATUS_OK
        }
        Ok(SpillSortFinish::FinalSpillRun) => {
            set_output(buf);
            STATUS_FINAL_SPILL_RUN
        }
        Err(err) => {
            let status = err.status;
            set_output(err.to_canonical_json());
            status
        }
    }
}

/// Linear-memory FFI entry point backing `mw_sort_abort`.
pub fn spill_sort_abort_abi() -> u32 {
    clear_spill_sort_session();
    set_output(Vec::new());
    STATUS_OK
}

/// Export the additive ADR-0038 zero-host-import chunked OPFS spill-sort entry points.
#[macro_export]
macro_rules! export_moonwater_spill_sort_v1 {
    ($begin:path) => {
        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_sort_begin(
            max_memory_lo: u32,
            max_memory_hi: u32,
            config_ptr: u32,
            config_len: u32,
            meta_ptr: u32,
            meta_len: u32,
        ) -> u32 {
            // SAFETY: Host passes valid immutable buffers allocated via `mw_alloc`.
            unsafe {
                $crate::spill_sort_begin_abi(
                    max_memory_lo,
                    max_memory_hi,
                    config_ptr,
                    config_len,
                    meta_ptr,
                    meta_len,
                    $begin,
                )
            }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_sort_push(chunk_ptr: u32, chunk_len: u32) -> u32 {
            // SAFETY: Host passes valid immutable buffer allocated via `mw_alloc`.
            unsafe { $crate::spill_sort_push_abi(chunk_ptr, chunk_len) }
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_sort_ack_spill() -> u32 {
            $crate::spill_sort_ack_spill_abi()
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_sort_finish() -> u32 {
            $crate::spill_sort_finish_abi()
        }

        #[cfg(target_arch = "wasm32")]
        #[no_mangle]
        pub extern "C" fn mw_sort_abort() -> u32 {
            $crate::spill_sort_abort_abi()
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_json_is_canonical_and_escaped() {
        let err = AbiError::input("invalid_byte", "bad \"quote\"\nline", Some(4), Some(1));
        assert_eq!(
            String::from_utf8(err.to_canonical_json()).unwrap(),
            r#"{"kind":"invalid_byte","line":4,"message":"bad \"quote\"\nline","record":1}"#
        );
    }

    #[test]
    fn error_json_omits_absent_positions() {
        let err = AbiError::config("missing format");
        assert_eq!(
            String::from_utf8(err.to_canonical_json()).unwrap(),
            r#"{"kind":"invalid_config","message":"missing format"}"#
        );
    }

    #[test]
    fn zero_and_oversized_allocations_are_guarded() {
        assert_eq!(abi_alloc(0), ZERO_LEN_SENTINEL);
        assert_eq!(abi_alloc((MAX_ALLOC_BYTES + 1) as u32), 0);
        // Zero-length dealloc is a safe no-op.
        unsafe { abi_dealloc(ZERO_LEN_SENTINEL, 0) };
        unsafe { abi_dealloc(0, 10) };
    }

    #[test]
    fn invalid_host_slices_return_structured_errors() {
        // SAFETY: Testing error paths where invalid ptr/len are rejected before dereferencing.
        let status = unsafe { execute_abi(0, 5, 0, 0, |_, _| Ok(Vec::new())) };
        assert_eq!(status, STATUS_CONFIG);
        assert!(output_len() > 0);

        let status = unsafe { execute_abi(u32::MAX, 2, 0, 0, |_, _| Ok(Vec::new())) };
        assert_eq!(status, STATUS_CONFIG);

        let status =
            unsafe { execute_abi(1, (MAX_ALLOC_BYTES + 1) as u32, 0, 0, |_, _| Ok(Vec::new())) };
        assert_eq!(status, STATUS_LIMIT);
    }

    #[test]
    fn multi_input_encode_decode_round_trips_and_sorts_canonically() {
        // Zero ports
        let empty_env = encode_multi_inputs(&[]).unwrap();
        assert_eq!(empty_env, 0u32.to_le_bytes());
        assert_eq!(decode_multi_inputs(&empty_env).unwrap(), vec![]);

        // Out-of-order input to encode is serialized in strictly ascending UTF-8 order
        let encoded = encode_multi_inputs(&[("b", b"beta"), ("a", b""), ("c", b"gamma")]).unwrap();
        let decoded = decode_multi_inputs(&encoded).unwrap();
        assert_eq!(
            decoded,
            vec![("a", &b""[..]), ("b", &b"beta"[..]), ("c", &b"gamma"[..])]
        );

        // Encode rejects empty name and duplicates
        assert_eq!(
            encode_multi_inputs(&[("", b"x")]).unwrap_err().status,
            STATUS_CONFIG
        );
        assert_eq!(
            encode_multi_inputs(&[("a", b"1"), ("a", b"2")])
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
    }

    #[test]
    fn multi_input_decode_rejects_malformed_envelopes_with_status_config() {
        // Empty / truncated port_count
        for truncated in [&b""[..], &b"\x01\x00"[..]] {
            assert_eq!(
                decode_multi_inputs(truncated).unwrap_err().status,
                STATUS_CONFIG
            );
        }

        // Huge port_count without payload must fail cleanly without OOM
        let huge_count = u32::MAX.to_le_bytes();
        assert_eq!(
            decode_multi_inputs(&huge_count).unwrap_err().status,
            STATUS_CONFIG
        );

        // Trailing bytes after valid envelope
        let mut with_trailing = encode_multi_inputs(&[("a", b"hi")]).unwrap();
        with_trailing.push(0xFF);
        assert_eq!(
            decode_multi_inputs(&with_trailing).unwrap_err().status,
            STATUS_CONFIG
        );

        // Truncated inside name_len, port_name, data_len, and port_bytes
        let valid = encode_multi_inputs(&[("ab", b"xyz")]).unwrap();
        for cut in 0..valid.len() {
            assert_eq!(
                decode_multi_inputs(&valid[..cut]).unwrap_err().status,
                STATUS_CONFIG,
                "expected truncation error at cut={cut}"
            );
        }

        // Empty port name (name_len == 0)
        let mut empty_name = Vec::new();
        empty_name.extend_from_slice(&1u32.to_le_bytes());
        empty_name.extend_from_slice(&0u32.to_le_bytes());
        empty_name.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            decode_multi_inputs(&empty_name).unwrap_err().status,
            STATUS_CONFIG
        );

        // Non-UTF-8 port name
        let mut bad_utf8 = Vec::new();
        bad_utf8.extend_from_slice(&1u32.to_le_bytes());
        bad_utf8.extend_from_slice(&2u32.to_le_bytes());
        bad_utf8.extend_from_slice(&[0xFF, 0xFE]);
        bad_utf8.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            decode_multi_inputs(&bad_utf8).unwrap_err().status,
            STATUS_CONFIG
        );

        // Unsorted port names ("b" before "a")
        let mut unsorted = Vec::new();
        unsorted.extend_from_slice(&2u32.to_le_bytes());
        unsorted.extend_from_slice(&1u32.to_le_bytes());
        unsorted.extend_from_slice(b"b");
        unsorted.extend_from_slice(&0u32.to_le_bytes());
        unsorted.extend_from_slice(&1u32.to_le_bytes());
        unsorted.extend_from_slice(b"a");
        unsorted.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            decode_multi_inputs(&unsorted).unwrap_err().status,
            STATUS_CONFIG
        );

        // Duplicate port names ("a", "a")
        let mut duplicate = Vec::new();
        duplicate.extend_from_slice(&2u32.to_le_bytes());
        duplicate.extend_from_slice(&1u32.to_le_bytes());
        duplicate.extend_from_slice(b"a");
        duplicate.extend_from_slice(&0u32.to_le_bytes());
        duplicate.extend_from_slice(&1u32.to_le_bytes());
        duplicate.extend_from_slice(b"a");
        duplicate.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            decode_multi_inputs(&duplicate).unwrap_err().status,
            STATUS_CONFIG
        );
    }

    #[test]
    fn execute_abi_v2_dispatches_and_reports_errors() {
        // Invalid host slices fail cleanly before dereferencing.
        let status = unsafe { execute_abi_v2(0, 4, 0, 0, |_, _| Ok(Vec::new())) };
        assert_eq!(status, STATUS_CONFIG);

        // Empty (0-byte) envelope is missing 4-byte port_count -> STATUS_CONFIG.
        let status = unsafe { execute_abi_v2(0, 0, 0, 0, |_, _| Ok(Vec::new())) };
        assert_eq!(status, STATUS_CONFIG);
        assert!(output_len() > 0);

        // Valid envelope allocated via abi_alloc works on 32-bit/wasm32 and we can also test
        // direct decode + handler logic cleanly via `decode_multi_inputs`.
        let env = encode_multi_inputs(&[("a", b"123"), ("b", b"45")]).unwrap();
        let decoded = decode_multi_inputs(&env).unwrap();
        assert_eq!(decoded, vec![("a", &b"123"[..]), ("b", &b"45"[..])]);
    }

    // ------------------------------------------------------------------------
    // moonwater-stream-v1 tests
    // ------------------------------------------------------------------------

    #[test]
    fn stream_port_order_writes_canonical_json_array() {
        assert_eq!(stream_port_order_abi(&["alignments"]), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);

        assert_eq!(stream_port_order_abi(&["targets", "alignments"]), STATUS_OK);
        assert_eq!(output_bytes(), br#"["targets","alignments"]"#);

        assert_eq!(stream_port_order_abi(&[]), STATUS_OK);
        assert_eq!(output_bytes(), b"[]");
    }

    #[test]
    fn stream_meta_parses_defaults_and_all_fields() {
        let from_empty = StreamMeta::parse(b"").unwrap();
        let from_obj = StreamMeta::parse(b"{}").unwrap();
        let from_ws = StreamMeta::parse(b" \n\t { } \r\n ").unwrap();
        assert_eq!(from_empty, StreamMeta::default());
        assert_eq!(from_obj, StreamMeta::default());
        assert_eq!(from_ws, StreamMeta::default());
        assert_eq!(
            from_empty.effective_max_decompressed_bytes(),
            4 * 1024 * 1024 * 1024
        );
        assert_eq!(from_empty.effective_max_input_bytes(), u64::MAX);
        assert_eq!(
            from_empty.effective_max_output_bytes(),
            4 * 1024 * 1024 * 1024
        );
        assert_eq!(from_empty.effective_max_line_bytes(), 1024 * 1024);
        assert_eq!(from_empty.effective_max_record_bytes(), 1024 * 1024 * 1024);
        assert_eq!(from_empty.effective_max_records(), 50_000_000);

        let full = StreamMeta::parse(
            br#"{
                "maxDecompressedBytes": 1000,
                "maxInputBytes": 2000,
                "maxOutputBytes": 3000,
                "maxLineBytes": 4096,
                "maxRecordBytes": 65536,
                "maxRecords": 0
            }"#,
        )
        .unwrap();
        assert_eq!(full.max_decompressed_bytes, Some(1000));
        assert_eq!(full.max_input_bytes, Some(2000));
        assert_eq!(full.max_output_bytes, Some(3000));
        assert_eq!(full.max_line_bytes, Some(4096));
        assert_eq!(full.max_record_bytes, Some(65536));
        assert_eq!(full.max_records, Some(0));
        assert_eq!(full.effective_max_decompressed_bytes(), 1000);
        assert_eq!(full.effective_max_input_bytes(), 2000);
        assert_eq!(full.effective_max_output_bytes(), 3000);
        assert_eq!(full.effective_max_line_bytes(), 4096);
        assert_eq!(full.effective_max_record_bytes(), 65536);
        assert_eq!(full.effective_max_records(), 0);
    }

    #[test]
    fn stream_meta_rejects_unknown_keys_and_invalid_values() {
        let invalid_cases: &[&[u8]] = &[
            b"   ",
            b"[]",
            b"null",
            b"123",
            b"{\"unknown\":1}",
            b"{\"maxRecords\":\"10\"}",
            b"{\"maxRecords\":true}",
            b"{\"maxRecords\":null}",
            b"{\"maxRecords\":-1}",
            b"{\"maxRecords\":1.5}",
            b"{\"maxRecords\":1e3}",
            b"{\"maxRecords\":01}",
            b"{\"maxRecords\":18446744073709551616}",
            b"{\"maxRecords\":1,\"maxRecords\":2}",
            b"{\"maxRecords\":1,}",
            b"{} trailing",
            &[0xff, 0xfe],
        ];
        for &case in invalid_cases {
            let err = StreamMeta::parse(case).unwrap_err();
            assert_eq!(
                err.status, STATUS_CONFIG,
                "expected config err for {case:?}"
            );
            assert_eq!(err.kind, "invalid_config");
        }
    }

    /// Simple line-counting / uppercasing streaming session supporting both
    /// single-port (`["input"]`) and two-port (`["targets","alignments"]`) tests.
    struct MockLineSession {
        targets: Vec<u8>,
        pending: Vec<u8>,
        fail_on_byte: Option<u8>,
        lines_seen: u64,
    }

    impl MockLineSession {
        fn new(fail_on_byte: Option<u8>) -> Self {
            Self {
                targets: Vec::new(),
                pending: Vec::new(),
                fail_on_byte,
                lines_seen: 0,
            }
        }
    }

    impl StreamSession for MockLineSession {
        fn push(&mut self, port: &str, chunk: &[u8], out: &mut Vec<u8>) -> Result<(), AbiError> {
            if let Some(bad) = self.fail_on_byte {
                if chunk.contains(&bad) {
                    return Err(AbiError::input(
                        "forbidden_byte",
                        "saw forbidden byte",
                        None,
                        None,
                    ));
                }
            }
            if port == "targets" {
                self.targets.extend_from_slice(chunk);
                return Ok(());
            }
            self.pending.extend_from_slice(chunk);
            let mut consumed = 0usize;
            while let Some(rel_nl) = self.pending[consumed..].iter().position(|&b| b == b'\n') {
                let end = consumed + rel_nl + 1;
                self.lines_seen += 1;
                out.extend(
                    self.pending[consumed..end]
                        .iter()
                        .map(u8::to_ascii_uppercase),
                );
                consumed = end;
            }
            if consumed > 0 {
                self.pending.drain(..consumed);
            }
            Ok(())
        }

        fn end_port(&mut self, port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
            if port == "targets" {
                return Ok(());
            }
            if !self.pending.is_empty() {
                self.lines_seen += 1;
                out.extend(self.pending.iter().map(u8::to_ascii_uppercase));
                self.pending.clear();
            }
            Ok(())
        }

        fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
            let _ = std::io::Write::write_fmt(
                out,
                format_args!("|targets={};lines={}", self.targets.len(), self.lines_seen),
            );
            Ok(())
        }
    }

    fn run_chunked(
        port_order: &'static [&'static str],
        port_data: &[(&str, &[u8])],
        chunk_size: usize,
        meta: &[u8],
    ) -> Vec<u8> {
        let status = stream_begin_slice(port_order, b"{}", meta, |_, _| {
            Ok(Box::new(MockLineSession::new(None)))
        });
        assert_eq!(status, STATUS_OK);
        assert_eq!(output_len(), 0);

        let mut collected = Vec::new();
        for &(port, bytes) in port_data {
            for chunk in bytes.chunks(chunk_size) {
                assert_eq!(stream_push_slice(port.as_bytes(), chunk), STATUS_OK);
                collected.extend_from_slice(&output_bytes());
            }
            assert_eq!(stream_end_port_slice(port.as_bytes()), STATUS_OK);
            collected.extend_from_slice(&output_bytes());
        }
        assert_eq!(stream_finish_abi(), STATUS_OK);
        collected.extend_from_slice(&output_bytes());
        collected
    }

    #[test]
    fn single_port_streaming_is_chunk_invariant_across_1b_13b_and_full() {
        static PORTS: &[&str] = &["alignments"];
        let payload = b"alpha line one\nbeta line two\ngamma without newline";
        let expected = b"ALPHA LINE ONE\nBETA LINE TWO\nGAMMA WITHOUT NEWLINE|targets=0;lines=3";

        let full = run_chunked(PORTS, &[("alignments", payload)], payload.len(), b"");
        let c13 = run_chunked(PORTS, &[("alignments", payload)], 13, b"{}");
        let c1 = run_chunked(PORTS, &[("alignments", payload)], 1, b"");

        assert_eq!(full, expected);
        assert_eq!(c13, expected);
        assert_eq!(c1, expected);
    }

    #[test]
    fn two_port_ordered_streaming_is_chunk_invariant_and_allows_empty_port() {
        static PORTS: &[&str] = &["targets", "alignments"];
        let targets = b"chr1\t0\t100\nchr2\t50\t200\n";
        let alignments = b"read1\nread2\nread3\n";

        let full = run_chunked(
            PORTS,
            &[("targets", targets), ("alignments", alignments)],
            1024,
            b"{}",
        );
        let c13 = run_chunked(
            PORTS,
            &[("targets", targets), ("alignments", alignments)],
            13,
            b"{}",
        );
        let c1 = run_chunked(
            PORTS,
            &[("targets", targets), ("alignments", alignments)],
            1,
            b"{}",
        );
        assert_eq!(full, c13);
        assert_eq!(full, c1);
        assert_eq!(full, b"READ1\nREAD2\nREAD3\n|targets=23;lines=3");

        // Ending a 0-byte port without any pushes is valid.
        let empty_targets = run_chunked(PORTS, &[("targets", b""), ("alignments", b"x")], 13, b"");
        assert_eq!(empty_targets, b"X|targets=0;lines=1");
    }

    #[cfg(target_pointer_width = "32")]
    #[test]
    fn wasm32_linear_memory_stream_abi_round_trip() {
        static PORTS: &[&str] = &["alignments"];
        let cfg = b"{}";
        let meta = br#"{"maxRecords":100}"#;
        let port = b"alignments";
        let payload = b"hello\nworld\n";

        let alloc_copy = |data: &[u8]| -> (u32, u32) {
            let ptr = abi_alloc(data.len() as u32);
            assert_ne!(ptr, 0);
            if !data.is_empty() {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        data.as_ptr(),
                        ptr as usize as *mut u8,
                        data.len(),
                    );
                }
            }
            (ptr, data.len() as u32)
        };

        let (cp, cl) = alloc_copy(cfg);
        let (mp, ml) = alloc_copy(meta);
        assert_eq!(
            unsafe {
                stream_begin_abi(PORTS, cp, cl, mp, ml, |_, m| {
                    assert_eq!(m.max_records, Some(100));
                    Ok(Box::new(MockLineSession::new(None)))
                })
            },
            STATUS_OK
        );
        unsafe {
            abi_dealloc(cp, cl);
            abi_dealloc(mp, ml);
        }

        let (pp, pl) = alloc_copy(port);
        let mut out = Vec::new();
        for chunk in payload.chunks(5) {
            let (dp, dl) = alloc_copy(chunk);
            assert_eq!(unsafe { stream_push_abi(pp, pl, dp, dl) }, STATUS_OK);
            out.extend_from_slice(&output_bytes());
            unsafe { abi_dealloc(dp, dl) };
        }
        assert_eq!(unsafe { stream_end_port_abi(pp, pl) }, STATUS_OK);
        out.extend_from_slice(&output_bytes());
        unsafe { abi_dealloc(pp, pl) };

        assert_eq!(stream_finish_abi(), STATUS_OK);
        out.extend_from_slice(&output_bytes());
        assert_eq!(out, b"HELLO\nWORLD\n|targets=0;lines=2");

        // execute_abi (v1) round-trip + OUTPUT overlap rejection.
        let (ip, il) = alloc_copy(b"abc");
        let (cp2, cl2) = alloc_copy(b"{}");
        assert_eq!(
            unsafe {
                execute_abi(ip, il, cp2, cl2, |input, _cfg| {
                    Ok(input.to_ascii_uppercase())
                })
            },
            STATUS_OK
        );
        assert_eq!(output_bytes(), b"ABC");
        let out_p = output_ptr();
        let out_l = output_len();
        assert_ne!(out_p, 0);
        assert_eq!(
            unsafe {
                execute_abi(out_p, out_l, cp2, cl2, |input, _cfg| {
                    Ok(input.to_ascii_uppercase())
                })
            },
            STATUS_CONFIG
        );
        assert!(String::from_utf8(output_bytes())
            .unwrap()
            .contains("overlaps module-owned output buffer"));

        // execute_abi_v2 round-trip.
        let env = encode_multi_inputs(&[("a", b"hi"), ("b", b"ok")]).unwrap();
        let (ep, el) = alloc_copy(&env);
        assert_eq!(
            unsafe {
                execute_abi_v2(ep, el, cp2, cl2, |ports, _cfg| {
                    let mut v = Vec::new();
                    for (k, d) in ports {
                        v.extend_from_slice(k.as_bytes());
                        v.push(b'=');
                        v.extend_from_slice(d);
                        v.push(b';');
                    }
                    Ok(v)
                })
            },
            STATUS_OK
        );
        assert_eq!(output_bytes(), b"a=hi;b=ok;");
        unsafe {
            abi_dealloc(ep, el);
            abi_dealloc(ip, il);
            abi_dealloc(cp2, cl2);
        }

        // stream_v2 linear-memory round-trip + OUTPUT overlap rejection on stream_push_abi.
        static SPECS_V2: &[StreamPortSpec] = &[StreamPortSpec::variadic("items", 1)];
        let (cv2, cv2l) = alloc_copy(b"{}");
        let (mv2, mv2l) = alloc_copy(b"{}");
        let (pv2, pv2l) = alloc_copy(b"items");
        let (dv2, dv2l) = alloc_copy(b"xy\n");
        assert_eq!(
            unsafe {
                stream_begin_v2_abi(SPECS_V2, cv2, cv2l, mv2, mv2l, |_, _| {
                    Ok(Box::new(MockVariadicSession {
                        items: 0,
                        cur: Vec::new(),
                    }))
                })
            },
            STATUS_OK
        );
        assert_eq!(unsafe { stream_push_abi(pv2, pv2l, dv2, dv2l) }, STATUS_OK);
        assert_eq!(unsafe { stream_end_item_abi(pv2, pv2l) }, STATUS_OK);
        assert_eq!(output_bytes(), b"xy\n");
        let out_p2 = output_ptr();
        let out_l2 = output_len();
        assert_eq!(
            unsafe { stream_push_abi(pv2, pv2l, out_p2, out_l2) },
            STATUS_CONFIG
        );
        assert!(String::from_utf8(output_bytes())
            .unwrap()
            .contains("overlaps module-owned output buffer"));
        unsafe {
            abi_dealloc(dv2, dv2l);
            abi_dealloc(pv2, pv2l);
            abi_dealloc(mv2, mv2l);
            abi_dealloc(cv2, cv2l);
        }

        // ZERO_LEN_SENTINEL with non-zero len and out-of-bounds wasm32 linear memory.
        assert_eq!(
            unsafe { stream_push_abi(ZERO_LEN_SENTINEL, 4, 0, 0) },
            STATUS_CONFIG
        );
        #[cfg(target_arch = "wasm32")]
        {
            let mem_bytes = (core::arch::wasm32::memory_size(0) as u32).saturating_mul(65_536);
            assert_eq!(
                unsafe { stream_push_abi(mem_bytes.saturating_sub(2), 4, 0, 0) },
                STATUS_CONFIG
            );
            assert!(String::from_utf8(output_bytes())
                .unwrap()
                .contains("linear memory bounds"));
        }
    }

    #[test]
    fn rejects_out_of_order_duplicate_unknown_missing_ports_and_resets_session() {
        static PORTS: &[&str] = &["targets", "alignments"];

        // Calling push/end_port/finish with no active session -> STATUS_CONFIG.
        clear_stream_session();
        assert_eq!(stream_push_slice(b"targets", b"x"), STATUS_CONFIG);
        assert_eq!(stream_end_port_slice(b"targets"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);

        // Out-of-order push (`alignments` before `targets`) -> STATUS_CONFIG + poisons session.
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", b"", |_, _| Ok(Box::new(
                MockLineSession::new(None)
            ))),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"alignments", b"abc"), STATUS_CONFIG);
        assert!(String::from_utf8(output_bytes())
            .unwrap()
            .contains("out-of-order"));
        // Session is poisoned: further push on `targets` fails with STATUS_CONFIG.
        assert_eq!(stream_push_slice(b"targets", b"abc"), STATUS_CONFIG);

        // Unknown port -> STATUS_CONFIG + poisons session.
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", b"", |_, _| Ok(Box::new(
                MockLineSession::new(None)
            ))),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"bogus", b"x"), STATUS_CONFIG);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);

        // Duplicate end_port -> STATUS_CONFIG + poisons session.
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", b"", |_, _| Ok(Box::new(
                MockLineSession::new(None)
            ))),
            STATUS_OK
        );
        assert_eq!(stream_end_port_slice(b"targets"), STATUS_OK);
        assert_eq!(stream_end_port_slice(b"targets"), STATUS_CONFIG);
        assert_eq!(stream_end_port_slice(b"alignments"), STATUS_CONFIG);

        // Finish before all ports ended -> STATUS_CONFIG + poisons session.
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", b"", |_, _| Ok(Box::new(
                MockLineSession::new(None)
            ))),
            STATUS_OK
        );
        assert_eq!(stream_end_port_slice(b"targets"), STATUS_OK);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
        assert_eq!(stream_end_port_slice(b"alignments"), STATUS_CONFIG);

        // Session error during push clears/poisons session, and fresh begin resets cleanly.
        assert_eq!(
            stream_begin_slice(&["alignments"], b"{}", b"", |_, _| Ok(Box::new(
                MockLineSession::new(Some(b'!'))
            ))),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"alignments", b"ok\n"), STATUS_OK);
        assert_eq!(output_bytes(), b"OK\n");
        assert_eq!(stream_push_slice(b"alignments", b"bad!"), STATUS_INPUT);
        assert!(String::from_utf8(output_bytes())
            .unwrap()
            .contains("\"kind\":\"forbidden_byte\""));
        // Poisoned: finish fails.
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);
        // Fresh begin succeeds cleanly.
        let recovered = run_chunked(&["alignments"], &[("alignments", b"good\n")], 2, b"{}");
        assert_eq!(recovered, b"GOOD\n|targets=0;lines=1");
    }

    #[test]
    fn enforces_meta_input_and_output_byte_limits_and_abi_pointer_guards() {
        static PORTS: &[&str] = &["alignments"];

        // Invalid meta in begin fails with STATUS_CONFIG and leaves no active session.
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", br#"{"bogus":1}"#, |_, _| Ok(Box::new(
                MockLineSession::new(None)
            ))),
            STATUS_CONFIG
        );
        assert_eq!(stream_push_slice(b"alignments", b"a"), STATUS_CONFIG);

        // maxInputBytes exceeded -> STATUS_LIMIT and clears session.
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", br#"{"maxInputBytes":4}"#, |_, _| Ok(
                Box::new(MockLineSession::new(None))
            )),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"alignments", b"ab"), STATUS_OK);
        assert_eq!(stream_push_slice(b"alignments", b"cde"), STATUS_LIMIT);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);

        // maxOutputBytes exceeded -> STATUS_LIMIT and clears session.
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", br#"{"maxOutputBytes":5}"#, |_, _| Ok(
                Box::new(MockLineSession::new(None))
            )),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"alignments", b"abcdef\n"), STATUS_LIMIT);
        assert_eq!(stream_finish_abi(), STATUS_CONFIG);

        // Invalid host pointers fail safely before dereferencing.
        assert_eq!(
            unsafe {
                stream_begin_abi(PORTS, 0, 4, 0, 0, |_, _| {
                    Ok(Box::new(MockLineSession::new(None)))
                })
            },
            STATUS_CONFIG
        );
        assert_eq!(unsafe { stream_push_abi(0, 4, 0, 0) }, STATUS_CONFIG);
        assert_eq!(
            unsafe { stream_push_abi(1, (MAX_ALLOC_BYTES + 1) as u32, 0, 0) },
            STATUS_LIMIT
        );
        assert_eq!(unsafe { stream_end_port_abi(0, 4) }, STATUS_CONFIG);
    }

    #[test]
    fn stream_push_reuses_output_buffer_allocation_across_chunks() {
        static PORTS: &[&str] = &["alignments"];
        assert_eq!(
            stream_begin_slice(PORTS, b"{}", b"{}", |_, _| Ok(Box::new(
                MockLineSession::new(None)
            ))),
            STATUS_OK
        );

        // Pre-warm OUTPUT with a 1024-byte emission.
        let warm = vec![b'a'; 1023];
        let mut first = warm.clone();
        first.push(b'\n');
        assert_eq!(stream_push_slice(b"alignments", &first), STATUS_OK);
        let warmed_ptr = OUTPUT.with(|cell| cell.borrow().as_ptr() as usize);
        let warmed_cap = OUTPUT.with(|cell| cell.borrow().capacity());
        assert_ne!(warmed_ptr, 0);
        assert!(warmed_cap >= 1024);

        // Subsequent emissions <= warmed_cap reuse the exact same backing allocation.
        for _ in 0..8 {
            assert_eq!(
                stream_push_slice(b"alignments", b"smaller line\n"),
                STATUS_OK
            );
            assert_eq!(
                OUTPUT.with(|cell| cell.borrow().as_ptr() as usize),
                warmed_ptr
            );
            assert_eq!(OUTPUT.with(|cell| cell.borrow().capacity()), warmed_cap);
            assert_eq!(output_bytes(), b"SMALLER LINE\n");
        }

        // Empty emission preserves OUTPUT capacity as well.
        assert_eq!(
            stream_push_slice(b"alignments", b"partial_no_nl"),
            STATUS_OK
        );
        assert_eq!(output_len(), 0);
        assert_eq!(OUTPUT.with(|cell| cell.borrow().capacity()), warmed_cap);

        assert_eq!(stream_end_port_slice(b"alignments"), STATUS_OK);
        assert_eq!(output_bytes(), b"PARTIAL_NO_NL");
        assert_eq!(stream_finish_abi(), STATUS_OK);
    }

    struct MockVariadicSession {
        items: usize,
        cur: Vec<u8>,
    }

    impl StreamSession for MockVariadicSession {
        fn push(&mut self, _port: &str, chunk: &[u8], _out: &mut Vec<u8>) -> Result<(), AbiError> {
            self.cur.extend_from_slice(chunk);
            Ok(())
        }

        fn end_item(&mut self, _port: &str, out: &mut Vec<u8>) -> Result<(), AbiError> {
            self.items += 1;
            if self.items > 1 {
                out.push(b'|');
            }
            out.extend_from_slice(&self.cur);
            self.cur.clear();
            Ok(())
        }

        fn end_port(&mut self, _port: &str, _out: &mut Vec<u8>) -> Result<(), AbiError> {
            Ok(())
        }

        fn finish(self: Box<Self>, out: &mut Vec<u8>) -> Result<(), AbiError> {
            out.extend_from_slice(format!(":{}", self.items).as_bytes());
            Ok(())
        }
    }

    #[test]
    fn stream_v2_variadic_lifecycle_and_errors() {
        static SPECS: &[StreamPortSpec] = &[StreamPortSpec::variadic("alignments", 1)];
        assert_eq!(stream_port_order_v2_abi(SPECS), STATUS_OK);
        assert_eq!(output_bytes(), br#"["alignments"]"#);
        assert_eq!(stream_port_specs_abi(SPECS), STATUS_OK);
        assert_eq!(
            output_bytes(),
            br#"[{"minItems":1,"name":"alignments","variadic":true}]"#
        );

        // Happy path: 3 items, including a 0-byte item and chunked pushes.
        assert_eq!(
            stream_begin_v2_slice(SPECS, b"{}", b"{}", |_, _| Ok(Box::new(
                MockVariadicSession {
                    items: 0,
                    cur: Vec::new()
                }
            ))),
            STATUS_OK
        );
        let mut collected = Vec::new();
        assert_eq!(stream_push_slice(b"alignments", b"ab"), STATUS_OK);
        assert_eq!(stream_push_slice(b"alignments", b"c"), STATUS_OK);
        assert_eq!(stream_end_item_slice(b"alignments"), STATUS_OK);
        collected.extend_from_slice(&output_bytes());
        // 0-byte item ended without prior push
        assert_eq!(stream_end_item_slice(b"alignments"), STATUS_OK);
        collected.extend_from_slice(&output_bytes());
        assert_eq!(stream_push_slice(b"alignments", b"xyz"), STATUS_OK);
        assert_eq!(stream_end_item_slice(b"alignments"), STATUS_OK);
        collected.extend_from_slice(&output_bytes());
        assert_eq!(stream_end_port_slice(b"alignments"), STATUS_OK);
        collected.extend_from_slice(&output_bytes());
        assert_eq!(stream_finish_abi(), STATUS_OK);
        collected.extend_from_slice(&output_bytes());
        assert_eq!(collected, b"abc||xyz:3");

        // Unterminated item fails closed on end_port with `unterminated_stream_item`.
        assert_eq!(
            stream_begin_v2_slice(SPECS, b"{}", b"{}", |_, _| Ok(Box::new(
                MockVariadicSession {
                    items: 0,
                    cur: Vec::new()
                }
            ))),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"alignments", b"abc"), STATUS_OK);
        assert_eq!(stream_end_port_slice(b"alignments"), STATUS_CONFIG);
        assert!(String::from_utf8(output_bytes())
            .unwrap()
            .contains("unterminated_stream_item"));

        // Too few items fails closed with `too_few_input_items`.
        assert_eq!(
            stream_begin_v2_slice(SPECS, b"{}", b"{}", |_, _| Ok(Box::new(
                MockVariadicSession {
                    items: 0,
                    cur: Vec::new()
                }
            ))),
            STATUS_OK
        );
        assert_eq!(stream_end_port_slice(b"alignments"), STATUS_CONFIG);
        assert!(String::from_utf8(output_bytes())
            .unwrap()
            .contains("too_few_input_items"));

        // maxItems enforcement fails closed with `too_many_items`.
        assert_eq!(
            stream_begin_v2_slice(SPECS, b"{}", br#"{"maxItems":2}"#, |_, _| Ok(Box::new(
                MockVariadicSession {
                    items: 0,
                    cur: Vec::new()
                }
            ))),
            STATUS_OK
        );
        assert_eq!(stream_push_slice(b"alignments", b"1"), STATUS_OK);
        assert_eq!(stream_end_item_slice(b"alignments"), STATUS_OK);
        assert_eq!(stream_push_slice(b"alignments", b"2"), STATUS_OK);
        assert_eq!(stream_end_item_slice(b"alignments"), STATUS_OK);
        assert_eq!(stream_push_slice(b"alignments", b"3"), STATUS_LIMIT);
        assert!(String::from_utf8(output_bytes())
            .unwrap()
            .contains("too_many_items"));

        // maxItems == 0 rejected in StreamMeta.
        assert_eq!(
            StreamMeta::parse(br#"{"maxItems":0}"#).unwrap_err().status,
            STATUS_CONFIG
        );

        // end_item rejected on non-variadic port.
        static SINGLE_SPECS: &[StreamPortSpec] = &[StreamPortSpec::single("header")];
        assert_eq!(
            stream_begin_v2_slice(SINGLE_SPECS, b"{}", b"{}", |_, _| Ok(Box::new(
                MockVariadicSession {
                    items: 0,
                    cur: Vec::new()
                }
            ))),
            STATUS_OK
        );
        assert_eq!(stream_end_item_slice(b"header"), STATUS_CONFIG);
    }

    #[test]
    fn host_slice_guards_reject_sentinel_overflow_and_output_overlap() {
        // Zero-length sentinel with non-zero length -> STATUS_CONFIG.
        let err = unsafe { borrow_host_slice_usize(ZERO_LEN_SENTINEL as usize, 4) }.unwrap_err();
        assert_eq!(err.status, STATUS_CONFIG);
        assert!(err.message.contains("zero-length sentinel"));

        // Size > MAX_ALLOC_BYTES still maps to STATUS_LIMIT even when ptr == ZERO_LEN_SENTINEL.
        let err = unsafe {
            borrow_host_slice_usize(ZERO_LEN_SENTINEL as usize, (MAX_ALLOC_BYTES + 1) as u32)
        }
        .unwrap_err();
        assert_eq!(err.status, STATUS_LIMIT);

        // Pointer + length overflow -> STATUS_CONFIG.
        let err = unsafe { borrow_host_slice_usize(usize::MAX - 1, 4) }.unwrap_err();
        assert_eq!(err.status, STATUS_CONFIG);
        let err32 = unsafe { borrow_host_slice(u32::MAX - 1, 4) }.unwrap_err();
        assert_eq!(err32.status, STATUS_CONFIG);

        // Disjoint heap allocation succeeds and round-trips through execute/stream semantics.
        let payload = b"moonwater\n";
        let layout = Layout::from_size_align(payload.len(), 1).unwrap();
        let raw_ptr = unsafe { alloc(layout) };
        assert!(!raw_ptr.is_null());
        unsafe {
            std::ptr::copy_nonoverlapping(payload.as_ptr(), raw_ptr, payload.len());
            let borrowed = borrow_host_slice_usize(raw_ptr as usize, payload.len() as u32).unwrap();
            assert_eq!(borrowed, payload);
            dealloc(raw_ptr, layout);
        }

        // Exact overlap, partial overlap, and cleared-buffer capacity overlap with OUTPUT -> STATUS_CONFIG.
        set_output(vec![b'x'; 64]);
        let (out_addr, out_len, out_cap) = OUTPUT.with(|cell| {
            let b = cell.borrow();
            (b.as_ptr() as usize, b.len() as u32, b.capacity())
        });
        assert!(out_cap >= 64);
        assert_eq!(
            unsafe { borrow_host_slice_usize(out_addr, out_len) }
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        assert_eq!(
            unsafe { borrow_host_slice_usize(out_addr + 8, 4) }
                .unwrap_err()
                .status,
            STATUS_CONFIG
        );
        // Overlapping the spare capacity after clearing OUTPUT is also rejected.
        let _ = take_output_buf();
        OUTPUT.with(|cell| {
            let mut b = cell.borrow_mut();
            b.reserve(64);
        });
        let spare_addr = OUTPUT.with(|cell| cell.borrow().as_ptr() as usize);
        let spare_err = unsafe { borrow_host_slice_usize(spare_addr, 4) }.unwrap_err();
        assert_eq!(spare_err.status, STATUS_CONFIG);
        assert!(spare_err
            .message
            .contains("overlaps module-owned output buffer"));
    }
}

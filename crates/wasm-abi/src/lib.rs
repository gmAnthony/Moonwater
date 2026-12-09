//! Isolated linear-memory FFI runtime for `moonwater-abi-v1` and `moonwater-abi-v2`.
//!
//! Contracts:
//! - `specs/types/moonwater-abi-v1.md` (approved in ADR-0002)
//! - `specs/types/moonwater-abi-v2.md` (approved in ADR-0007)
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

/// Execution succeeded; output buffer holds canonical result bytes.
pub const STATUS_OK: u32 = 0;
/// Scientific or format input rejection; output buffer holds structured JSON.
pub const STATUS_INPUT: u32 = 2;
/// Invalid configuration or ABI protocol error; output buffer holds structured JSON.
pub const STATUS_CONFIG: u32 = 3;
/// Execution resource or arithmetic limit exceeded; output buffer holds structured JSON.
pub const STATUS_LIMIT: u32 = 4;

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
        Self {
            status: STATUS_CONFIG,
            kind: "invalid_config",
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
}

fn set_output(bytes: Vec<u8>) {
    OUTPUT.with(|cell| {
        *cell.borrow_mut() = bytes;
    });
}

/// Pointer to the most recent output buffer. Stable until the next `execute_abi` call.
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

/// Validate a `(ptr, len)` pair from the WASM host and construct an immutable slice.
///
/// # Safety
/// For `len > 0`, `[ptr .. ptr + len]` must point to valid initialized bytes in
/// linear memory for the duration of the returned borrow.
unsafe fn borrow_host_slice<'a>(ptr: u32, len: u32) -> Result<&'a [u8], AbiError> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr == 0 {
        return Err(AbiError::config("null pointer with non-zero length"));
    }
    if ptr.checked_add(len).is_none() {
        return Err(AbiError::config("pointer + length overflowed u32"));
    }
    if (len as usize) > MAX_ALLOC_BYTES {
        return Err(AbiError::limit(
            "limit_exceeded",
            format!("input slice exceeds {MAX_ALLOC_BYTES} byte ABI limit"),
        ));
    }
    // SAFETY: Non-null, checked against u32 overflow and MAX_ALLOC_BYTES;
    // host guarantees `[ptr .. ptr + len]` is initialized linear memory.
    Ok(unsafe { std::slice::from_raw_parts(ptr as usize as *const u8, len as usize) })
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
}

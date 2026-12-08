//! Isolated linear-memory FFI runtime for `moonwater-abi-v1`.
//!
//! Contract: `specs/types/moonwater-abi-v1.md` (approved in ADR-0002).
//! License: `MIT OR Apache-2.0`.
//!
//! This crate owns the single `unsafe` WebAssembly linear-memory boundary so
//! that scientific microtool crates (such as `moonwater-seq-stats`) remain
//! `#![forbid(unsafe_code)]` and cleanly copy-pasteable.

use std::alloc::{alloc, dealloc, Layout};
use std::cell::RefCell;
use std::fmt::Write as _;

/// `moonwater-abi-v1` version identifier returned by `mw_abi_version`.
pub const ABI_VERSION: u32 = 1;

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
}

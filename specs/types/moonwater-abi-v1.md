# ABI Specification: `moonwater-abi-v1`

- **ABI ID:** `moonwater-abi-v1`
- **Version:** `1`
- **Status:** Approved (2026-12-07, Anthony Miller; see [ADR-0002](../../docs/decisions/0002-seq-stats-and-wasm-abi-v1.md))
- **Target:** `wasm32-unknown-unknown` (browser Web Worker & Node/standalone hosts)
- **Imports:** None (empty import object `{}`)

## 1. Design Goals

`moonwater-abi-v1` replaces the development-only 64 KiB fixed-arena
`calibration-abi-v1` for real single-input/single-output Moonwater microtools:

1. **Zero external dependencies** in both Rust and the TypeScript host adapter
   (no `wasm-bindgen`, no `serde`).
2. **Zero host imports (`{}`)** — the compiled WASM module cannot perform
   network I/O, filesystem access, clock reads, environment lookups, or ambient
   randomness ([Constitution Articles 3 & 4](../../CONSTITUTION.md)).
3. **Dynamic buffer sizing** — inputs and outputs are allocated dynamically in
   WASM linear memory up to host policy limits (e.g., 5 MiB in the browser
   workbench), eliminating `calibration-abi-v1`'s 64 KiB arena ceiling and 2 KiB
   output ceiling.
4. **Isolated `unsafe` FFI boundary** — a single small shared Rust helper crate
   (`crates/wasm-abi`) owns the ~60 lines of linear-memory FFI code with written
   safety invariants, allowing every scientific microtool crate (such as
   `crates/seq-stats`) to remain `#![forbid(unsafe_code)]` and directly
   copy-pasteable.
5. **Structured error reporting** — distinguishes scientific/format input
   errors, configuration errors, and resource-limit errors from WASM traps.

*(Multi-port tools with multiple named input/output streams will introduce
`moonwater-abi-v2` when the first multi-port microtool is built.)*

## 2. Required WASM Exports

Every `moonwater-abi-v1` module exports:

```text
memory: WebAssembly.Memory
mw_abi_version() -> u32
mw_alloc(len: u32) -> u32
mw_dealloc(ptr: u32, len: u32)
mw_execute(input_ptr: u32, input_len: u32, config_ptr: u32, config_len: u32) -> u32
mw_output_ptr() -> u32
mw_output_len() -> u32
```

### Semantics

- **`mw_abi_version() -> u32`**: Must return `1`. The host verifies this during
  `prepare()` before execution.
- **`mw_alloc(len: u32) -> u32`**: Allocates a byte buffer of exact length `len`
  with alignment 1 and returns its non-zero pointer in linear memory.
  - For `len == 0`, returns a valid non-null dangling/sentinel pointer (`1`)
    that `mw_dealloc(ptr, 0)` accepts as a no-op.
  - Returns `0` if `len` exceeds the module's allocation limit or allocation
    cannot be satisfied.
- **`mw_dealloc(ptr: u32, len: u32)`**: Releases a buffer previously returned by
  `mw_alloc(len)` with the exact same `ptr` and `len`. No-op if `len == 0` or
  `ptr == 0`.
- **`mw_execute(input_ptr, input_len, config_ptr, config_len) -> u32`**:
  - Borrows `input` (`[input_ptr .. input_ptr + input_len]`) and `config`
    (`[config_ptr .. config_ptr + config_len]`) immutably for the duration of
    the call. The host remains responsible for calling `mw_dealloc` on both
    buffers after `mw_execute` returns.
  - Note: the host must re-read `exports.memory.buffer` after `mw_alloc` or
    `mw_execute` because WASM memory growth detaches prior `ArrayBuffer` views.
  - Stores the result bytes (or UTF-8 error JSON on non-zero status) in a
    module-owned output buffer accessible via `mw_output_ptr()` and
    `mw_output_len()` until the next `mw_execute` call or instance disposal.
- **`mw_output_ptr() -> u32`** and **`mw_output_len() -> u32`**: Return the
  pointer and byte length of the output produced by the most recent
  `mw_execute` call (`0` length before any call).

## 3. Status Codes

| Code | Name | Output buffer contents | Host workbench failure mapping |
| --- | --- | --- | --- |
| `0` | `OK` | Canonical output bytes defined by the tool's output contract | Success |
| `2` | `INPUT_ERROR` | UTF-8 JSON: `{"kind":"...","message":"..."}` (optional `"line"`, `"record"`) | `input` (scientific/format input rejection) |
| `3` | `CONFIG_ERROR` | UTF-8 JSON: `{"kind":"invalid_config","message":"..."}` | `config` (configuration rejected) |
| `4` | `LIMIT_ERROR` | UTF-8 JSON: `{"kind":"limit_exceeded","message":"..."}` | `limit` (resource/size limit exceeded) |
| *(trap)* | WASM trap | Unspecified; instance is discarded | `trap` (module abort; not a scientific input error) |

Any status code outside `{0, 2, 3, 4}` is treated by the host as a
`preparation` / protocol error.

## 4. Safety Invariants (`crates/wasm-abi`)

The single shared `crates/wasm-abi` helper crate is the only crate using
`unsafe` for WASM FFI (requiring maintainer review under Constitution Article
11):

1. `wasm32-unknown-unknown` is single-threaded (no `atomics` feature), so module
   execution is strictly sequential inside one instance.
2. `mw_alloc` uses `Box::into_raw(vec![0u8; len].into_boxed_slice())` (or
   `std::alloc::alloc` with exact `Layout::from_size_align(len, 1)`), rejecting
   `len > MAX_ALLOC_BYTES` before allocating.
3. `mw_dealloc` only frees allocations matching the exact `Layout` created by
   `mw_alloc` and ignores `len == 0` / `ptr == 0`.
4. `mw_execute` validates non-null pointers when `len > 0` and checks
   `ptr.checked_add(len)` against bounds before constructing `&[u8]` slices.
5. Output bytes are held in a `RefCell<Vec<u8>>` (no `static mut` aliasing
   risk); `mw_output_ptr` / `mw_output_len` read from that buffer without
   mutating it.

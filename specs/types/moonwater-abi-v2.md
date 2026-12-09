# ABI Specification: `moonwater-abi-v2`

- **ABI ID:** `moonwater-abi-v2`
- **Version:** `2`
- **Status:** Approved (2026-12-09, Anthony Miller; see [ADR-0007](../../docs/decisions/0007-multi-input-contracts-and-wasm-abi-v2.md))
- **Target:** `wasm32-unknown-unknown` (browser Web Worker & Node/standalone hosts)
- **Imports:** None (empty import object `{}`)

## 1. Design Goals

`moonwater-abi-v2` extends `moonwater-abi-v1` to multi-input microtools (such as
`moonwater.bed-intersect` taking named ports `a` and `b`) while keeping
`moonwater-abi-v1` 100% unchanged for single-input tools:

1. **Zero external dependencies** in both Rust (`crates/wasm-abi`) and the
   TypeScript host adapter (`web/src/workbench/adapter.ts`).
2. **Zero host imports (`{}`)** — the compiled WASM module cannot perform
   network I/O, filesystem access, clock reads, environment lookups, or ambient
   randomness ([Constitution Articles 3 & 4](../../CONSTITUTION.md)).
3. **Identical 6-export linear-memory surface** — reuses the exact same
   allocation, execution, and output-retrieval exports and status codes as
   `moonwater-abi-v1`, distinguishing multi-input modules via
   `mw_abi_version() == 2`.
4. **Canonical named-port framing** — carries any number of named binary input
   ports in a deterministic, length-prefixed little-endian envelope sorted in
   strictly ascending UTF-8 byte order.
5. **Isolated `unsafe` FFI boundary** — `decode_multi_inputs` and
   `encode_multi_inputs` are pure safe Rust; `execute_abi_v2` reuses the single
   reviewed `borrow_host_slice` boundary in `crates/wasm-abi`, keeping every
   scientific microtool crate `#![forbid(unsafe_code)]`.

## 2. Required WASM Exports

Every `moonwater-abi-v2` module exports:

```text
memory: WebAssembly.Memory
mw_abi_version() -> u32
mw_alloc(len: u32) -> u32
mw_dealloc(ptr: u32, len: u32)
mw_execute(inputs_ptr: u32, inputs_len: u32, config_ptr: u32, config_len: u32) -> u32
mw_output_ptr() -> u32
mw_output_len() -> u32
```

### Semantics

- **`mw_abi_version() -> u32`**: Must return `2`. The host verifies this during
  `prepare()` before execution.
- **`mw_alloc(len: u32) -> u32`** and **`mw_dealloc(ptr: u32, len: u32)`**:
  Identical to `moonwater-abi-v1` (alignment 1, `MAX_ALLOC_BYTES = 16 MiB`,
  sentinel `1` for `len == 0`, returns `0` on failure).
- **`mw_execute(inputs_ptr, inputs_len, config_ptr, config_len) -> u32`**:
  - Borrows the binary multi-input envelope `[inputs_ptr .. inputs_ptr + inputs_len]`
    and the canonical UTF-8 JSON configuration `[config_ptr .. config_ptr + config_len]`
    immutably for the duration of the call.
  - The host must re-read `exports.memory.buffer` after `mw_alloc` or
    `mw_execute` because WASM memory growth detaches prior `ArrayBuffer` views,
    and remains responsible for calling `mw_dealloc` on both buffers after
    `mw_execute` returns.
  - Decodes the multi-input envelope before invoking the tool handler. Framing
    or port-ordering errors return `STATUS_CONFIG = 3` with structured error JSON.
  - Stores result bytes (or UTF-8 error JSON on non-zero status) in the
    module-owned output buffer readable via `mw_output_ptr()` and
    `mw_output_len()`.
- **`mw_output_ptr() -> u32`** and **`mw_output_len() -> u32`**: Return the
  pointer and byte length of the output produced by the most recent
  `mw_execute` call (`0` length before any call).

## 3. Binary Multi-Input Envelope

`inputs_ptr .. inputs_ptr + inputs_len` contains a single canonical binary
envelope using unsigned 32-bit little-endian integers (`u32_le`):

```text
u32_le port_count
for i in 0..port_count:
  u32_le name_len
  u8[name_len] port_name    // valid UTF-8, non-empty, strictly ascending UTF-8 byte order
  u32_le data_len
  u8[data_len] port_bytes   // raw payload bytes for this input port
```

### Canonicality & Validation Rules

Decoders (`decode_multi_inputs`) MUST validate all of the following without
panicking or over-allocating, returning `STATUS_CONFIG = 3` (`invalid_config`)
on any violation:

1. **Header present:** `inputs_len >= 4`.
2. **Exact framing:** Every `name_len` and `data_len` fits within the remaining
   bytes using checked arithmetic; no truncated headers or payloads.
3. **No trailing bytes:** After reading `port_count` ports, the cursor must
   equal `inputs_len` exactly.
4. **Valid non-empty UTF-8 port names:** `name_len > 0` and `port_name` is valid
   UTF-8.
5. **Strictly ascending unique port names:** For every adjacent pair
   `(prev_name, cur_name)`, `prev_name.as_bytes() < cur_name.as_bytes()` must
   hold. Duplicate or out-of-order port names are rejected with `STATUS_CONFIG = 3`.
6. **Tool port-set validation:** The tool handler verifies that every required
   port declared in its contract is present and rejects any unknown extra port
   with `STATUS_CONFIG = 3`.

## 4. Status Codes

| Code | Name | Output buffer contents | Host workbench failure mapping |
| --- | --- | --- | --- |
| `0` | `OK` | Canonical output bytes defined by the tool's output contract | Success |
| `2` | `INPUT_ERROR` | UTF-8 JSON: `{"kind":"...","message":"..."}` (optional `"line"`, `"record"`) | `input` (scientific/format input rejection) |
| `3` | `CONFIG_ERROR` | UTF-8 JSON: `{"kind":"invalid_config","message":"..."}` | `config` (configuration or ABI envelope/port error) |
| `4` | `LIMIT_ERROR` | UTF-8 JSON: `{"kind":"limit_exceeded","message":"..."}` | `limit` (resource/size limit exceeded) |
| *(trap)* | WASM trap | Unspecified; instance is discarded | `trap` (module abort; not a scientific input error) |

Any status code outside `{0, 2, 3, 4}` is treated by the host as a
`preparation` / protocol error.

## 5. Safety Invariants (`crates/wasm-abi`)

`moonwater-abi-v2` preserves all five safety invariants of `moonwater-abi-v1`
(`specs/types/moonwater-abi-v1.md` Section 4) and introduces no additional
`unsafe` blocks:

1. `borrow_host_slice` validates pointer non-nullness, `checked_add` overflow,
   and `MAX_ALLOC_BYTES` before forming `&[u8]`.
2. `decode_multi_inputs` operates strictly on safe `&[u8]` slices, caps initial
   `Vec` capacity so a malicious `port_count` cannot trigger an OOM panic before
   bounds validation, and uses checked offset arithmetic throughout.
3. All tool-specific scientific crates remain `#![forbid(unsafe_code)]`.

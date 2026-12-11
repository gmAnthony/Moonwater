# ABI Specification: `moonwater-stream-v1`

- **ABI ID:** `moonwater-stream-v1`
- **Version:** `1`
- **Status:** Approved (2026-12-11, Anthony Miller; see [ADR-0013](../../docs/decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md))
- **Target:** `wasm32-unknown-unknown` (browser Web Worker & Node/standalone hosts)
- **Imports:** None (empty import object `{}`)

## 1. Design Goals

`moonwater-stream-v1` is an **additive** push-streaming WebAssembly ABI
exported alongside `moonwater-abi-v1` (`mw_abi_version() == 1`) or
`moonwater-abi-v2` (`mw_abi_version() == 2`). It enables bounded-memory
streaming over multi-gigabyte biological inputs (such as clinical BAM and
FASTQ files) while preserving 100% backward compatibility with whole-buffer
`mw_execute(...)`:

1. **Zero external dependencies** in both Rust (`crates/wasm-abi`) and the
   TypeScript host runtime.
2. **Zero host imports (`{}`)** — the compiled WASM module cannot perform
   network I/O, filesystem access, clock reads, environment lookups, or ambient
   randomness ([Constitution Articles 3 & 4](../../CONSTITUTION.md)).
3. **100% backwards-compatible & feature-detectable** — existing
   `moonwater-abi-v1` / `moonwater-abi-v2` exports remain intact; streaming
   hosts detect support via `mw_stream_abi_version() == 1`.
4. **Bounded chunk transfers (`<= 16 MiB`)** — every chunk pushed across the
   linear-memory boundary respects `MAX_ALLOC_BYTES = 16 MiB`, allowing hosts
   to tune chunk size to device memory (e.g. `navigator.deviceMemory`) as a
   pure execution setting ([Constitution Article 5](../../CONSTITUTION.md)).
5. **Explicit multi-port ingestion order** — multi-input tools declare the
   exact sequence in which ports must be streamed via `mw_stream_port_order()`
   (for example `["targets","alignments"]`), allowing smaller index ports to be
   loaded before streaming multi-gigabyte primary inputs in `O(1)` passes.
6. **Strict separation of scientific `config` and execution `meta`** —
   scientific parameters and defensive execution limits (`StreamMeta`) are
   passed as separate JSON payloads to `mw_stream_begin`.
7. **Isolated `unsafe` FFI boundary** — all linear-memory slice borrowing
   reuses `crates/wasm-abi`'s single reviewed `borrow_host_slice` / `OUTPUT` /
   `RefCell` boundary, keeping every scientific microtool crate
   `#![forbid(unsafe_code)]`.

## 2. Required WASM Exports

Every `moonwater-stream-v1` module exports the standard linear-memory surface
from `moonwater-abi-v1` or `moonwater-abi-v2` **plus** six additive streaming
exports:

```text
// Inherited from moonwater-abi-v1 / moonwater-abi-v2 (100% preserved)
memory: WebAssembly.Memory
mw_abi_version() -> u32
mw_alloc(len: u32) -> u32
mw_dealloc(ptr: u32, len: u32)
mw_execute(...) -> u32
mw_output_ptr() -> u32
mw_output_len() -> u32

// Additive moonwater-stream-v1 exports
mw_stream_abi_version() -> u32
mw_stream_port_order() -> u32
mw_stream_begin(config_ptr: u32, config_len: u32, meta_ptr: u32, meta_len: u32) -> u32
mw_stream_push(port_ptr: u32, port_len: u32, chunk_ptr: u32, chunk_len: u32) -> u32
mw_stream_end_port(port_ptr: u32, port_len: u32) -> u32
mw_stream_finish() -> u32
```

### Export Semantics

- **`mw_stream_abi_version() -> u32`**:
  - Must return `1` (`STREAM_ABI_VERSION`).
  - Hosts probe for this export before invoking any other `mw_stream_*`
    function.

- **`mw_stream_port_order() -> u32`**:
  - Writes a canonical, compact UTF-8 JSON array of port names in required
    streaming ingestion order (e.g., `["alignments"]` or
    `["targets","alignments"]`) into the module output buffer readable via
    `mw_output_ptr()` / `mw_output_len()`.
  - Returns `STATUS_OK (0)`.
  - Does not require or disturb an active streaming session.

- **`mw_stream_begin(config_ptr, config_len, meta_ptr, meta_len) -> u32`**:
  - Unconditionally resets/clears any prior streaming session (whether active,
    finished, or previously poisoned by an error).
  - Borrows `[config_ptr .. config_ptr + config_len]` (scientific configuration
    JSON) and `[meta_ptr .. meta_ptr + meta_len]` (optional execution `meta`
    JSON; empty slice `meta_len == 0` or `{}` selects all defaults).
  - The host remains responsible for calling `mw_dealloc` on both buffers after
    `mw_stream_begin` returns, and must re-read `exports.memory.buffer` after
    any call that may grow linear memory.
  - Validates `meta` strictly (Section 3) before invoking the tool's session
    constructor with `(config, StreamMeta)`.
  - On `STATUS_OK (0)`: the new session is active and the module output buffer
    is empty (`mw_output_len() == 0`).
  - On non-zero status (`2`, `3`, or `4`): no session is active and the output
    buffer holds canonical `AbiError` JSON.

- **`mw_stream_push(port_ptr, port_len, chunk_ptr, chunk_len) -> u32`**:
  - Requires an active streaming session; otherwise returns `STATUS_CONFIG (3)`
    with canonical `AbiError` JSON.
  - Borrows UTF-8 port name `[port_ptr .. port_ptr + port_len]` and payload
    bytes `[chunk_ptr .. chunk_ptr + chunk_len]` (`chunk_len <= MAX_ALLOC_BYTES
    = 16 MiB`). Pushing a zero-length chunk (`chunk_len == 0`) to the active
    port is permitted and acts as a valid no-op push.
  - Enforces exact declared port order: `port` MUST equal the current expected
    unclosed port from `mw_stream_port_order()`. Unknown, already-ended, or
    out-of-order ports fail closed with `STATUS_CONFIG (3)`.
  - Enforces `StreamMeta::maxInputBytes` (cumulative bytes pushed across all
    ports) and `StreamMeta::maxOutputBytes` (cumulative bytes emitted across
    all `push`/`end_port`/`finish` calls), failing closed with
    `STATUS_LIMIT (4)` if exceeded.
  - On `STATUS_OK (0)`: the output buffer holds any newly emitted output bytes
    produced by this chunk (may be `0` bytes for summary tools or buffered
    partial records). The host MUST consume the output buffer before the next
    `mw_stream_*` call.
  - On any non-zero status (`2`, `3`, or `4`): the session is immediately
    cleared/poisoned and the output buffer holds canonical `AbiError` JSON.

- **`mw_stream_end_port(port_ptr, port_len) -> u32`**:
  - Requires an active streaming session; otherwise returns `STATUS_CONFIG (3)`.
  - Borrows UTF-8 port name `[port_ptr .. port_ptr + port_len]`.
  - Signals EOF on `port`. `port` MUST match the current expected unclosed port
    in `mw_stream_port_order()`; unknown, duplicate/already-ended, or
    out-of-order ports are rejected with `STATUS_CONFIG (3)`.
  - A port may be ended with `0` preceding `mw_stream_push` calls (representing
    a valid 0-byte input on that port).
  - On `STATUS_OK (0)`: advances the active port cursor to the next port in
    `mw_stream_port_order()`, and stores any bytes flushed by ending this port
    in the output buffer (may be `0` bytes).
  - On non-zero status (`2`, `3`, or `4`): clears/poisons the session and
    stores canonical `AbiError` JSON in the output buffer.

- **`mw_stream_finish() -> u32`**:
  - Requires an active streaming session; otherwise returns `STATUS_CONFIG (3)`.
  - Verifies that every port declared in `mw_stream_port_order()` has reached
    EOF via `mw_stream_end_port`. If any port was not ended, clears the session
    and returns `STATUS_CONFIG (3)`.
  - Flushes final output or summary bytes into the module output buffer,
    enforces `maxOutputBytes`, and unconditionally clears the session.
  - Returns `STATUS_OK (0)` on success, or `2`/`3`/`4` with canonical
    `AbiError` JSON on error.

## 3. Execution `meta` JSON (`StreamMeta`)

`meta_ptr .. meta_ptr + meta_len` carries strictly **execution settings**
([Constitution Articles 4 & 5](../../CONSTITUTION.md))—never scientific
configuration.

- An empty byte slice (`meta_len == 0`) or `{}` selects all default limits.
- Otherwise, `meta` MUST be a valid UTF-8 JSON object (`{ ... }`) with no
  trailing non-whitespace bytes.
- Every key MUST be one of the 6 recognized execution keys below, with no
  duplicate keys.
- Every value MUST be a non-negative JSON integer fitting in `u64` (no floats,
  exponents, negative values, strings, booleans, `null`, arrays, objects, or
  RFC 8259 invalid leading zeros).
- Any syntax error, invalid UTF-8, unknown key, duplicate key, or non-integer
  value fails closed with `STATUS_CONFIG (3)` (`kind: "invalid_config"`).

| Key | Rust field (`StreamMeta`) | Type | Default | Semantics |
| --- | --- | --- | --- | --- |
| `maxDecompressedBytes` | `max_decompressed_bytes` | `Option<u64>` | `4_294_967_296` (4 GiB) | Incremental decompression ceiling (guards against gzip/BGZF bombs) |
| `maxInputBytes` | `max_input_bytes` | `Option<u64>` | `None` (`u64::MAX` / unbounded) | Cumulative compressed/raw bytes accepted across all `mw_stream_push` calls |
| `maxOutputBytes` | `max_output_bytes` | `Option<u64>` | `4_294_967_296` (4 GiB) | Cumulative output bytes emitted across `push`, `end_port`, and `finish` |
| `maxLineBytes` | `max_line_bytes` | `Option<u64>` | `1_048_576` (1 MiB) | Maximum single line length for line-oriented formats (BED, VCF, GFF) |
| `maxRecordBytes` | `max_record_bytes` | `Option<u64>` | `1_073_741_824` (1 GiB) | Maximum single record size (e.g. FASTA/FASTQ `ReaderLimits`) |
| `maxRecords` | `max_records` | `Option<u64>` | `50_000_000` | Maximum indexed/buffered records for bounded-state tools |

## 4. Session Lifecycle State Machine

```text
[Idle]
  |-- mw_stream_begin(config, meta) == 0 --> [Active(port_idx = 0)]
  |-- mw_stream_begin(...) != 0          --> [Idle] (error JSON in output)
  |-- mw_stream_push / end_port / finish --> [Idle] (STATUS_CONFIG = 3)

[Active(port_idx = i < N)]
  |-- mw_stream_push(ports[i], chunk) == 0    --> [Active(port_idx = i)]
  |-- mw_stream_end_port(ports[i]) == 0       --> [Active(port_idx = i + 1)]
  |-- wrong port / push or end_port error     --> [Idle] (cleared/poisoned)
  |-- mw_stream_finish()                      --> [Idle] (STATUS_CONFIG = 3)
  |-- mw_stream_begin(...)                    --> resets prior session first

[Active(port_idx = N)] (all declared ports ended)
  |-- mw_stream_finish() == 0                 --> [Idle] (final bytes in output)
  |-- mw_stream_finish() != 0                 --> [Idle] (error JSON in output)
  |-- mw_stream_push / mw_stream_end_port     --> [Idle] (STATUS_CONFIG = 3)
```

Because any error immediately transitions the module back to `[Idle]` (dropping
the `Box<dyn StreamSession>`), a failed run can never leak memory or corrupt a
subsequent `mw_stream_begin` session on the same WASM instance.

## 5. Status Codes

Status codes and canonical error JSON are identical to `moonwater-abi-v1` and
`moonwater-abi-v2`:

| Code | Name | Output buffer contents | Host workbench failure mapping |
| --- | --- | --- | --- |
| `0` | `OK` | Canonical port-order JSON (`mw_stream_port_order`), empty (`mw_stream_begin`), or incremental/final tool output bytes | Success |
| `2` | `INPUT_ERROR` | UTF-8 JSON: `{"kind":"...","message":"..."}` (optional `"line"`, `"record"`) | `input` (scientific/format input rejection) |
| `3` | `CONFIG_ERROR` | UTF-8 JSON: `{"kind":"invalid_config","message":"..."}` | `config` (configuration, `meta`, or streaming protocol error) |
| `4` | `LIMIT_ERROR` | UTF-8 JSON: `{"kind":"...","message":"..."}` (e.g. `limit_exceeded`, `decompressed_too_large`) | `limit` (resource/size limit exceeded) |
| *(trap)* | WASM trap | Unspecified; instance is discarded | `trap` (module abort; not a scientific input error) |

Any status code outside `{0, 2, 3, 4}` is treated by the host as a
`preparation` / protocol error.

## 6. Safety Invariants & Chunk-Invariance Contract

`moonwater-stream-v1` preserves all safety invariants of `moonwater-abi-v1` and
`moonwater-abi-v2` and introduces zero additional `unsafe` blocks:

1. `wasm32-unknown-unknown` is single-threaded (no `atomics` feature), so
   calls into one module instance are strictly sequential.
2. `stream_begin_abi`, `stream_push_abi`, and `stream_end_port_abi` reuse
   `borrow_host_slice`, validating non-null pointers, `checked_add` overflow,
   and `MAX_ALLOC_BYTES` before forming immutable `&[u8]` slices.
3. The active session is stored in a `thread_local!` `RefCell<Option<ActiveStreamSession>>`
   and taken out of the `RefCell` before calling user trait methods, preventing
   re-entrant borrow panics and guaranteeing the session is dropped on error.
4. All scientific microtool crates remain `#![forbid(unsafe_code)]`.
5. **Chunk-invariance invariant (CI-enforced):** For every conforming tool,
   concatenating the output bytes emitted across `push`, `end_port`, and
   `finish` MUST be byte-for-byte identical across single-shot `mw_execute`,
   `13 B` chunked streaming, and `64 KiB` chunked streaming (`single_shot ==
   chunked_13B == chunked_64KiB`), and malformed inputs MUST fail with the same
   status code and error kind independent of chunk boundaries.

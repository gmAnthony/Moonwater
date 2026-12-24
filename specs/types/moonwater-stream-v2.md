# ABI Specification: `moonwater-stream-v2` (Additive Variadic Push-Streaming ABI)

- **ABI ID:** `moonwater-stream-v2`
- **Version:** `2`
- **Status:** Approved (2026-12-23, Anthony Miller; see [ADR-0026](../../docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md))
- **Target:** `wasm32-unknown-unknown` (browser Web Worker & Node/standalone hosts)
- **Imports:** None (empty import object `{}`)

## 1. Design Goals

`moonwater-stream-v2` is a strictly **additive** evolution of [`moonwater-stream-v1`](moonwater-stream-v1.md) that adds bounded-memory streaming over **variadic (`1..N` item) input ports** (such as `moonwater.bam-cat` concatenating hundreds of ONT Dorado batch BAMs in a browser Web Worker):

1. **100% backwards-compatible with `moonwater-stream-v1`:** All existing `moonwater-stream-v1` modules (`mw_stream_abi_version() == 1`) remain untouched and continue to run without change.
2. **Zero external dependencies and zero host imports (`{}`):** Preserves Constitution Articles 3, 4, and 10; the host streams chunks from `File.slice()` or OS file descriptors into linear memory and drains emitted output bytes to disk/OPFS.
3. **Explicit item boundaries on variadic ports:** Introduces `mw_stream_end_item(port_ptr, port_len)` so a single variadic port can ingest arbitrarily many distinct binary items sequentially in $O(1)$ RAM, while `mw_stream_end_port(port_ptr, port_len)` closes the entire port.
4. **Explicit port metadata discovery:** Introduces `mw_stream_port_specs()` so hosts can query which ports are variadic and their required `minItems` without hardcoding tool IDs.
5. **No new `unsafe` invariants:** Reuses `crates/wasm-abi`'s single reviewed `borrow_host_slice` / `OUTPUT` / `RefCell` FFI boundary; all scientific microtool crates remain `#![forbid(unsafe_code)]`.

## 2. Required WASM Exports

Every `moonwater-stream-v2` module exports:

```text
// Base linear-memory surface
memory: WebAssembly.Memory
mw_alloc(len: u32) -> u32
mw_dealloc(ptr: u32, len: u32)
mw_output_ptr() -> u32
mw_output_len() -> u32

// Streaming surface (superset of moonwater-stream-v1)
mw_stream_abi_version() -> u32          // MUST return 2
mw_stream_port_order() -> u32           // Canonical JSON array of port names
mw_stream_port_specs() -> u32           // Canonical JSON array of port descriptors
mw_stream_begin(config_ptr: u32, config_len: u32, meta_ptr: u32, meta_len: u32) -> u32
mw_stream_push(port_ptr: u32, port_len: u32, chunk_ptr: u32, chunk_len: u32) -> u32
mw_stream_end_item(port_ptr: u32, port_len: u32) -> u32
mw_stream_end_port(port_ptr: u32, port_len: u32) -> u32
mw_stream_finish() -> u32
```

*(Tools with only single-item ports may continue exporting `moonwater-abi-v1`/`v2` + `moonwater-stream-v1`. Variadic-port tools export `moonwater-stream-v2` as their primary WASM interface and are not required to export whole-buffer `mw_execute`.)*

## 3. Additive Export Semantics

### `mw_stream_abi_version() -> u32`
- Returns `2` (`STREAM_ABI_VERSION_V2`).
- Hosts check `mw_stream_abi_version()`:
  - `1` → standard `moonwater-stream-v1` host loop.
  - `2` → `moonwater-stream-v2` variadic-capable host loop.

### `mw_stream_port_specs() -> u32`
- Writes a canonical, compact UTF-8 JSON array of port descriptor objects (lexicographically sorted keys) in exact required ingestion order into the output buffer and returns `STATUS_OK (0)`:
  ```json
  [{"minItems":1,"name":"alignments","variadic":true}]
  ```
- Fields per descriptor:
  - `"minItems"`: unsigned integer (`>= 0`; for non-variadic ports, always `1`).
  - `"name"`: non-empty UTF-8 port name matching `mw_stream_port_order()[i]`.
  - `"variadic"`: boolean (`true` if the port accepts `minItems..=maxItems` sequential items separated by `mw_stream_end_item`; `false` if the port is a single-stream `v1`-style port).
- Does not require or disturb an active streaming session.

### `mw_stream_push(port_ptr, port_len, chunk_ptr, chunk_len) -> u32`
- Same rules as `moonwater-stream-v1`, with the following state tracking for a variadic port:
  - If no item is currently open on the active variadic port, the first `mw_stream_push` (even with `chunk_len == 0`) implicitly opens item `completed_items + 1` (enforcing `completed_items + 1 <= StreamMeta::maxItems`, failing closed with `STATUS_LIMIT (4)` if exceeded).
  - Subsequent `mw_stream_push` calls append chunks to the currently open item.
  - Any bytes emitted by processing the chunk are placed in the output buffer; the host MUST drain them before the next `mw_stream_*` call.

### `mw_stream_end_item(port_ptr, port_len) -> u32`
- Requires an active streaming session and `port` matching the current active unclosed port; otherwise poisons the session and returns `STATUS_CONFIG (3)`.
- If the active port has `variadic == false`, poisons the session and returns `STATUS_CONFIG (3)` (`invalid_config`).
- Closes the current item on the active variadic port:
  - Calling `mw_stream_end_item` before any `mw_stream_push` for that item is permitted and represents a valid 0-byte item (incrementing `completed_items` after enforcing `maxItems`; tool-level format validation may reject a 0-byte item with `STATUS_INPUT (2)`).
  - Invokes the tool's `end_item(port, item_index)` hook, flushes any newly emitted output bytes (enforcing `maxOutputBytes`), increments `completed_items`, and marks no item currently open so the next `mw_stream_push` begins item `completed_items + 1`.
- On any non-zero status (`2`, `3`, or `4`), immediately clears/poisons the session and writes canonical `AbiError` JSON to the output buffer.

### `mw_stream_end_port(port_ptr, port_len) -> u32`
- On a non-variadic port: identical to `moonwater-stream-v1`.
- On a variadic port:
  - If an item is currently open (i.e., `mw_stream_push` was called since the last `mw_stream_end_item`), fails closed with `STATUS_CONFIG (3)` (`unterminated_stream_item`) rather than silently guessing item boundaries.
  - Verifies `completed_items >= minItems`; otherwise fails closed with `STATUS_CONFIG (3)` (`too_few_input_items`).
  - Advances the active port cursor to the next declared port and flushes any port-end output bytes.

### `mw_stream_finish() -> u32`
- Identical to `moonwater-stream-v1`: verifies every declared port has been closed via `mw_stream_end_port`, flushes final output bytes (e.g., `BGZF_EOF_BLOCK`), enforces `maxOutputBytes`, and clears the session.

## 4. Additive `StreamMeta` Execution Limit

`StreamMeta` inherits all 6 execution keys from [`moonwater-stream-v1`](moonwater-stream-v1.md) and adds one optional execution guard:

| Key | Rust field (`StreamMeta`) | Type | Default | Semantics |
| --- | --- | --- | --- | --- |
| `maxItems` | `max_items` | `u64` (`>= 1`) | `100_000` | Maximum total items permitted across a variadic port before failing closed with `STATUS_LIMIT (4)` (`too_many_items`). Strictly a defensive execution limit; never alters valid outputs within the limit. |

## 5. Host Streaming Loop (Reference Pseudocode)

```ts
// Browser Web Worker / @moonwater/wasm reference flow for a variadic port:
mw_stream_begin(configBytes, metaBytes);
for (const file of orderedFiles) {
  for (let offset = 0; offset < file.size; offset += chunkBytes) {
    const slice = new Uint8Array(await file.slice(offset, offset + chunkBytes).arrayBuffer());
    const out = mw_stream_push("alignments", slice);
    if (out.length > 0) await diskSink.write(out);
  }
  const itemOut = mw_stream_end_item("alignments");
  if (itemOut.length > 0) await diskSink.write(itemOut);
}
const portOut = mw_stream_end_port("alignments");
if (portOut.length > 0) await diskSink.write(portOut);
const finalOut = mw_stream_finish();
if (finalOut.length > 0) await diskSink.write(finalOut);
await diskSink.close();
```

## 6. Status Codes & Error Contract

Identical to [`moonwater-stream-v1`](moonwater-stream-v1.md):
- `0`: `STATUS_OK`
- `2`: `STATUS_INPUT` (scientific/format rejection, PHI-safe `AbiError` JSON)
- `3`: `STATUS_CONFIG` (config or ABI state-machine violation, `AbiError` JSON)
- `4`: `STATUS_LIMIT` (execution resource ceiling exceeded, `AbiError` JSON)

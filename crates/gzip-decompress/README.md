# `moonwater-gzip-decompress` (`moonwater.gzip-decompress` v0.1.0)

Exact streaming RFC 1952 gzip and BGZF decompression adapter microtool.

- **Contract:** [`specs/tools/gzip-decompress-v1.md`](../../specs/tools/gzip-decompress-v1.md)
- **Dependency decision:** [`docs/decisions/0004-gzip-decompression-adapter-dependency.md`](../../docs/decisions/0004-gzip-decompression-adapter-dependency.md) (`flate2` `rust_backend` optional adapter; zero C dependencies; `#![forbid(unsafe_code)]` in this crate)
- **License:** `MIT OR Apache-2.0`
- **Portability:** native, `wasm32-unknown-unknown` (0 host imports), `wasm32-wasip1`

## Complexity

| Metric | Bound | Variables |
| --- | --- | --- |
| Time | `O(B_in + B_out)` | `B_in` = compressed input bytes, `B_out` = decompressed output bytes |
| Auxiliary space | `O(1)` streaming | Fixed 64 KiB chunk buffer + 32 KiB DEFLATE sliding window (bounded output ceiling `max_output_bytes`) |

## Usage

```bash
# Standalone CLI
cargo run -p moonwater-gzip-decompress -- crates/gzip-decompress/fixtures/sample.fa.gz

# Unified moonwater CLI
cargo run -p moonwater-cli -- run moonwater.gzip-decompress --config '{}' --input crates/gzip-decompress/fixtures/bgzf-multi.bed.gz

# Independent Python reference verification
python3 validation/gzip-decompress/verify_reference.py
```

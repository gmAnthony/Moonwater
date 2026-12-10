# `moonwater-bgzf-compress` (`moonwater.bgzf-compress` v0.1.0)

Deterministic streaming SAMv1 §4.1 BGZF and RFC 1952 gzip compression adapter microtool.

- **Contract:** [`specs/tools/bgzf-compress-v1.md`](../../specs/tools/bgzf-compress-v1.md)
- **Dependency decision:** [`docs/decisions/0012-optional-format-adapters-evaluation.md`](../../docs/decisions/0012-optional-format-adapters-evaluation.md) (Option 1A reusing [ADR-0004](../../docs/decisions/0004-gzip-decompression-adapter-dependency.md) `flate2` `rust_backend`; **0 new external crates**; zero C dependencies; `#![forbid(unsafe_code)]` in this crate)
- **License:** `MIT OR Apache-2.0`
- **Portability:** native, `wasm32-unknown-unknown` (0 host imports), `wasm32-wasip1`

## Complexity

| Metric | Bound | Variables |
| --- | --- | --- |
| Time | `O(B_in)` | `B_in` = uncompressed input bytes |
| Auxiliary space | `O(1)` streaming | Fixed `65,280`-byte input block buffer + bounded `<= 65,536`-byte per-block output scratch + DEFLATE encoder state |

## Usage

```bash
# Standalone CLI (BGZF default, level 6)
cargo run -p moonwater-bgzf-compress -- crates/bgzf-compress/fixtures/sample.fa > sample.fa.bgz

# Standalone CLI (deterministic single-member RFC 1952 gzip, level 9)
cargo run -p moonwater-bgzf-compress -- --format gzip --compression-level 9 crates/bgzf-compress/fixtures/sample.bed > sample.bed.gz

# Unified moonwater CLI
cargo run -p moonwater-cli -- run moonwater.bgzf-compress --config '{"format":"bgzf","compressionLevel":6}' --input crates/bgzf-compress/fixtures/sample.fa > sample.fa.bgz

# Independent Python + live bgzip/gzip/WASM verification
python3 validation/bgzf-compress/verify_reference.py
```

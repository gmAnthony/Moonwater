# `moonwater-bgzf` (`v1.0.0`)

Shared pure-Rust SAMv1 §4.1 BGZF primitive crate for Project Moonwater
([ADR-0031](../../docs/decisions/0031-shared-bgzf-primitive-crate.md),
[ADR-0004](../../docs/decisions/0004-gzip-decompression-adapter-dependency.md)).

- **Safety:** `#![forbid(unsafe_code)]`
- **External dependencies:** `flate2 1.1.11` (`default-features = false, features = ["rust_backend"]` — pure-Rust `miniz_oxide` + `crc32fast`, zero C dependencies)
- **Targets:** native, `wasm32-unknown-unknown`, `wasm32-wasip1`
- **License:** `MIT OR Apache-2.0`

## Capabilities

- SAMv1 §4.1 BGZF constants (`BGZF_EOF_BLOCK`, `BGZF_MAX_ISIZE`, `BGZF_MAX_BLOCK_SIZE`) and §4.1.1 `VirtualOffset` (`coffset << 16 | uoffset`)
- Low-level BGZF block probing, framing validation, single-block inflation (`inflate_bgzf_block`), and deterministic single-chunk/byte-slice compression (`compress_bgzf_chunk_into`, `compress_bgzf_bytes_into`)
- Streaming single-threaded and deterministic multi-threaded BGZF block writer (`BgzfWriter`) with recursive halving under the 65,536-byte compressed ceiling and canonical 28-byte EOF block
- Streaming BGZF/gzip reader (`BgzfStreamDecoder`) with rolling 28-byte EOF detection, deterministic parallel BGZF block inflation on native targets, and automatic fallback to `MultiGzDecoder` for plain gzip or `wasm32`

Used downward as a shared horizontal primitive by `moonwater-bamio`, `moonwater-bcfio`, and `moonwater-bgzf-compress`.

# `moonwater-bamio`

Shared, `#![forbid(unsafe_code)]`, read-only streaming SAMv1 §4.2 binary BAM
reader for Project Moonwater alignment adapters (`moonwater.bam-stats`, and
upcoming Wave 2 alignment tools).

## Dependency & Safety Classification

- **Optional format adapter crate** recorded under Constitution Article 10
  (`ADR-0012` Option 2A reusing `ADR-0004`).
- Reuses only the already-pinned pure-Rust `flate2` `1.1.11`
  (`default-features = false, features = ["rust_backend"]` -> `miniz_oxide` +
  `crc32fast`): **0 new external crates**, **0 C dependencies**, **0 WASM host
  imports**.
- Enforces `#![forbid(unsafe_code)]` across the entire crate and builds
  identically on native targets, `wasm32-unknown-unknown`, and `wasm32-wasip1`.

## Guarantees

- **Strict container & magic validation**: rejects empty inputs, plain-text SAM,
  CRAM, uncompressed BAM, corrupt DEFLATE streams, bad CRC32/ISIZE trailers,
  trailing non-gzip garbage, and decompressed streams not beginning with
  `BAM\x01`.
- **28-byte SAMv1 §4.1.2 BGZF EOF detection**: tracks a fixed 28-byte rolling
  tail window over raw compressed bytes; `BamReader::finish(require_bgzf_eof)`
  reports exact `bgzf_eof_present` and fails closed with
  `BamError::MissingBgzfEof` when required.
- **Reusable zero-per-read-allocation record buffer**: `BamRecordBuf` reuses its
  internal buffers across records, exposing scalar fields, SAMv1 flag helpers,
  validated CIGAR words, transparent SAMv1 §4.2.2 `CG:B,I` long-CIGAR
  resolution (`effective_cigar_ops`), 4-bit IUPAC sequence base decoding
  (`seq_base`), quality scores (`qual_bytes`), and zero-copy typed SAMv1 §4.2.4
  auxiliary tag iteration (`aux_iter`, including `MM:Z:` / `ML:B:C`).
- **Bounded execution**: incrementally enforces `max_decompressed_bytes` (4 GiB
  default native; configurable for 64 MiB browser WASM), `max_references`,
  `max_ref_name_bytes`, and `max_header_text_bytes` with checked arithmetic and
  incremental allocation against malformed lengths.
- **PHI-safe diagnostics**: `BamError` never echoes read names, sequences,
  qualities, header lines, reference names, or auxiliary tag payloads.

## License

Dual-licensed under `MIT OR Apache-2.0`.

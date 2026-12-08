# `moonwater-vcfio`

Zero-dependency, `#![forbid(unsafe_code)]` streaming plain-text VCF 4.x reader
for Project Moonwater microtools.

## Guarantees

- **Plain text only**: detects gzip, bzip2, zstd, and xz container signatures at
  byte offset 0 and rejects them with `ErrorKind::CompressedInput`.
- **Strict VCF 4.x header validation**: rejects 0-byte input with
  `ErrorKind::EmptyInput`, requires the first non-empty line to declare
  `##fileformat=VCFv...` (`ErrorKind::MissingFileFormat`), accepts `##...`
  meta-information lines, and requires the `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO`
  column header (optionally followed by `\tFORMAT` and sample names;
  `ErrorKind::MissingHeader` / `ErrorKind::InvalidHeader`).
- **Strict data record validation**: parses tab-separated records in `O(L_max)`
  memory using a single reused `VcfRecord`, verifies column count matches the
  header, rejects blank lines inside the body (`ErrorKind::EmptyLine`), and
  validates `CHROM`, 1-based positive `POS` (`>= 1`), `REF`, `ALT`, and `FILTER`.
- **Bounded execution**: enforces explicit `max_line_bytes` (default 1 MiB) and
  `max_records` (default 50,000,000) without silently truncating input.
- **Portable**: builds identically on native targets, `wasm32-unknown-unknown`,
  and `wasm32-wasip1`, with zero external dependencies and no `unsafe` code.

## License

Dual-licensed under `MIT OR Apache-2.0`.

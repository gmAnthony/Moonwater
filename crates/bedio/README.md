# `moonwater-bedio`

Zero-dependency, `#![forbid(unsafe_code)]` streaming plain-text BED3+ reader and
canonical BED3 writer for Project Moonwater microtools.

## Guarantees

- **Plain text only**: detects gzip, bzip2, zstd, and xz container signatures at
  byte offset 0 and rejects them with `ErrorKind::CompressedInput`.
- **Explicit header/blank-line handling**: skips empty lines (`\n` / `\r\n`) and
  comment or UCSC BED header lines starting with `#`, `track ` / `track\t`, or
  `browser ` / `browser\t` deterministically.
- **Strict BED3+ validation**: requires tab-separated (`\t`) interval lines with
  at least 3 fields (`chrom`, `start`, `end`), non-empty printable non-whitespace
  ASCII `chrom` (`0x21..=0x7E`), unsigned ASCII decimal `u64` coordinates, and
  strict 0-based half-open intervals (`start < end`). Additional BED4+ columns
  are permitted.
- **Bounded execution**: enforces explicit `max_line_bytes` (default 1 MiB) and
  `max_records` (default 50,000,000) without silently truncating input.
- **Portable**: builds identically on native targets, `wasm32-unknown-unknown`,
  and `wasm32-wasip1`, with zero external dependencies and no `unsafe` code.

## License

Dual-licensed under `MIT OR Apache-2.0`.

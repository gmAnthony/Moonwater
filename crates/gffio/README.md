# `moonwater-gffio`

Zero-dependency, `#![forbid(unsafe_code)]` streaming plain-text GFF3 and GTF
reader for Project Moonwater microtools.

## Guarantees

- **Explicit format**: callers choose `Format::Gff3` or `Format::Gtf`
  explicitly; there is no silent format auto-detection.
- **Plain text only**: detects gzip, bzip2, zstd, and xz container signatures
  at byte offset 0 and rejects them with `ErrorKind::CompressedInput`.
- **GFF3 `##FASTA` directive**: when `Format::Gff3` encounters a line equal to
  `##FASTA` (after stripping `\r\n`), feature parsing stops cleanly (`EOF`) per
  the Sequence Ontology GFF3 specification.
- **Strict 9-column grammar**: accepts LF or CRLF line endings, skips blank
  lines and `#` comment/directive lines, requires exact 9 tab-separated columns
  (`seqid`, `source`, `feature_type`, `start`, `end`, `score`, `strand`,
  `phase`, `attributes`), enforces 1-based closed intervals (`1 <= start <= end`),
  strict finite decimal/scientific `score` or `.`, `strand` in `{+, -, ., ?}`,
  and `phase` in `{0, 1, 2, .}`.
- **Deterministic attribute lookup**: `GffRecord::attribute(key)` parses GFF3
  `;`-separated `key=value` pairs with RFC 3986 `%XX` percent-decoding, or GTF
  `;`-separated `key "value"` / `key value` pairs stripping enclosing quotes.
- **Bounded execution**: enforces explicit `max_line_bytes` (default 1 MiB) and
  `max_records` (default 50,000,000) without silently truncating input.
- **Portable**: builds identically on native targets, `wasm32-unknown-unknown`,
  and `wasm32-wasip1`, with zero external dependencies and no `unsafe` code.

## License

Dual-licensed under `MIT OR Apache-2.0`.

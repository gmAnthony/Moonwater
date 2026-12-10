# Tool Contract: `moonwater.gff-to-bed` v0.1.0

- **Tool ID:** `moonwater.gff-to-bed`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-10)
- **Kind:** `transform`
- **Domain:** `annotations`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-gffio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/gff-to-bed`)

## 1. Purpose

Stream-project plain-text GFF3 or GTF gene annotations into exact 0-based
half-open BED3 or BED6 intervals (`[start - 1, end)`), optionally filtered by
exact column-3 `featureType` and populated with a deterministic BED6 column-4
`name` extracted from GFF3/GTF column-9 attributes.

### When to use
- Converting GFF3 or GTF features (all features or a specific `featureType`
  such as `"exon"`, `"CDS"`, or `"gene"`) into canonical BED3 or BED6 streams
  for immediate composition with `moonwater.bed-merge`, `moonwater.bed-stats`,
  `moonwater.bed-intersect`, `moonwater.bed-complement`, `moonwater.bed-slop`,
  and `moonwater.vcf-bed-intersect`.
- Inspecting or copying a zero-dependency Rust GFF3/GTF-to-BED converter.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-gffio` rejects compressed inputs
  with `CompressedInput`.
- Multi-exon transcript BED12 block assembly: `gff-to-bed` emits one BED3 or
  BED6 record per retained input feature in exact streaming input order.
- Sorting or merging intervals: pipe output into `moonwater.bed-merge` when
  sorted or merged intervals are needed.

## 2. Inputs and Outputs

### Input port
- **`annotations`**: `bytes` v1
  - Semantic contract: `semantic.annotations.gff3-or-gtf` — plain-text 9-column
    tab-separated GFF3 or GTF bytes conforming to `moonwater-gffio` (including
    `##FASTA` termination in `gff3` mode, LF/CRLF normalization, `#` comments
    and blank lines skipped, strict `1 <= start <= end`, and compressed input
    rejection).

### Output port
- **`intervals`**: `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — canonical LF-terminated
    plain-text BED3 or BED6 bytes directly compatible with `moonwater-bedio`
    and all Moonwater interval/variant-interval microtools:
    - `bedColumns == 3`: `<seqid>\t<start - 1>\t<end>\n`
    - `bedColumns == 6`: `<seqid>\t<start - 1>\t<end>\t<name>\t<score>\t<bed_strand>\n`

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
JSON object with:
- `format`: `"gff3" | "gtf"` (**required**). Explicit input grammar; no silent
  auto-detection.
- `featureType`: `string` (optional, default `""`, max length 256 in catalog
  schema). Empty string `""` retains all feature types; any non-empty string
  retains only records whose column-3 `feature_type` equals `featureType`
  byte-for-byte.
- `bedColumns`: `3 | 6` (optional, default `6`). Strict integer `3` or `6`; any
  other integer (such as `4`, `5`, or `12`) or non-integer value is rejected as
  `InvalidConfig`.
- `nameAttribute`: `string` (optional, default `"ID"`, max length 256 in
  catalog schema). Attribute key looked up in column 9 when `bedColumns == 6`
  (ignored when `bedColumns == 3`).

Missing `format`, unknown keys, duplicate keys, wrong types, unsupported
`bedColumns`, non-object JSON, invalid UTF-8, or trailing bytes are rejected as
`InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-gffio::Limits` (default `1 MiB`).
- `max_records: usize` — maximum feature records read from input (default
  `50_000_000` native; `500_000` in browser WASM). Exceeding either limit
  returns a structured limit error (exit code `4`, WASM `STATUS_LIMIT = 4`).

## 4. Exact Projection Rules and Edge Cases

1. **Coordinate conversion:** 1-based closed GFF/GTF `[start, end]` with
   `1 <= start <= end` maps to exact 0-based half-open BED `[start - 1, end)`.
   Because `start >= 1` and `start <= end`, `start - 1 < end` always holds, so
   every emitted line is strictly valid `moonwater-bedio` BED3+.
2. **Feature-type filter:** When `featureType` is non-empty, records whose
   `feature_type != featureType` are skipped without emitting output; all input
   records (including filtered-out ones) are still strictly validated by
   `moonwater-gffio`.
3. **BED6 column 4 (`name`):**
   - Look up `nameAttribute` in column 9 using `GffRecord::attribute`:
     - **`gff3`:** `;`-separated `key=value` pairs (ignoring empty trailing `;`),
       first exact match on `key`, with RFC 3986 `%XX` percent-decoding (invalid
       hex escapes preserved verbatim; non-UTF-8 decoded bytes replaced with
       `U+FFFD`).
     - **`gtf`:** `;`-separated `key "value"` or unquoted `key value` pairs
       (respecting semicolons inside enclosing double quotes, trimming spaces
       and trailing `;`), first exact match on `key`, stripping one enclosing
       pair of double quotes `"` verbatim.
   - If `nameAttribute` is `""`, the attribute is absent, the decoded value is
     empty (`""`), or the decoded value contains any ASCII whitespace
     (`' '`, `'\t'`, `'\r'`, `'\n'`, `'\x0c'`) or ASCII control byte
     (`< 0x20` or `0x7F`), emit `"."` so BED6 tab/whitespace column integrity
     is never corrupted. Otherwise emit the decoded value verbatim.
4. **BED6 column 5 (`score`):**
   - When GFF/GTF column 6 is `"."`, emit `"0"` (standard BED6 missing-score
     convention).
   - Otherwise emit the validated raw GFF/GTF score token verbatim.
5. **BED6 column 6 (`bed_strand`):**
   - `+` -> `+`
   - `-` -> `-`
   - `.` -> `.`
   - `?` -> `.` (strict BED6 strand domain `{+, -, .}`)
6. **Ordering and line endings:** Preserves exact input feature order and emits
   canonical LF (`\n`) line endings.

### Complexity and invariance
- **Time complexity:** `O(B)` where `B` = total input bytes (single streaming pass).
- **Space (RAM) complexity:** `O(L_max)` where `L_max` = largest single input
  line in bytes (one reused `GffRecord` buffer; bounded by `max_line_bytes`).
  Analytical scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical BED output across arbitrary
  read buffer chunk sizes (including 1-byte `BufReader`), native targets,
  `wasm32-wasip1`, and browser WASM.
- **Comparison policy:** `policy.exact.raw-bytes`.

## 5. Error Contract

- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`): `GffIo` parse errors
  with 1-based `line` and 0-based `record` indices.
- **Config errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures covering GFF3 BED6 projection (including
   `##FASTA` termination, `%XX` percent-decoded attributes, whitespace-containing
   attribute fallback to `.`, `?` strand -> `.`, `.` score -> `0`), GTF BED6
   projection with `featureType="exon"` and `nameAttribute="transcript_id"`,
   BED3 projection (`bedColumns=3`), empty/no-match output, and malformed
   coordinate rejection (`start > end`).
2. Compositional verification confirming `gff-to-bed` output pipes directly
   into `moonwater.bed-merge` and `moonwater.bed-stats` with zero parse errors
   and exact coordinate conservation (`end - (start - 1) == end - start + 1`).
3. Independent Python reference verifier (`validation/gff-to-bed/verify_reference.py`)
   cross-checking all fixtures, edge cases, and BED pipeline compositions
   byte-for-byte against `moonwater-gff-to-bed` and `moonwater run`.

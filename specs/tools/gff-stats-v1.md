# Tool Contract: `moonwater.gff-stats` v0.1.0

- **Tool ID:** `moonwater.gff-stats`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-10)
- **Kind:** `reducer`
- **Domain:** `annotations`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-gffio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/gff-stats`)

## 1. Purpose

Compute exact integer summary statistics over plain-text GFF3 or GTF gene
annotation streams, including record counts, distinct `seqid` breakdowns,
per-`featureType` counts, strand distribution (`+`, `-`, `?`, `.`), cumulative
`totalSpanBases`, and exact `minLength`, `medianLength` (discrete lower median),
and `maxLength`—emitted as canonical UTF-8 JSON with zero floating-point drift.

### When to use
- Auditing GFF3 or GTF annotation files for feature-type inventory (`gene`,
  `mRNA`, `exon`, `CDS`, etc.), strand balance, sequence-region spans, and
  feature length distribution (`minLength`, exact discrete lower `medianLength`,
  `maxLength`).
- Inspecting annotation structure before projecting selected feature types into
  BED intervals via `moonwater.gff-to-bed`.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first (for example via `moonwater.gzip-decompress`);
  `moonwater-gffio` rejects compressed signatures with `CompressedInput`.
- Automatic GFF3 vs. GTF format guessing: `format` (`"gff3"` or `"gtf"`) is
  always explicit scientific configuration.
- Union/non-overlapping base coverage: `totalSpanBases` sums raw inclusive
  feature lengths (`end - start + 1`); for union coverage, project with
  `moonwater.gff-to-bed` into `moonwater.bed-stats` or `moonwater.bed-merge`.

## 2. Inputs and Outputs

### Input port
- **`annotations`**: `bytes` v1
  - Semantic contract: `semantic.annotations.gff3-or-gtf` — plain-text 9-column
    tab-separated GFF3 or GTF bytes conforming to `moonwater-gffio`:
    - LF or CRLF line endings; blank lines and `#` comment/directive lines are
      skipped deterministically.
    - When `format == "gff3"`, a line equal to `##FASTA` (after stripping
      `\r\n`) cleanly terminates feature parsing (`EOF`) per the Sequence
      Ontology GFF3 specification.
    - Strict 9 tab-separated columns (`seqid`, `source`, `feature_type`,
      `start`, `end`, `score`, `strand`, `phase`, `attributes`).
    - Strict 1-based closed coordinates `1 <= start <= end` (length
      `end - start + 1`).
    - Strict `score` (`.` or finite ASCII decimal/scientific float), `strand`
      in `{+, -, ., ?}`, `phase` in `{0, 1, 2, .}`, and valid UTF-8 attributes
      without control characters.
    - Compressed container signatures at byte offset 0 are rejected with
      `CompressedInput`.

### Output port
- **`stats`**: `moonwater.gff-stats.summary` v1
  - Semantic contract: `semantic.annotations.exact-summary-v1` — canonical JSON
    object (UTF-8, lexicographically sorted keys, no insignificant whitespace,
    exact integers only, explicit `null` for undefined length summaries on
    empty input):

```json
{"featureTypeCounts":[{"count":1,"featureType":"CDS"},{"count":2,"featureType":"exon"},{"count":1,"featureType":"gene"}],"maxLength":500,"medianLength":100,"minLength":60,"recordCount":4,"seqidCount":2,"seqids":[{"recordCount":3,"seqid":"chr1","totalSpanBases":700},{"recordCount":1,"seqid":"chr2","totalSpanBases":60}],"strandCounts":{"minus":1,"plus":2,"unknown":1,"unstranded":0},"totalSpanBases":760}
```

#### Output fields
| Field | Type | Domain | Meaning |
| --- | --- | --- | --- |
| `featureTypeCounts` | `array<object>` | sorted asc by ASCII/UTF-8 `featureType` | Array of `{"count": u64, "featureType": string}`. |
| `maxLength` | `integer \| null` | `>= 1` or `null` | Maximum inclusive feature length `end - start + 1`; `null` iff `recordCount == 0`. |
| `medianLength` | `integer \| null` | `>= 1` or `null` | Exact discrete lower median over feature lengths: element at 0-based index `(n - 1) / 2` in ascending sorted order of all `n` feature lengths (matching `moonwater.bed-stats`); `null` iff `recordCount == 0`. |
| `minLength` | `integer \| null` | `>= 1` or `null` | Minimum inclusive feature length `end - start + 1`; `null` iff `recordCount == 0`. |
| `recordCount` | `integer` (`u64`) | `>= 0` | Total number of valid 9-column feature records parsed. |
| `seqidCount` | `integer` (`u64`) | `>= 0` | Number of distinct `seqid` values observed. |
| `seqids` | `array<object>` | sorted asc by ASCII `seqid` | Array of `{"recordCount": u64, "seqid": string, "totalSpanBases": u64}`. |
| `strandCounts` | `object` | exact `u64` counts | `{"minus": u64, "plus": u64, "unknown": u64, "unstranded": u64}` corresponding to `-`, `+`, `?`, `.`. |
| `totalSpanBases` | `integer` (`u64`) | `>= 0` | Exact sum of `end - start + 1` over all feature records (checked `u64` arithmetic). |

### Derived mean (outside the exact canonical JSON)
To keep canonical JSON 100% **Exact**, floating-point means are omitted from
JSON and provided via `GffStats::mean_length(&self) -> Option<f64>` and in
standalone `--human` CLI output.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
JSON object with:
- `format`: `"gff3" | "gtf"` (**required**). Missing `format`, unsupported
  values, duplicate keys, unknown keys, non-object JSON, invalid UTF-8, or
  trailing bytes are rejected as `InvalidConfig` (exit code `3`, WASM
  `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-gffio::Limits` (default `1 MiB`).
- `max_records: usize` — maximum feature records processed (default `50_000_000`
  native; `500_000` in browser WASM). Exceeding either limit or overflowing
  `u64` cumulative span returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`).

## 4. Exact Algorithm and Edge Cases

1. **Streaming validation & aggregation:** Read every feature record via
   `moonwater_gffio::GffReader::with_limits`, compute exact length
   `len = (end - start) + 1`, update `totalSpanBases` and per-`seqid`
   `totalSpanBases` with `checked_add` (`Error::Overflow` on `u64` overflow),
   increment `featureTypeCounts`, `seqids`, and `strandCounts`, update
   `minLength`/`maxLength`, and append `len` to `lengths: Vec<u64>`.
2. **Empty / directive-only input (`recordCount == 0`):** Return zero counts,
   empty `featureTypeCounts`/`seqids`, zeroed `strandCounts`, and explicit
   `null` for `minLength`, `medianLength`, and `maxLength`.
3. **Exact lower median:** Select index `(n - 1) / 2` in ascending sorted order
   of `lengths` via `select_nth_unstable` (exact discrete lower median,
   matching `moonwater.bed-stats` and `policy.exact.canonical-json`).
4. **Canonical ordering:** Sort `featureTypeCounts` by exact byte order of
   `featureType` and `seqids` by exact byte order of `seqid`.

### Complexity and invariance
- **Time complexity:** `O(B + N + K log K + S log S)` expected (`O(B + N log N)`
  worst-case selection), where `B` = input bytes, `N` = feature record count,
  `K` = distinct feature types, and `S` = distinct `seqid` values.
- **Space (RAM) complexity:** `O(N + K + S)` (one `u64` per feature length plus
  distinct `featureType` and `seqid` tables, bounded by `max_records` and
  `max_line_bytes`). Analytical scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical canonical JSON across arbitrary
  input row permutations, read buffer chunk sizes (including 1-byte
  `BufReader`), native targets, `wasm32-wasip1`, and browser WASM.
- **Comparison policy:** `policy.exact.canonical-json`.

## 5. Error Contract

- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`): `GffIo` parse errors
  with 1-based `line` and 0-based `record` indices.
- **Config errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`, `overflow`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures covering GFF3 with `##FASTA` termination and
   percent-encoded attributes, GTF with quoted/unquoted attributes, empty/header-only
   input (`null` length fields), even-count lower-median boundary, and malformed
   coordinate rejection (`start == 0`).
2. Property and chunk-invariance tests: `sum(featureTypeCounts.count) == recordCount`,
   `sum(seqids.recordCount) == recordCount`, `sum(seqids.totalSpanBases) == totalSpanBases`,
   `sum(strandCounts.*) == recordCount`, `minLength <= medianLength <= maxLength`,
   row-permutation invariance, and 1-byte `BufReader` chunk invariance.
3. Independent Python reference verifier (`validation/gff-stats/verify_reference.py`)
   cross-checking all fixtures and edge cases byte-for-byte against
   `moonwater-gff-stats` and `moonwater run`.

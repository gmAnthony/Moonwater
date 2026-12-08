# Tool Contract: `moonwater.bed-merge` v0.1.0

- **Tool ID:** `moonwater.bed-merge`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08)
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/bed-merge`)

## 1. Purpose

Deterministically sort plain-text BED3+ genomic intervals by `(chrom ASCII
lexicographical, start ascending, end ascending)` and merge intervals on the
same chromosome whenever they overlap, touch (book-ended), or lie within a
configured integer `distance` (`next.start <= current.end + distance`),
emitting canonical sorted plain-text BED3 (`chrom\tstart\tend\n`).

### When to use
- Collapsing redundant, overlapping, or nearby 0-based half-open `[start, end)`
  genomic intervals from unsorted BED3+ inputs into a canonical disjoint BED3
  stream.
- Normalizing BED3+ inputs (stripping blank lines, comments, UCSC `track`/`browser`
  headers, and BED4+ annotation columns) before downstream reducers such as
  `moonwater.bed-stats`.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-bedio` rejects compressed input
  with `CompressedInput`.
- Strand-specific merging or aggregating BED4+ name/score columns: `bed-merge`
  operates strictly on BED3 coordinates (`chrom`, `start`, `end`) without
  strand-partitioned or annotation-summarizing heuristics.
- Merging with negative `distance` (minimum-overlap requirement): `distance` is
  restricted to non-negative integers `0..=1_000_000_000`.

## 2. Inputs and Outputs

### Input port
- **`intervals`**: `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    bytes conforming to `moonwater-bedio`:
    - Compressed magic bytes (`gzip`, `bzip2`, `zstd`, `xz`) at byte 0 rejected.
    - Blank lines (`\n` / `\r\n`) and comment/UCSC header lines starting with
      `#`, `track ` / `track\t`, or `browser ` / `browser\t` skipped
      deterministically.
    - Tab-separated (`\t`) interval lines with at least 3 fields: non-empty
      printable non-whitespace ASCII `chrom` (`0x21..=0x7E`), unsigned ASCII
      decimal `u64` `start` and `end`, and strict 0-based half-open `start < end`.

### Output port
- **`merged`**: `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — canonical
    plain-text BED3 (`chrom\tstart\tend\n`, LF line endings), sorted strictly
    by `(chrom ASCII lexicographical, start asc, end asc)` with pairwise gaps
    `> distance` on each chromosome. Empty input (or header/blank-only input)
    emits 0 bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `distance` | `integer` (`u64`) | `0..=1_000_000_000` | `0` | Maximum base-pair gap between consecutive intervals on the same chromosome to merge (`next.start <= current.end + distance`). `0` merges overlapping and book-ended (`next.start == current.end`) intervals. |

Validation rules:
- Missing `distance`, out-of-range values (`> 1_000_000_000` or negative),
  non-integer values, unknown keys, duplicate keys, non-object JSON, invalid
  UTF-8, or trailing bytes are rejected as `InvalidConfig` (exit code `3`,
  WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-bedio::Limits` (default
  `1 MiB` native and browser WASM).
- `max_records: usize` — maximum number of input intervals materialized for
  sorting/merging (default `50_000_000` native; `500_000` in browser WASM).
  Exceeding either limit returns a structured limit error (exit code `4`,
  WASM `STATUS_LIMIT = 4`) rather than silently truncating or OOMing.

## 4. Exact Algorithm and Edge Cases

1. **Streaming validation & chromosome interning:** Read every interval with
   `moonwater_bedio::BedReader::with_limits`, interning distinct chromosome
   names and storing `(start, end)` pairs per chromosome.
2. **Deterministic sort:** Sort distinct chromosome names by exact ASCII
   lexicographical order (`Ord` on UTF-8/ASCII `str`, e.g. `"chr1" < "chr10" < "chr2"`).
   For each chromosome in sorted order, sort its `(start, end)` intervals in
   ascending `(start, end)` order.
3. **Linear merge sweep:** For each chromosome's sorted intervals:
   - Initialize `(cur_start, cur_end)` from the first interval.
   - For each subsequent `(start, end)`:
     - If `start <= cur_end.saturating_add(config.distance)`, set
       `cur_end = cur_end.max(end)`.
     - Otherwise emit `chrom\tcur_start\tcur_end\n` via `write_bed3` and start
       a new active interval `(start, end)`.
   - Emit the final active interval for that chromosome.
4. **Empty input:** Emits 0 bytes.
5. **Overflow safety:** Accumulated `merged_bases` in `MergeReport` uses
   checked `u64` addition (`Error::Overflow` on `u64` overflow). Interval
   extension uses `cur_end.saturating_add(config.distance)` so near-`u64::MAX`
   coordinates never wrap.

### Complexity and invariance
- **Time complexity:** `O(B + N log N)` where `B` = total input bytes and `N` =
  number of BED intervals (linear parse + per-chromosome sort + linear merge).
- **Space (RAM) complexity:** `O(N)` (stores `(start, end)` pairs per interned
  chromosome; bounded by `max_records` and `max_line_bytes`). Analytical
  scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical BED3 output across arbitrary
  input row permutations, read buffer chunk sizes (including 1-byte `BufReader`),
  native targets, `wasm32-wasip1`, and browser WASM.
- **Idempotence:** `bed_merge(bed_merge(X, d), d) == bed_merge(X, d)` for every
  valid input `X` and `d`.
- **Comparison policy:** `policy.exact.raw-bytes`.

## 5. Error Contract

- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`): `BedIo` parse errors
  (`compressed_input`, `too_few_fields`, `invalid_chrom`, `invalid_start`,
  `invalid_end`, `empty_or_inverted_interval`), carrying 1-based `line` and
  0-based `record` indices.
- **Config errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`, `overflow`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures covering unsorted multi-chromosome BED3+, ASCII
   chromosome order (`chr1` < `chr10` < `chr2`), nested overlaps, book-ended
   intervals, gap boundary `distance = 0` vs `distance = 5`, UCSC `track`/`browser`
   and `#` headers, CRLF, empty/header-only input, and rejection of inverted
   (`start >= end`) intervals.
2. Randomized property/invariant tests: exact agreement against an independent
   quadratic fixed-point merge oracle, row-permutation invariance, idempotence,
   1-byte `BufReader` chunk invariance, and `u64::MAX` saturating-distance edge case.
3. Independent Python reference verifier (`validation/bed-merge/verify_reference.py`)
   cross-checking all fixtures and composed `bed-merge-and-stats` behavior
   byte-for-byte against `moonwater-bed-merge` and `moonwater run`.

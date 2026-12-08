# Tool Contract: `moonwater.bed-stats` v0.1.0

- **Tool ID:** `moonwater.bed-stats`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08)
- **Kind:** `reducer`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/bed-stats`)

## 1. Purpose

Compute exact integer summary statistics over unsorted plain-text BED3+
genomic intervals, including genome-wide and per-chromosome interval counts,
raw `totalBases`, union `mergedBases` and `mergedIntervalCount` (under
`distance = 0`), and exact `minLength`, `medianLength` (discrete lower median),
and `maxLength`—emitted as canonical UTF-8 JSON with zero floating-point drift.

### When to use
- Auditing genomic coverage (`mergedBases` vs raw `totalBases`), redundancy,
  interval length distributions (`minLength`, exact discrete lower
  `medianLength`, `maxLength`), and per-chromosome summaries from unsorted
  plain-text BED3+ streams.
- Summarizing the output of `moonwater.bed-merge` in the curated
  `moonwater.bed-merge-and-stats` recipe.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-bedio` rejects compressed input
  with `CompressedInput`.
- Strand-specific coverage or BED4+ score statistics: `bed-stats` summarizes
  BED3 coordinates (`chrom`, `start`, `end`) only.
- Computing genome-fraction coverage (`mergedBases / genomeSize`): `bed-stats`
  does not assume a reference assembly size; compute ratios downstream from
  exact `mergedBases` and an explicit chromosome-sizes asset.

## 2. Inputs and Outputs

### Input port
- **`intervals`**: `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    bytes conforming to `moonwater-bedio` (tab-separated with `>= 3` fields,
    strict 0-based half-open `start < end`, printable ASCII `chrom`, blank lines
    and `#`/`track`/`browser` headers skipped, compressed signatures rejected).

### Output port
- **`stats`**: `moonwater.bed-stats.summary` v1
  - Semantic contract: `semantic.intervals.exact-summary-v1` — canonical JSON
    object (UTF-8, lexicographically sorted keys, no insignificant whitespace,
    no floating-point numbers, explicit `null` on empty input):

```json
{"chromCount":3,"chromosomes":[{"chrom":"chr1","intervalCount":4,"mergedBases":25,"mergedIntervalCount":2,"totalBases":28},{"chrom":"chr10","intervalCount":1,"mergedBases":10,"mergedIntervalCount":1,"totalBases":10},{"chrom":"chr2","intervalCount":2,"mergedBases":45,"mergedIntervalCount":2,"totalBases":45}],"intervalCount":7,"maxLength":30,"medianLength":10,"mergedBases":80,"mergedIntervalCount":5,"minLength":3,"totalBases":83}
```

#### Output fields
| Field | Type | Domain | Meaning |
| --- | --- | --- | --- |
| `chromCount` | `integer` (`u64`) | `>= 0` | Number of distinct chromosomes observed. |
| `chromosomes` | `array<object>` | sorted asc by ASCII `chrom` | Per-chromosome exact statistics (`chrom`, `intervalCount`, `mergedBases`, `mergedIntervalCount`, `totalBases`). |
| `intervalCount` | `integer` (`u64`) | `>= 0` | Total number of input BED intervals parsed. |
| `maxLength` | `integer \| null` | `>= 1` or `null` | Maximum input interval length `end - start`; `null` iff `intervalCount == 0`. |
| `medianLength` | `integer \| null` | `>= 1` or `null` | Exact discrete lower median over input interval lengths: element at 0-based index `(n - 1) / 2` in ascending sorted order of all `n` input lengths; `null` iff `intervalCount == 0`. |
| `mergedBases` | `integer` (`u64`) | `>= 0` | Exact union/covered bases across all chromosomes after merging overlapping and book-ended intervals (`distance = 0`). |
| `mergedIntervalCount` | `integer` (`u64`) | `>= 0` | Exact count of disjoint merged intervals across all chromosomes (`distance = 0`). |
| `minLength` | `integer \| null` | `>= 1` or `null` | Minimum input interval length `end - start`; `null` iff `intervalCount == 0`. |
| `totalBases` | `integer` (`u64`) | `>= 0` | Exact sum of `end - start` over all input intervals (checked `u64` arithmetic). |

Each object in `chromosomes` contains exact fields in canonical key order:
- `chrom` (`string`): chromosome name (JSON-escaped UTF-8/ASCII)
- `intervalCount` (`u64`): input intervals on this chromosome
- `mergedBases` (`u64`): exact union bases on this chromosome (`distance = 0`)
- `mergedIntervalCount` (`u64`): count of merged intervals on this chromosome (`distance = 0`)
- `totalBases` (`u64`): exact sum of `end - start` across input intervals on this chromosome

### Derived ratios (outside the exact canonical JSON)
To keep canonical JSON 100% **Exact**, floating ratios are omitted from JSON
and provided as convenience methods on `BedStats` and in `--human` CLI output:
- `mean_length(&self) -> Option<f64>` (`total_bases / interval_count`)
- `mean_merged_length(&self) -> Option<f64>` (`merged_bases / merged_interval_count`)
- `redundancy_ratio(&self) -> Option<f64>` (`total_bases / merged_bases`)

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
Accepts strictly the empty JSON object `{}` (no scientific knobs). Any unknown
key, non-object JSON, invalid UTF-8, or trailing bytes are rejected as
`InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-bedio::Limits` (default `1 MiB`).
- `max_records: usize` — maximum number of input intervals retained in memory
  (default `50_000_000` native; `500_000` in browser WASM). Exceeding either
  limit returns a structured limit error (exit code `4`, WASM `STATUS_LIMIT = 4`).

## 4. Exact Algorithm and Edge Cases

1. **Streaming validation & collection:** Read every interval with
   `moonwater_bedio::BedReader::with_limits`, interning distinct chromosome
   names, appending `(start, end)` per chromosome, recording `len = end - start`
   in `lengths: Vec<u64>`, updating `minLength`/`maxLength`, and accumulating
   `totalBases` with `checked_add` (`Error::Overflow` on `u64` overflow).
2. **Empty input (`intervalCount == 0`):** Return `chromCount = 0`,
   `chromosomes = []`, `intervalCount = 0`, `totalBases = 0`,
   `mergedBases = 0`, `mergedIntervalCount = 0`, `minLength = null`,
   `medianLength = null`, `maxLength = null`.
3. **Exact lower median:** Select index `(n - 1) / 2` in ascending order of
   `lengths` (via `select_nth_unstable`), giving the exact discrete lower median.
4. **Per-chromosome union coverage:** Sort distinct chromosome names by exact
   ASCII lexicographical order. For each chromosome, sort its `(start, end)`
   intervals ascending and sweep linearly with `distance = 0` (`start <= cur_end`),
   tallying exact `mergedIntervalCount` and `mergedBases` (checked `u64`).

### Complexity and invariance
- **Time complexity:** `O(B + N log N)` where `B` = total input bytes and `N` =
  number of BED intervals (linear parse, `O(N)` selection for median, and
  `O(N log N)` per-chromosome interval sorting).
- **Space (RAM) complexity:** `O(N)` (per-chromosome `(start, end)` pairs and
  input lengths; bounded by `max_records` and `max_line_bytes`). Analytical
  scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical canonical JSON across arbitrary
  input row permutations, read buffer chunk sizes (including 1-byte `BufReader`),
  native targets, `wasm32-wasip1`, and browser WASM.
- **Comparison policy:** `policy.exact.canonical-json`.

## 5. Error Contract

- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`): `BedIo` parse errors
  with 1-based `line` and 0-based `record` indices.
- **Config errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`, `overflow`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures covering unsorted multi-chromosome BED3+, ASCII
   chromosome order (`chr1` < `chr10` < `chr2`), even and odd lower-median
   boundaries, nested/book-ended merges, JSON-special characters in `chrom`
   (`"` and `\`), empty/header-only input (`null` fields), and rejection of
   empty `[10, 10)` intervals.
2. Randomized property/invariant tests: `mergedBases <= totalBases`,
   `mergedIntervalCount <= intervalCount`, `sum(chrom.totalBases) == totalBases`,
   `sum(chrom.mergedBases) == mergedBases`, `minLength <= medianLength <= maxLength`,
   row-permutation invariance, `bed-merge(distance=0)` union invariance, and
   1-byte `BufReader` chunk invariance.
3. Independent Python reference verifier (`validation/bed-stats/verify_reference.py`)
   cross-checking all fixtures and edge cases byte-for-byte against
   `moonwater-bed-stats` and `moonwater run`.

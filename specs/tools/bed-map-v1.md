# Tool Contract: `moonwater.bed-map` v0.1.0

- **Tool ID:** `moonwater.bed-map`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-10)
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/bed-map`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Deterministically map and aggregate numeric column values from a plain-text
BED3+/BED4+ interval stream (`values`) onto every target interval of a second
plain-text BED3+ stream (`targets`) using exact half-open interval overlap and
exact base-10 decimal arithmetic (zero IEEE 754 floating-point rounding drift),
preserving `targets` row order and all verbatim BED3+ target columns.

### When to use
- Aggregating per-site genomic signals (such as CpG methylation fractions, read
  depths, coverage tracks, or probe-window scores) onto target regions or
  ±25 bp probe windows (e.g., Tucan/Sturgeon nanopore methylation probe
  aggregation) without pre-sorting either BED input.
- Computing exact `count`, `sum`, `mean`, `median`, `min`, `max`, or exact
  rational `threshold_call` (`"1"` if exact `sum / count >= callThreshold`,
  else `"0"`) with identical canonical output bytes across native, WASI, and
  browser WebAssembly targets.
- Dropping uncovered target windows directly via `dropEmpty: true` or emitting
  an explicit placeholder (`emptyValue`, default `"."`) when `dropEmpty: false`.
- Catching silent chromosome-naming mismatches (`chr1` vs `1`, `chrM` vs `MT`)
  fail-closed before downstream models or analyses consume empty/placeholder
  mappings.
- Copying `crates/bed-map/src/lib.rs` directly into a Rust project as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-bedio` rejects compressed input
  with `compressed_input`.
- Multi-column simultaneous aggregation (`bedtools map -c 4,5 -o sum,mean`),
  strand-specific overlap matching (`-s`/`-S`), fractional overlap thresholds
  (`-f`/`-F`), or string collapse/mode operations: `bed-map` v0.1.0 performs a
  single explicit numeric or count aggregation per invocation.

## 2. Inputs and Outputs

### Input ports
- **`targets`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    target intervals in any order (unsorted or sorted), parsed strictly via
    `moonwater-bedio`.
  - Blank lines (`\n` / `\r\n`) and UCSC comment/header lines (`#`, `track `,
    `track\t`, `browser `, `browser\t`) are skipped deterministically.
  - Compressed container signatures (`gzip`, `bzip2`, `zstd`, `xz`) at byte 0
    are rejected (`compressed_input`, exit code `2`).
  - All surviving BED3+ columns (`chrom\tstart\tend[\textra_fields]`) are
    preserved verbatim in exact `targets` input row order.
  - Empty or header/comment-only `targets` emits 0 bytes while still fully
    validating `values`.
- **`values`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    (when `operation == "count"`) or BED4+ (when `operation != "count"`) value
    intervals in any order, parsed strictly via `moonwater-bedio`.
  - Always fully parsed and validated against `limits` even when `targets` has
    0 records.
  - When `operation != "count"`, every data record in `values` must contain at
    least `valueColumn` tab-separated fields, and 1-based column `valueColumn`
    must be a valid exact base-10 decimal number:
    - Fewer than `valueColumn` tab-separated fields fails closed with
      `invalid_value_column` (exit code `2`, `port: "values"`, 1-based `line`,
      0-based `record`).
    - Non-numeric, empty, whitespace-padded, `NaN`/`inf`, or out-of-range
      tokens at `valueColumn` fail closed with `invalid_numeric_value` (exit
      code `2`, `port: "values"`, 1-based `line`, 0-based `record`).
    - Error messages are strictly PHI-safe (ADR-0010): raw field tokens and row
      payloads are never echoed in diagnostics.
  - When `operation == "count"`, `valueColumn` is not inspected on `values`
    rows (BED3+ is sufficient), though `valueColumn` is still validated in
    `Config`.

### Output port
- **`mapped`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED4+
    (LF line endings) preserving `targets` input row order (omitting target
    rows with 0 overlapping `values` rows when `dropEmpty == true`):
    `<verbatim_target_bed_columns>\t<aggregate>\n`.
  - Comparison policy: `policy.exact.raw-bytes`.
  - When `targets` contains 0 interval records (or every target row has 0
    overlapping `values` rows and `dropEmpty == true`), output is 0 bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `operation` | `enum` (`string`) | `"count" \| "sum" \| "mean" \| "median" \| "min" \| "max" \| "threshold_call"` | `"mean"` | Exact aggregation over overlapping `values` rows for each target interval. |
| `valueColumn` | `integer` (`usize`) | `>= 4` (catalog schema max `1000000`) | `4` | 1-based tab-separated column index in `values` containing the numeric value (ignored on data rows when `operation == "count"`). |
| `callThreshold` | `string` (base-10 decimal) | valid exact base-10 decimal string | `"0.5"` | Exact threshold for `operation == "threshold_call"` (`"1"` if exact `sum / count >= callThreshold`, else `"0"`). Always strictly validated during config parsing. |
| `emptyValue` | `string` | non-empty UTF-8 string without `\t`, `\r`, or `\n` (max 256 bytes) | `"."` | Placeholder emitted for uncovered target rows when `dropEmpty == false` and `operation != "count"`. |
| `dropEmpty` | `boolean` | `true \| false` | `false` | When `true`, omit target rows overlapping 0 `values` rows. |
| `chromMismatchPolicy` | `enum` (`string`) | `"reject" \| "ignore"` | `"reject"` | Guardrail for silent chromosome-naming mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`). |

Validation rules:
- Must be a valid UTF-8 JSON object.
- Omitted fields take their documented contract defaults (`operation = "mean"`,
  `valueColumn = 4`, `callThreshold = "0.5"`, `emptyValue = "."`,
  `dropEmpty = false`, `chromMismatchPolicy = "reject"`).
- Unknown keys, duplicate keys, wrong JSON types, `valueColumn < 4`, invalid
  `operation`, invalid `chromMismatchPolicy`, invalid `callThreshold` decimal
  syntax or range, empty `emptyValue` or `emptyValue` containing `\t`/`\r`/`\n`
  (or exceeding 256 bytes), non-object JSON, invalid UTF-8, or trailing bytes
  are rejected as `InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-bedio::Limits` for both
  `targets` and `values` (default `1 MiB` native and browser WASM).
- `max_records: usize` — maximum number of BED interval records permitted
  independently per stream (`targets` and `values`; default `50_000_000`
  native; `500_000` in browser WASM).
- Exceeding either limit returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`) rather than silently truncating or OOMing.

## 4. Exact Overlap, Numeric Arithmetic & Fail-Closed Guardrails

### Exact overlap semantics
- Both `targets` and `values` use 0-based half-open intervals `[start, end)`
  with `0 <= start < end`.
- A `values` interval `[v.start, v.end)` overlaps a `targets` interval
  `[t.start, t.end)` if and only if:
  `t.chrom == v.chrom && t.start < v.end && v.start < t.end`.
- Book-ended intervals such as `[0, 10)` and `[10, 20)` do **not** overlap.
- All duplicate and overlapping `values` rows are included in each overlapping
  target's aggregation (matching `bedtools map`).

### Exact base-10 decimal grammar & representation
- Accepted numeric tokens (in `values` column `valueColumn` and in
  `callThreshold`):
  - Optional leading sign `+` or `-`.
  - Mantissa of ASCII digits with optional single `.` (`DIGITS`,
    `DIGITS.DIGITS`, `.DIGITS`, or `DIGITS.`; at least one ASCII digit).
  - Optional base-10 exponent `[eE][+-]?[0-9]+`.
  - No surrounding whitespace, underscores, `NaN`, `inf`, or non-ASCII bytes.
- Every parsed number is normalized canonically to an exact scaled signed
  integer `mantissa * 10^(-scale)` with `mantissa: i128`, `0 <= scale <= 24`,
  trailing fractional zeros stripped, and zero represented as `(0, 0)`.
- Values whose exact normalized `mantissa` exceeds `i128` or whose normalized
  `scale` exceeds `24` are rejected (`invalid_numeric_value` on `values` rows;
  `invalid_config` on `callThreshold`).

### Exact aggregation & formatting rules
Let $V = [v_1, \dots, v_k]$ be the multiset of overlapping `values` rows for a
target interval ($k \ge 0$).

- **When $k = 0$ (no overlapping `values` rows):**
  - If `dropEmpty == true`: omit the target row (for all operations, including
    `count`).
  - If `dropEmpty == false`:
    - If `operation == "count"`: emit `"0"` (exact integer `u64`, matching
      `bedtools map -o count`).
    - Otherwise (`sum`, `mean`, `median`, `min`, `max`, `threshold_call`): emit
      `emptyValue` (default `"."`, matching `bedtools map -null .`).
- **When $k \ge 1$:**
  - **`"count"`**: emit exact unsigned integer `k` (`1`, `2`, ...).
  - **`"min"`**: exact minimum of $V$ under total base-10 ordering, formatted
    to **fixed 6 decimal places** using exact `round-half-to-even`.
  - **`"max"`**: exact maximum of $V$ under total base-10 ordering, formatted
    to **fixed 6 decimal places** using exact `round-half-to-even`.
  - **`"sum"`**: exact base-10 sum $S = \sum_{i=1}^k v_i$ at the common scale
    $s_{\max} = \max_i \text{scale}(v_i)$, formatted to **fixed 6 decimal
    places** using exact `round-half-to-even`.
  - **`"mean"`**: exact rational $S / k$ formatted to **fixed 6 decimal
    places** using exact `round-half-to-even`.
  - **`"median"`**: sort $V$ ascending by exact base-10 order to obtain
    $v_{(0)} \le \dots \le v_{(k-1)}$:
    - If $k$ is odd: exact $v_{(k/2)}$ formatted to **fixed 6 decimal places**
      using exact `round-half-to-even`.
    - If $k$ is even: exact midpoint $(v_{(k/2 - 1)} + v_{(k/2)}) / 2$
      formatted to **fixed 6 decimal places** using exact `round-half-to-even`.
  - **`"threshold_call"`**: exact rational comparison
    $S / k \ge \text{callThreshold}$ (evaluated via overflow-free exact cross
    multiplication with wide 256-bit unsigned magnitude comparison, supporting
    positive, zero, and negative values): emit `"1"` if true, else `"0"`.
- **Canonical zero rule:** Negative zero (`"-0.000000"`) is never emitted; any
  value whose 6-decimal rounded magnitude is `0` formats canonically as
  `"0.000000"`.
- **Overflow guard:** If summing $V$ or scaling for formatting exceeds exact
  `i128`/`u128` arithmetic bounds, fail cleanly with `overflow` (exit code `4`,
  WASM `STATUS_LIMIT = 4`).

### Fail-closed chromosome-naming mismatch guardrail
- Under `chromMismatchPolicy == "reject"`:
  - If both `targets` and `values` have `>= 1` interval, share **0 exact
    chromosomes**, and at least one pair `(targets_chrom, values_chrom)` has
    `moonwater_bedio::normalize_chrom(targets_chrom) == moonwater_bedio::normalize_chrom(values_chrom)`
    (e.g., `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`), fail closed with
    `chrom_naming_mismatch` (exit code `2`) and **0 stdout bytes written**.
  - Output for unmatched leading target rows is deferred in memory until the
    first exact chromosome match; once an exact chromosome match is observed,
    deferred rows flush immediately and remaining rows stream directly.
  - The reported `(targets_chrom, values_chrom)` pair is the lexicographically
    smallest matching pair so diagnostics are 100% deterministic.
- Under `chromMismatchPolicy == "ignore"`: bypass the guardrail and map
  strictly by exact chromosome string equality.

### Indexing, complexity, and invariance
- `values` intervals are grouped by chromosome, sorted by `(start, end)`, and
  indexed with an implicit static augmented interval tree (storing each
  midpoint's `subtree_max_end` in-place in `O(M)` time and 0 extra allocations).
- **Time complexity:** `O(B_t + B_v + M log M + sum_i ((k_i + 1) log M_c))`
  where `B_t, B_v` = input bytes on `targets` and `values`, `M` = number of
  `values` intervals, `M_c` = `values` intervals on target `i`'s chromosome,
  and `k_i` = number of overlapping `values` intervals for target `i` (plus
  `O(k_i log k_i)` for `median`). Never quadratic even under nested spanning
  intervals.
- **Space (RAM) complexity:** `O(M + L_max + k_max)` (plus deferred unmatched
  prefix output before the first exact chromosome match when
  `chromMismatchPolicy == "reject"`). Analytical scaling contract; not a
  measured benchmark.
- **Invariance:** Exact byte-for-byte identical BED4+ output across read buffer
  chunk sizes (including 1-byte `BufReader`), native targets, `wasm32-wasip1`,
  and browser WASM (`moonwater-abi-v2`).

## 5. Exit Codes and Error Contract

| Exit code | WASM status | Meaning |
| --- | --- | --- |
| `0` | `0` | Success; mapped BED4+ written to output (`mapped`). |
| `1` | `2` (mapped) | Underlying I/O error reading inputs or writing output. |
| `2` | `2` | Invalid input (`compressed_input`, `too_few_fields`, `invalid_chrom`, `invalid_start`, `invalid_end`, `empty_or_inverted_interval`, `invalid_value_column`, `invalid_numeric_value`, `chrom_naming_mismatch`). |
| `3` | `3` | Invalid configuration JSON, CLI usage, or missing/unknown/duplicate input port. |
| `4` | `4` | Execution or arithmetic limit exceeded (`line_too_long`, `too_many_records`, `overflow`). |

## 6. Conformance & Reference Verification

- Independent pure-Python reference oracle:
  `validation/bed-map/verify_reference.py` (stdlib `fractions.Fraction` +
  `decimal.Decimal` `ROUND_HALF_EVEN`), cross-checked byte-for-byte across all
  7 operations, `dropEmpty`, custom `emptyValue`, custom `valueColumn`,
  `chromMismatchPolicy`, seeded randomized multi-chromosome trials, native vs
  WASM (`moonwater-abi-v2`) byte-for-byte identity, and live comparison against
  `bedtools map` (`bedtools v2.31.1`) on `count`, `sum`, `mean`, `median`,
  `min`, and `max`.
- Deliberate documented differences from `bedtools map`:
  1. `moonwater.bed-map` accepts arbitrary unsorted `targets` and `values` while
     preserving exact `targets` input row order (`bedtools map` requires both
     inputs to be coordinate-sorted).
  2. `moonwater.bed-map` uses exact base-10 decimal arithmetic formatted to
     fixed 6 decimal places (`round-half-to-even`) with no negative zero
     (`bedtools map` uses IEEE 754 `double` with `%.*g` significant digits).
  3. `moonwater.bed-map` adds exact rational `threshold_call`, `dropEmpty`,
     strict fail-closed numeric/column validation, and `chromMismatchPolicy`.
- Scientific validation state: `not-provided` (component conformance only).

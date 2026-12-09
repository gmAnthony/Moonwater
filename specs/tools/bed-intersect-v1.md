# Tool Contract: `moonwater.bed-intersect` v0.1.0

- **Tool ID:** `moonwater.bed-intersect`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-09, Anthony Miller; see [ADR-0007](../../docs/decisions/0007-multi-input-contracts-and-wasm-abi-v2.md))
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/bed-intersect`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Compute exact, deterministic, permutation-invariant genomic interval
intersections and overlap filtering between two unsorted plain-text BED3+
interval sets (`a` and `b`), emitting canonical sorted plain-text BED3
(`chrom\tstart\tend\n`).

### When to use
- Computing exact shared genomic coordinate spans (`mode = "intersect"`,
  `union(A) ∩ union(B)`) between two BED3+ files regardless of row order,
  internal overlaps, or UCSC headers.
- Deterministically selecting primary query intervals from `a` that overlap at
  least one interval in `b` (`mode = "keep-a"`, analogous to `bedtools
  intersect -u` with canonical deterministic sort order).
- Deterministically excluding primary query intervals from `a` that overlap any
  interval in `b` (`mode = "exclude-a"`, analogous to `bedtools intersect -v`
  with canonical deterministic sort order).
- Copying `crates/bed-intersect/src/lib.rs` directly into a Rust project as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-bedio` rejects compressed input
  with `CompressedInput`.
- Strand-specific intersection, fractional-overlap thresholds (`-f`/`-r`), or
  carrying BED4+ annotation columns through output: `bed-intersect` v0.1.0
  operates strictly on BED3 0-based half-open coordinates `[start, end)`.

## 2. Inputs and Outputs

### Input ports
- **`a`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — primary query
    BED3+ intervals in arbitrary unsorted order, parsed strictly via
    `moonwater-bedio`.
- **`b`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — target/mask
    BED3+ intervals in arbitrary unsorted order, parsed strictly via
    `moonwater-bedio`.

Both input streams conform to `moonwater-bedio`:
- Compressed signatures (`gzip`, `bzip2`, `zstd`, `xz`) at byte 0 are rejected.
- Blank lines (`\n` / `\r\n`) and comment/UCSC header lines starting with `#`,
  `track ` / `track\t`, or `browser ` / `browser\t` are skipped deterministically.
- Interval lines are tab-separated (`\t`) with at least 3 fields: non-empty
  printable non-whitespace ASCII `chrom` (`0x21..=0x7E`), unsigned ASCII decimal
  `u64` `start` and `end`, and strict 0-based half-open `start < end`.
- Empty or header/comment-only input yields 0 intervals. Both `a` and `b` are
  always fully parsed and validated even when one stream is empty.

### Output port
- **`intersected`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — canonical
    plain-text BED3 (`chrom\tstart\tend\n`, LF line endings), ordered by
    ascending `(chrom ASCII lexicographical, start asc, end asc)`.
  - Comparison policy: `policy.exact.raw-bytes`.
  - When no intervals are emitted, output is 0 bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `mode` | `enum` (`string`) | `"intersect" \| "keep-a" \| "exclude-a"` | `"intersect"` | Exact set/filtering mode applied to `a` against `b`. |

Validation rules:
- Must be a valid UTF-8 JSON object containing `"mode"` with one of the three
  exact string values `"intersect"`, `"keep-a"`, or `"exclude-a"`.
- Missing `"mode"`, unknown keys, duplicate keys, non-string values, unknown
  mode values, non-object JSON, invalid UTF-8, or trailing bytes are rejected
  as `InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-bedio::Limits` per input
  stream (default `1 MiB` native and browser WASM).
- `max_records: usize` — maximum number of input intervals permitted per input
  stream (`a` and `b` enforced independently; default `50_000_000` native;
  `500_000` in browser WASM).
- Exceeding either limit returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`) rather than silently truncating or OOMing.

## 4. Exact Set & Interval Semantics

Two 0-based half-open intervals `[s1, e1)` and `[s2, e2)` (where `s1 < e1` and
`s2 < e2`) **overlap** if and only if:

`max(s1, s2) < min(e1, e2)`

Book-ended intervals such as `[0, 10)` and `[10, 20)` have `max(0, 10) = 10`
and `min(10, 20) = 10` (`10 < 10` is false) and therefore do **not** overlap.

### Canonical union of `B`
For each chromosome, `B`'s intervals are sorted by `(start, end)` and merged
into strictly disjoint half-open intervals `union(B)` by combining consecutive
intervals whenever `next.start <= cur.end`.

- **Exactness proof for book-ended `B` intervals:** Suppose `B` contains
  book-ended intervals `[0, 10)` and `[10, 20)`. Merging them yields `[0, 20)`.
  - For any valid BED3 interval `a = [s_a, e_a)` (which satisfies `s_a < e_a`),
    `a` overlaps `[0, 20)` iff `max(s_a, 0) < min(e_a, 20)`. Since `s_a < e_a`,
    any half-open interval overlapping `[0, 20)` must contain at least one
    integer coordinate `x ∈ [0, 20) = [0, 10) ∪ [10, 20)`, so `a` overlaps
    `[0, 10)` or `[10, 20)` (or both). Conversely, if `a = [0, 10)` and
    `B = {[10, 20)}`, `10 < 10` is false (no overlap).
  - In `"intersect"` mode, `([s_a, e_a) ∩ [0, 10)) ∪ ([s_a, e_a) ∩ [10, 20)) =
    [s_a, e_a) ∩ [0, 20)`.
  - Therefore canonical `union(B)` preserves 100% exact semantics for all three
    modes (`"intersect"`, `"keep-a"`, `"exclude-a"`).

### Mode definitions

1. **`"intersect"`**:
   - Merge `A` per chromosome into canonical disjoint `union(A)` (`next.start <= cur.end`).
   - Sweep-line intersect `union(A)` and `union(B)` per chromosome in ascending
     ASCII chromosome order (`chrom.as_bytes()`), emitting
     `[max(a.start, b.start), min(a.end, b.end))` whenever `max < min`.
   - Properties:
     - **Symmetry:** `intersect(A, B) == intersect(B, A)` byte-for-byte.
     - **Idempotence:** `intersect(A, A) == bed_merge(A, distance=0)`.
     - **Permutation invariance:** Identical bytes for any row permutation of `A` or `B`.
     - **Strictly disjoint sorted BED3 output.**

2. **`"keep-a"`**:
   - Sort raw `A` intervals per chromosome by ascending `(start, end)`,
     preserving duplicate `A` records if present.
   - Keep each raw interval `a = [s_a, e_a)` and emit it **once** (regardless
     of how many intervals in `B` it overlaps) iff there exists `b ∈ union(B)`
     on the same chromosome with `max(s_a, b.start) < min(e_a, b.end)`.
   - Emit in ascending `(chrom ASCII, start, end)` order.

3. **`"exclude-a"`**:
   - Same deterministic `(chrom ASCII, start, end)` order over raw `A`
     intervals; keep and emit `a` iff no interval in `union(B)` on the same
     chromosome overlaps `a`.
   - **Exact conservation law:** `count(keep-a) + count(exclude-a) == count(A)`
     and `sort(keep-a ∪ exclude-a) == sort(A)` as multisets.

### Complexity and invariance
- **Time complexity:** `O(B_a + B_b + N_a log N_a + N_b log N_b)` where
  `B_a, B_b` = input bytes and `N_a, N_b` = interval counts for ports `a` and `b`.
- **Space (RAM) complexity:** `O(N_a + N_b)` intervals interned per chromosome,
  bounded by `max_records` and `max_line_bytes` per stream. Analytical scaling
  contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical BED3 output across arbitrary
  input row permutations, read buffer chunk sizes (including 1-byte `BufReader`),
  native targets, `wasm32-wasip1`, and browser WASM (`moonwater-abi-v2`).

## 5. Error Contract

- **I/O errors** (exit `1`): Output write/flush or underlying stream I/O errors.
- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`): `BedIo` parse errors on
  either port `a` or port `b` (`compressed_input`, `too_few_fields`,
  `invalid_chrom`, `invalid_start`, `invalid_end`,
  `empty_or_inverted_interval`), carrying 1-based `line` and 0-based `record`
  indices.
- **Config / ABI errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`
  or invalid/missing/unknown `moonwater-abi-v2` input ports.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`, `overflow`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures (`crates/bed-intersect/fixtures/`) covering
   unsorted multi-chromosome BED3+ (`chr1` < `chr10` < `chr2`), UCSC
   `track`/`browser`/`#` headers, BED4+ trailing columns, nested overlaps,
   book-ended non-overlap (`[25, 30)` vs `[30, 40)`), book-ended `B` union
   (`[60, 70)` + `[70, 90)` against `[50, 80)`), duplicate `A` records hitting
   multiple `B` intervals, empty/header-only inputs, and rejection of inverted
   (`start >= end`) intervals.
2. Randomized property/invariant tests: exact agreement against an independent
   integer coordinate-set oracle across all 3 modes, symmetry
   `intersect(A, B) == intersect(B, A)`, conservation
   `sort(keep-a ∪ exclude-a) == sort(A)`, idempotence, row-permutation
   invariance, and 1-byte `BufReader` chunk invariance.
3. Independent pure-Python reference verifier
   (`validation/bed-intersect/verify_reference.py`) cross-checking all fixtures
   and randomized test cases byte-for-byte against standalone
   `moonwater-bed-intersect` and `moonwater run moonwater.bed-intersect
   --input-port a=... --input-port b=...`.

# Tool Contract: `moonwater.bed-complement` v0.1.0

- **Tool ID:** `moonwater.bed-complement`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-09)
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/bed-complement`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Compute the exact genomic complement of an unsorted plain-text BED3+ interval
stream (`intervals`) with respect to a reference chromosome-size table
(`genome`, UCSC `.chrom.sizes` or SAMtools `.fa.fai`), emitting canonical sorted
disjoint plain-text BED3 (`chrom\tstart\tend\n`) covering every base in
`[0, L_c)` not covered by `intervals`.

### When to use
- Computing exact unannotated/intergenic/uncovered genomic intervals
  `[0, L_c) \ union_i [s_i, e_i)` from unsorted, overlapping, or duplicate BED3+
  intervals without needing to pre-sort input in genome order (unlike `bedtools
  complement`).
- Detecting silent genome-build or contig-naming mismatches (`chr1` vs `1`,
  `chrX` vs `X`, `chrM` vs `MT`, out-of-bounds coordinates `end > L_c`, or
  unknown contigs) fail-closed before producing downstream intervals.
- Copying `crates/bed-complement/src/lib.rs` directly into a Rust project as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-bedio` rejects compressed input
  with `CompressedInput`.
- Computing interval set difference `A \ B` against another BED file rather
  than full chromosome spans `[0, L_c)`: use a BED subtract operation instead.

## 2. Inputs and Outputs

### Input ports
- **`intervals`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    intervals in arbitrary unsorted order (overlapping and duplicate intervals
    allowed), parsed strictly via `moonwater-bedio`.
  - Blank lines (`\n` / `\r\n`) and UCSC comment/header lines (`#`, `track `,
    `track\t`, `browser `, `browser\t`) are skipped deterministically.
  - Compressed container signatures (`gzip`, `bzip2`, `zstd`, `xz`) at byte 0
    are rejected.
  - Empty or header/comment-only `intervals` yields 0 intervals, so every
    chromosome `c` in `genome` emits `[0, L_c)`.
- **`genome`** (required): `bytes` v1
  - Semantic contract: `semantic.genomics.chrom-sizes` — plain-text
    tab-separated chromosome-size table compatible with BOTH UCSC
    `.chrom.sizes` (`<chrom>\t<size>`) and SAMtools `.fa.fai`
    (`<chrom>\t<size>\t<offset>\t<linebases>\t<linewidth>`).
  - Grammar:
    - Compressed container signatures (`gzip`, `bzip2`, `zstd`, `xz`) at byte 0
      are rejected (`compressed_input`, exit code `2`).
    - LF and CRLF line endings accepted; blank lines and `#` comment lines are
      skipped.
    - Each non-empty data line must contain at least 2 tab-separated fields:
      column 1 is `chrom` (non-empty printable non-whitespace ASCII
      `0x21..=0x7E`), column 2 is `size` (unsigned ASCII decimal `u64` integer
      with `size >= 1`); any extra columns beyond column 2 are allowed and
      ignored.
    - Duplicate chromosome names are rejected (`duplicate_chrom`, exit code
      `2`).
    - An empty genome file (0 contigs) is rejected (`empty_genome`, exit code
      `2`).

### Output port
- **`complement`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — canonical
    strictly disjoint sorted plain-text BED3 (`chrom\tstart\tend\n`, LF line
    endings), ordered by `chromOrder` across chromosomes and ascending
    `(start, end)` within each chromosome.
  - Comparison policy: `policy.exact.raw-bytes`.
  - When every chromosome in `genome` is completely covered (`[0, L_c)`), output
    is 0 bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `chromOrder` | `enum` (`string`) | `"genome" \| "lexicographic"` | `"genome"` | Chromosome output order: `"genome"` preserves exact `genome` file insertion order (matching `bedtools complement`); `"lexicographic"` orders by ascending ASCII byte order (`chrom.as_bytes()`). |
| `chromMismatchPolicy` | `enum` (`string`) | `"reject" \| "ignore"` | `"reject"` | Guardrail for silent chromosome-naming convention mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`). |

Validation rules:
- Must be a valid UTF-8 JSON object.
- Omitted fields take their documented contract defaults (`chromOrder = "genome"`,
  `chromMismatchPolicy = "reject"`).
- Unknown keys, duplicate keys, non-string values, invalid enum values,
  non-object JSON, invalid UTF-8, or trailing bytes are rejected as
  `InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-bedio::Limits` for both
  `genome` and `intervals` (default `1 MiB` native and browser WASM).
- `max_records: usize` — maximum number of entries permitted independently per
  stream (`genome` contigs and `intervals` records; default `50_000_000` native;
  `500_000` in browser WASM).
- Exceeding either limit returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`) rather than silently truncating or OOMing.

## 4. Exact Mathematics & Fail-Closed Guardrails

### Reference-build validation (fail-closed, 0 output bytes on error)
1. Parse and validate the entire `genome` stream first.
2. Parse and validate the entire `intervals` stream via `moonwater-bedio` before
   emitting any output bytes.
3. Canonical contig normalizer (`moonwater_bedio::normalize_chrom`):
   - ASCII-lowercase `chrom`;
   - if length `> 3` and starts with `"chr"`, strip `"chr"`;
   - map `"mt"` to `"m"` (`chrM`, `M`, `MT`, `chrMT` all normalize to `"m"`).
4. **Silent chromosome-naming mismatch check** (evaluated before generic
   `unknown_chrom`):
   - If `chromMismatchPolicy == "reject"`, `intervals` is non-empty, `intervals`
     shares `0` exact chromosome names with `genome`, and at least one pair
     `(intervals_chrom, genome_chrom)` matches after `normalize_chrom`, reject
     with `chrom_naming_mismatch` (exit code `2`) reporting the
     lexicographically smallest matching `(intervals_chrom, genome_chrom)` pair.
5. **Unknown chromosome check:**
   - If any interval references a `chrom` not present in `genome`, reject with
     `unknown_chrom` (exit code `2`, `port: "intervals"`, 1-based `line`,
     0-based `record`).
6. **Out-of-bounds coordinate check:**
   - If any interval has `end > L_c` (where `L_c = genome[chrom]`), reject with
     `coordinate_out_of_bounds` (exit code `2`, `port: "intervals"`, 1-based
     `line`, 0-based `record`). Never silently clamp out-of-bounds coordinates.
7. When multiple per-record validation failures occur in `intervals` (e.g., an
   out-of-bounds interval and an unknown contig when at least one exact match
   exists), the first failure in input line order is reported deterministically.

### Exact complement definition
For each chromosome `c` with length `L_c >= 1` in the chosen `chromOrder`:
1. Sort all intervals on `c` by ascending `(start, end)` and merge into
   canonical strictly disjoint half-open intervals `U_c = {[s_0, e_0), ..., [s_{k-1}, e_{k-1})}`
   combining consecutive intervals whenever `next.start <= cur.end`.
2. Emit the exact complement `[0, L_c) \ U_c`:
   - Initialize `cursor = 0`.
   - For each `[s_i, e_i)` in `U_c`:
     - If `cursor < s_i`, emit `c\t{cursor}\t{s_i}\n`.
     - Set `cursor = e_i`.
   - After the loop, if `cursor < L_c`, emit `c\t{cursor}\t{L_c}\n`.
3. Edge cases:
   - If `c` has 0 intervals in `intervals`, `U_c = ∅` and `c\t0\tL_c\n` is
     emitted.
   - If `U_c = {[0, L_c)}`, 0 lines are emitted for `c`.

### Mathematical invariants
- **Disjointness & exact partition:** For every chromosome `c` in `genome`,
  `union(intervals_c) ∩ complement_c = ∅` and
  `union(intervals_c) ∪ complement_c = [0, L_c)`, so
  `bases(union(intervals_c)) + bases(complement_c) == L_c`.
- **Involution on merged intervals:**
  `complement(complement(A, G), G) == bed_merge(A, distance=0)` (with chroms
  ordered by `chromOrder`).
- **Permutation invariance:** Identical output bytes for any row permutation of
  `intervals`.

### Complexity and invariance
- **Time complexity:** `O(B_g + B_i + N log N)` where `B_g, B_i` = input bytes
  on `genome` and `intervals`, and `N` = interval count on `intervals`.
- **Space (RAM) complexity:** `O(G + N)` where `G` = chromosome count in
  `genome` and `N` = interval count on `intervals`, bounded by `max_records` and
  `max_line_bytes` per stream. Analytical scaling contract; not a measured
  benchmark.
- **Invariance:** Exact byte-for-byte identical BED3 output across arbitrary
  input row permutations, read buffer chunk sizes (including 1-byte `BufReader`),
  native targets, `wasm32-wasip1`, and browser WASM (`moonwater-abi-v2`).

## 5. Exit Codes and Error Contract

| Exit code | WASM status | Meaning |
| --- | --- | --- |
| `0` | `0` | Success; canonical BED3 written to output (`complement`). |
| `1` | `2` (mapped) | Underlying I/O error reading inputs or writing output. |
| `2` | `2` | Invalid input (`compressed_input`, `empty_genome`, `too_few_fields`, `invalid_chrom`, `invalid_chrom_size`, `duplicate_chrom`, `invalid_start`, `invalid_end`, `empty_or_inverted_interval`, `chrom_naming_mismatch`, `unknown_chrom`, `coordinate_out_of_bounds`). |
| `3` | `3` | Invalid configuration JSON, CLI usage, or missing/unknown/duplicate input port. |
| `4` | `4` | Execution limit exceeded (`line_too_long`, `too_many_records`, `overflow`). |

## 6. Conformance & Reference Verification

- Independent pure-Python reference oracle and discrete coordinate-set oracle:
  `validation/bed-complement/verify_reference.py`, also cross-checked live
  against `bedtools complement` (`bedtools v2.31.1`) on genome-order sorted
  inputs.
- Scientific validation state: `not-provided` (component conformance only).

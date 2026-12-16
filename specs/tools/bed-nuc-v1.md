# Tool Contract: `moonwater.bed-nuc` v0.1.0

- **Tool ID:** `moonwater.bed-nuc`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-11)
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **Maturity:** `experimental`
- **Scientific validation:** `not-provided`
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio`, `moonwater-seqio` (internal workspace crates; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/bed-nuc`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Profile exact per-interval nucleotide composition (AT/GC fractions, case-insensitive
`A`/`C`/`G`/`T`/`N`/`other` base counts, soft-masked lowercase repeat count, and
interval length) for plain-text BED3+ intervals (`intervals`) against an explicit
plain-text FASTA reference genome (`reference`), using exact integer arithmetic
with zero IEEE 754 floating-point drift, preserving exact input row order and all
extra BED columns verbatim.

### When to use
- Computing exact AT/GC content and per-base composition across capture targets,
  gene windows, CpG islands, or repeat intervals without external C/C++ tooling.
- Quantifying soft-masked repeat content (`maskedCount`, lowercase ASCII `a..=z`)
  alongside standard `bedtools nuc` counts while preserving the exact identity
  `aCount + cCount + gCount + tCount + nCount + otherCount == seqLen`.
- Choosing between `gcDenominator: "total"` (exact `bedtools nuc` denominator
  `seqLen = end - start`) and `gcDenominator: "acgt"` (ignoring `N`/ambiguous
  bases in the denominator, emitting `.` when `aCount + cCount + gCount + tCount == 0`).
- Catching silent chromosome-naming mismatches (`chr1` vs `1`, `chrX` vs `X`,
  `chrM` vs `MT`/`M`), missing contigs (`unknown_chrom`), and out-of-bounds
  coordinates (`out_of_bounds`) fail-closed with exit code `2` and **0 stdout
  bytes**.
- Copying `crates/bed-nuc/src/lib.rs` directly into a Rust project as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.bed.gz`, `.fa.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly
  into the core crate or `moonwater run`: decompress at the caller/pipeline
  boundary first (for example via `moonwater.gzip-decompress` or `moonwater
  bed-nuc --decompress gzip`); both `moonwater-bedio` and `moonwater-seqio`
  reject compressed signatures at byte offset 0 with `compressed_input`.
- Strand-specific reverse-complement profiling (`bedtools nuc -s`), raw sequence
  extraction (`-seq`), or motif pattern counting (`-pattern`): `bed-nuc` v0.1.0
  performs unstranded reference-slice nucleotide profiling with a fixed 10-column
  schema.

## 2. Inputs and Outputs

### Input ports
Canonical `moonwater-abi-v2` ascending UTF-8 port order: `"intervals"`, `"reference"`.

- **`intervals`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    intervals in any order (unsorted or sorted), parsed strictly via
    `moonwater-bedio` (0-based half-open `[start, end)` with `0 <= start < end`).
  - Blank lines (`\n` / `\r\n`) and UCSC comment/header lines (`#`, `track `,
    `track\t`, `browser `, `browser\t`) are skipped deterministically.
  - Compressed container signatures (`gzip`, `bzip2`, `zstd`, `xz`) at byte 0
    are rejected (`compressed_input`, exit code `2`).
  - All surviving BED3+ columns (`chrom\tstart\tend[\textra_fields]`) are
    preserved verbatim in exact input row order with trailing `\r` cleanly
    stripped.
  - Empty or comment/header-only `intervals` emits 0 bytes while still fully
    validating `reference`.
- **`reference`** (required): `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta` — plain-text FASTA
    reference sequences parsed strictly via `moonwater-seqio::FastaReader`.
  - Contig name is extracted as the first ASCII-whitespace-delimited token of
    each FASTA header line (`>` stripped) and must be non-empty printable ASCII
    (`0x21..=0x7E`), else fails closed with `invalid_chrom` (exit code `2`).
  - Original ASCII letter case is preserved in memory so `maskedCount` accurately
    counts lowercase ASCII bases (`b'a'..=b'z'`).
  - Duplicate contig names fail closed with `duplicate_chrom` (exit code `2`).
  - Compressed inputs, `;` comments, non-printable sequence bytes, and missing
    headers are rejected via `moonwater-seqio` (exit code `2`).
  - Empty FASTA (0 contigs) is allowed **only** if `intervals` is also empty
    (0 interval records, emitting 0 output bytes). If `intervals` contains `>= 1`
    records and `reference` has 0 contigs, execution fails closed with
    `empty_reference` (exit code `2`) and 0 stdout bytes.

### Output port
- **`nuc`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3`
  - Comparison policy: `policy.exact.raw-bytes`
  - **Approved Decision 2A: headerless BED3+ TSV** (LF line endings) preserving
    every input BED column verbatim (tabs preserved, trailing `\r` stripped) and
    appending **10 exact tab-separated columns** in `bedtools nuc` order:
    1. `atFraction` — exact 6-decimal `round-half-to-even` string (e.g.
       `0.500000`), or `.` when denominator is `0` under `gcDenominator: "acgt"`.
    2. `gcFraction` — exact 6-decimal `round-half-to-even` string (e.g.
       `0.500000`), or `.` when denominator is `0` under `gcDenominator: "acgt"`.
    3. `aCount` (`u64`) — count of `A` or `a` in `reference[chrom][start..end]`.
    4. `cCount` (`u64`) — count of `C` or `c` in `reference[chrom][start..end]`.
    5. `gCount` (`u64`) — count of `G` or `g` in `reference[chrom][start..end]`.
    6. `tCount` (`u64`) — count of `T` or `t` in `reference[chrom][start..end]`
       (strict DNA semantics: `U`/`u` counts as `otherCount`).
    7. `nCount` (`u64`) — count of `N` or `n` in `reference[chrom][start..end]`.
    8. `otherCount` (`u64`) — count of any byte in the slice other than
       `A/a/C/c/G/g/T/t/N/n` (including IUPAC ambiguity codes `R`/`Y`/etc. and
       `U`/`u`).
    9. `maskedCount` (`u64`) — count of lowercase ASCII letters (`b'a'..=b'z'`)
       in the FASTA slice (soft-masked repeat bases). Because masking is an
       orthogonal property, the exact invariant
       `aCount + cCount + gCount + tCount + nCount + otherCount == seqLen`
       ALWAYS holds.
    10. `seqLen` (`u64`) — exact interval length `end - start` (`>= 1`).
  - When `intervals` contains 0 interval records, output is 0 bytes.
  - On **any** error (config, input, or execution limit), **0 bytes** are written
    to stdout / the output writer.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`schema.moonwater.bed-nuc.v1`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `gcDenominator` | `enum` (`string`) | `"total" \| "acgt"` | `"total"` | Denominator for `atFraction` and `gcFraction`: `"total"` uses `seqLen = end - start` (matching `bedtools nuc`); `"acgt"` uses `aCount + cCount + gCount + tCount` and emits `"."` when `denom == 0`. |
| `chromMismatchPolicy` | `enum` (`string`) | `"reject" \| "ignore"` | `"reject"` | Guardrail against silent chromosome-naming mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`). |

Validation rules:
- Must be a valid UTF-8 JSON object.
- Omitted keys take their documented contract defaults (`gcDenominator = "total"`,
  `chromMismatchPolicy = "reject"`).
- Unknown keys, duplicate keys, wrong JSON types, invalid enum values, non-object
  JSON, invalid UTF-8, or trailing bytes fail closed as `InvalidConfig` (exit
  code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-bedio::Limits` for
  `intervals` (default `1 MiB` native and browser WASM).
- `max_record_bytes: usize` — forwarded to `moonwater-seqio::ReaderLimits` for
  any single FASTA contig record (default `1 GiB` native; `16 MiB` browser WASM).
- `max_records: usize` — maximum records permitted independently per stream
  (`reference` contigs and `intervals` rows; default `50_000_000` native;
  `500_000` browser WASM).
- `max_input_bytes: usize` — maximum input bytes permitted per port and combined
  across `reference` + `intervals` (default `4 GiB` on 64-bit / `1 GiB` on
  32-bit native; `32 MiB` browser WASM).
- `max_output_bytes: usize` — maximum output bytes permitted on `nuc` before
  emitting (default `1 GiB` native; `32 MiB` browser WASM).
- Exceeding any limit fails closed with exit code `4` (WASM `STATUS_LIMIT = 4`)
  and **0 stdout bytes**.
- **`--reference-fai <PATH>` (ADR-0017 Pillar 5, execution setting):** Optional
  SAMtools `.fai` index enabling `O(1)` (256 KiB chunked) GRCh38-safe reference
  loading via `profile_intervals_indexed`. Strictly an execution setting
  (Constitution Articles 4 & 5): produces 100% bit-for-bit identical TSV bytes,
  errors, and ADR-0008 receipts as full-reference execution.

## 4. Exact Nucleotide Counting, Arithmetic & Guardrails

### Exact `u128` `round-half-to-even` formatting (zero IEEE 754 floats)
For an interval slice of length `seqLen = end - start >= 1`:
- `at = aCount + tCount`, `gc = gCount + cCount`, `acgt = at + gc`.
- `denom = seqLen` if `gcDenominator == "total"`, else `denom = acgt`.
- When `denom == 0` (only possible under `gcDenominator == "acgt"` when an
  interval contains zero `A/C/G/T` bases): emit `"."` for both `atFraction` and
  `gcFraction`.
- When `denom > 0`, for numerator `numer` (`at` or `gc`, `0 <= numer <= denom`):
  1. Compute exact integer `scaled = u128::from(numer) * 1_000_000`,
     `q = scaled / u128::from(denom)`, and `r = scaled % u128::from(denom)`.
  2. Apply exact `round-half-to-even`: increment `q += 1` iff
     `2 * r > denom` or (`2 * r == denom` and `q % 2 == 1`).
  3. Emit `"{whole}.{frac:06}"` where `whole = q / 1_000_000` and
     `frac = q % 1_000_000`.
- Neither `u128::from(numer) * 1_000_000` nor `2 * r` can overflow `u128` for
  any `u64` base counts. Zero IEEE 754 floating-point instructions are used.

### Fail-closed guardrails (0 stdout bytes on error)
1. **Empty reference with non-empty intervals (`empty_reference`, exit `2`):**
   If `reference` contains 0 contigs and `intervals` contains `>= 1` valid
   interval record, fail closed with `empty_reference`.
2. **Chromosome-naming mismatch (`chrom_naming_mismatch`, exit `2`):**
   Under `chromMismatchPolicy == "reject"`, if `intervals` is non-empty,
   `reference` has `>= 1` contigs, `0` interval chromosomes match any reference
   contig by exact byte equality, and at least one pair
   `(intervals_chrom, reference_chrom)` satisfies
   `moonwater_bedio::normalize_chrom(intervals_chrom) == moonwater_bedio::normalize_chrom(reference_chrom)`
   (e.g., `chr1` <-> `1`, `chrX` <-> `X`, `chrM` <-> `MT`), fail closed with
   `chrom_naming_mismatch` (reporting the lexicographically smallest matching
   pair) and 0 stdout bytes.
3. **Missing contig (`unknown_chrom`, exit `2`):**
   Any interval whose `chrom` is absent from `reference` (when not classified as
   `chrom_naming_mismatch`) ALWAYS fails closed with `unknown_chrom` (reporting
   `port = "intervals"`, 1-based `line`, 0-based `record`) and 0 stdout bytes.
4. **Out-of-bounds interval (`out_of_bounds`, exit `2`):**
   Any interval with `end > reference[chrom].len()` ALWAYS fails closed with
   `out_of_bounds` (reporting `port = "intervals"`, 1-based `line`, 0-based
   `record`) and 0 stdout bytes.

### Observed agreement and documented divergences vs `bedtools nuc` (`v2.31.1`)
Cross-checked live against `bedtools nuc` (`bedtools v2.31.1`):
- **Exact agreement:** On DNA intervals (`A/C/G/T/N` and IUPAC non-`U` bases)
  under `gcDenominator: "total"`, all 9 shared columns (`atFraction`,
  `gcFraction`, `aCount`, `cCount`, `gCount`, `tCount`, `nCount`, `otherCount`,
  `seqLen`) agree across uppercase, lowercase soft-masked, and mixed-case FASTA
  slices, including half-to-even ties such as `1/128 -> 0.007812` and
  `3/128 -> 0.023438`.
- **Documented deliberate divergences from `bedtools nuc v2.31.1`:**
  1. **Headerless TSV (Decision 2A):** `bedtools nuc` prepends a `#1_usercol\t...`
     header line; `moonwater.bed-nuc` emits headerless BED3+ TSV so downstream
     BED3+ microtools (`bed-map`, `bed-stats`, `bed-intersect`) can consume its
     output directly.
  2. **`maskedCount` column:** `moonwater.bed-nuc` appends 10 columns (inserting
     `maskedCount` for lowercase ASCII `a..=z` before `seqLen`); `bedtools nuc`
     appends 9 columns without `maskedCount`.
  3. **Strict DNA `T`/`t` vs RNA `U`/`u`:** `bedtools nuc v2.31.1` counts `U`/`u`
     in `num_T`; `moonwater.bed-nuc` follows strict DNA semantics and counts only
     `T`/`t` in `tCount`, placing `U`/`u` in `otherCount`.
  4. **`gcDenominator: "acgt"`:** `moonwater.bed-nuc` supports excluding `N` and
     `other` bases from the denominator (emitting `"."` when `acgt == 0`);
     `bedtools nuc` always divides by `seqLen`.
  5. **Exact integer arithmetic:** `moonwater.bed-nuc` computes exact `u128`
     `round-half-to-even` fractions with zero IEEE 754 float operations;
     `bedtools nuc` formats IEEE 754 `double` with `%.6f`.
  6. **Mixed BED column widths & fail-closed guardrails:** `moonwater.bed-nuc`
     accepts heterogeneous BED3+/BED6+ rows in a single file and fails closed
     with 0 stdout bytes on `chrom_naming_mismatch`, `unknown_chrom`, and
     `out_of_bounds`.

### Complexity and invariance
- **Time complexity:** `O(B_ref + B_iv + B_bases)` where `B_ref` = reference
  FASTA input bytes, `B_iv` = BED input bytes, and `B_bases` = sum of `end - start`
  over all intervals.
- **Space (RAM) complexity:** `O(B_ref + B_out + L_max)` where `B_ref` = loaded
  reference FASTA bytes (bounded by `max_input_bytes`), `B_out` = buffered output
  bytes (bounded by `max_output_bytes`, guaranteeing 0 stdout bytes on error),
  and `L_max` = largest single BED line in bytes (`<= max_line_bytes`).
  Analytical scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical output across FASTA line wrapping
  widths, CRLF vs LF line endings, read buffer chunk sizes (including 1-byte
  `BufReader`), native targets, `wasm32-wasip1`, and browser WASM
  (`moonwater-abi-v2`).

## 5. Exit Codes and Error Contract

| Exit code | WASM status | Meaning |
| --- | --- | --- |
| `0` | `0` | Success; headerless BED3+ TSV written to `nuc`. |
| `1` | `2` (mapped) | Underlying I/O error reading inputs or writing output. |
| `2` | `2` | Invalid input (`compressed_input`, `empty_reference`, `invalid_chrom`, `duplicate_chrom`, `missing_header`, `comment_line`, `invalid_sequence_byte`, `too_few_fields`, `invalid_start`, `invalid_end`, `empty_or_inverted_interval`, `chrom_naming_mismatch`, `unknown_chrom`, `out_of_bounds`). 0 stdout bytes written. |
| `3` | `3` | Invalid configuration JSON (`invalid_config`), CLI usage (`invalid_usage`), or missing/unknown/duplicate input port. |
| `4` | `4` | Execution limit exceeded (`input_too_large`, `output_too_large`, `line_too_long`, `record_too_large`, `too_many_records`). 0 stdout bytes written. |

## 6. Conformance & Reference Verification

- Independent pure-Python reference oracle:
  `validation/bed-nuc/verify_reference.py` (stdlib `fractions.Fraction`),
  cross-checking standalone `moonwater-bed-nuc`, unified `moonwater run
  moonwater.bed-nuc`, `moonwater bed-nuc`, WASM (`moonwater-abi-v2` via Node, 0
  host imports), exact half-to-even rounding ties, seeded randomized trials, and
  live `bedtools nuc` comparison across all 9 matching columns (`--require-bedtools`).
- Scientific validation state: `not-provided` (component conformance only).

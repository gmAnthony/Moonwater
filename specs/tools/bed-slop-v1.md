# Tool Contract: `moonwater.bed-slop` v0.1.0

- **Tool ID:** `moonwater.bed-slop`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-09)
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/bed-slop`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Deterministically extend (pad/slop) plain-text BED3+ intervals (`intervals`)
left and right by exact integer base counts, clamped strictly to chromosome
boundaries `[0, L_c]` from a reference chromosome-size table (`genome`, UCSC
`.chrom.sizes` or SAMtools `.fa.fai`), with optional strand-aware 5'/3'
extension and verbatim preservation of input record order and BED4+ annotation
columns.

### When to use
- Extending promoter, exon, peak, or target-capture intervals upstream/downstream
  with guaranteed clamping to `[0, L_c]` and zero integer overflow (`saturating_sub`
  / `saturating_add`).
- Strand-aware 5'/3' asymmetric extension (`strandAware: true`, analogous to
  `bedtools slop -s -l L -r R`) that fails closed rather than silently treating
  missing or `.` strand fields as `+`.
- Catching reference-build mismatches (`chr1` vs `1`, `chrM` vs `MT`, unknown
  contigs, or input coordinates exceeding `L_c`) fail-closed instead of silently
  emitting invalid or truncated intervals.
- Streaming arbitrarily large BED3+ files in `O(G + L_max)` memory.
- Copying `crates/bed-slop/src/lib.rs` directly into a Rust project as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: decompress at the
  caller/pipeline boundary first; `moonwater-bedio` rejects compressed input
  with `CompressedInput`.
- Fractional/percentage extension (`bedtools slop -pct`) or shrinking intervals
  by negative offsets: `bed-slop` v0.1.0 takes exact non-negative integer base
  counts `left >= 0` and `right >= 0`.

## 2. Inputs and Outputs

### Input ports
- **`intervals`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    intervals in any order, parsed strictly via `moonwater-bedio`.
  - Blank lines (`\n` / `\r\n`) and UCSC comment/header lines (`#`, `track `,
    `track\t`, `browser `, `browser\t`) are skipped deterministically.
  - Compressed container signatures (`gzip`, `bzip2`, `zstd`, `xz`) at byte 0
    are rejected.
  - Extra BED4+ columns (everything after the 3rd tab) are preserved verbatim
    for every emitted record.
  - Empty or header/comment-only `intervals` emits 0 bytes while still fully
    validating `genome`.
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
- **`slopped`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    (LF line endings) preserving input record order and verbatim BED4+ suffix
    columns, with updated clamped `[new_start, new_end)` coordinates.
  - Comparison policy: `policy.exact.raw-bytes`.
  - When `intervals` contains 0 interval records, output is 0 bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `left` | `integer` (`u64`) | `>= 0` | `0` | Bases to extend upstream (towards coordinate `0`, or 5' when `strandAware = true`). |
| `right` | `integer` (`u64`) | `>= 0` | `0` | Bases to extend downstream (towards `L_c`, or 3' when `strandAware = true`). |
| `strandAware` | `boolean` | `true \| false` | `false` | When `true`, require BED6+ with column 6 (`strand`) equal to `"+"` or `"-"`; apply `(left, right)` on `"+"` and swapped `(right, left)` on `"-"`. |
| `chromMismatchPolicy` | `enum` (`string`) | `"reject" \| "ignore"` | `"reject"` | Guardrail for silent chromosome-naming convention mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`). |

Validation rules:
- Must be a valid UTF-8 JSON object.
- Omitted fields take their documented contract defaults (`left = 0`,
  `right = 0`, `strandAware = false`, `chromMismatchPolicy = "reject"`).
- Negative integers, floats, integer overflow beyond `u64::MAX`, non-boolean
  `strandAware`, invalid `chromMismatchPolicy`, unknown keys, duplicate keys,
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

### Streaming validation & guardrails
1. Parse and validate the entire `genome` stream first, building an `O(1)` lookup
   table and (when `chromMismatchPolicy == "reject"`) a deterministic canonical
   contig index via `moonwater_bedio::normalize_chrom`.
2. Stream records from `intervals` one record at a time in `O(G + L_max)`
   memory, tracking `matched_exact: bool` (initially `false`):
   - **Chromosome lookup:**
     - If `chrom` is absent from `genome`:
       - If `!matched_exact && chromMismatchPolicy == "reject"` and
         `normalize_chrom(chrom)` matches a contig in `genome`, fail immediately
         with `chrom_naming_mismatch` (exit code `2`) with **0 output bytes
         written**.
       - Otherwise fail with `unknown_chrom` (exit code `2`,
         `port: "intervals"`, 1-based `line`, 0-based `record`).
     - If `chrom` is present with length `L_c`, set `matched_exact = true`.
   - **Out-of-bounds coordinate check:**
     - If `end > L_c`, fail immediately with `coordinate_out_of_bounds` (exit
       code `2`, `port: "intervals"`, 1-based `line`, 0-based `record`). Input
       coordinates exceeding chromosome length are NEVER silently clamped.
   - **Strand validation (`strandAware == true`):**
     - Require at least 6 tab-separated BED columns with column 6 strictly equal
       to `"+"` or `"-"`.
     - If fewer than 6 columns or column 6 is `"."` or any other token, fail
       immediately with `invalid_strand` (exit code `2`, `port: "intervals"`,
       1-based `line`, 0-based `record`). Raw unvalidated column-6 tokens are
       omitted from error messages (ADR-0010 PHI-safe diagnostics).

### Exact coordinate arithmetic
Given validated input interval `[start, end)` (`0 <= start < end <= L_c`) on
chromosome `c` with length `L_c`:
1. Effective extension pair `(add_left, add_right)`:
   - If `strandAware == false` or `strand == "+"`: `(left, right)`.
   - If `strandAware == true` and `strand == "-"`: `(right, left)` (matching
     `bedtools slop -s -l L -r R`).
2. Clamped coordinates (overflow-free `u64` saturating arithmetic):
   - `new_start = start.saturating_sub(add_left)`
   - `new_end = end.saturating_add(add_right).min(L_c)`
3. Because `0 <= start < end <= L_c`, we always satisfy
   `0 <= new_start <= start < end <= new_end <= L_c`, guaranteeing a strictly
   valid non-empty half-open interval `[new_start, new_end)`.
4. Emit `chrom\t{new_start}\t{new_end}\n` for BED3 lines or
   `chrom\t{new_start}\t{new_end}\t{extra_fields}\n` for BED4+ lines, preserving
   all columns from column 4 onward verbatim.

### Complexity and invariance
- **Time complexity:** `O(B_g + B_i)` where `B_g, B_i` = input bytes on `genome`
  and `intervals`.
- **Space (RAM) complexity:** `O(G + L_max)` where `G` = chromosome count in
  `genome` and `L_max` = maximum single line length (`<= max_line_bytes`).
  Streams `intervals` with `O(1)` records in memory. Analytical scaling
  contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical BED3+ output across read buffer
  chunk sizes (including 1-byte `BufReader`), native targets, `wasm32-wasip1`,
  and browser WASM (`moonwater-abi-v2`).

## 5. Exit Codes and Error Contract

| Exit code | WASM status | Meaning |
| --- | --- | --- |
| `0` | `0` | Success; slopped BED3+ written to output (`slopped`). |
| `1` | `2` (mapped) | Underlying I/O error reading inputs or writing output. |
| `2` | `2` | Invalid input (`compressed_input`, `empty_genome`, `too_few_fields`, `invalid_chrom`, `invalid_chrom_size`, `duplicate_chrom`, `invalid_start`, `invalid_end`, `empty_or_inverted_interval`, `chrom_naming_mismatch`, `unknown_chrom`, `coordinate_out_of_bounds`, `invalid_strand`). |
| `3` | `3` | Invalid configuration JSON, CLI usage, or missing/unknown/duplicate input port. |
| `4` | `4` | Execution limit exceeded (`line_too_long`, `too_many_records`). |

## 6. Conformance & Reference Verification

- Independent pure-Python reference oracle:
  `validation/bed-slop/verify_reference.py`, cross-checked byte-for-byte against
  standalone `moonwater-bed-slop`, unified `moonwater run moonwater.bed-slop`,
  and live `bedtools slop` (`bedtools v2.31.1`, including `-s -l -r` and BED6+
  extra columns).
- Scientific validation state: `not-provided` (component conformance only).

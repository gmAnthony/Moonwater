# Tool Contract: `moonwater.vcf-bed-intersect` v0.1.0

- **Tool ID:** `moonwater.vcf-bed-intersect`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-09, Anthony Miller)
- **Kind:** `transform`
- **Domain:** `variants`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-vcfio`, `moonwater-bedio` (internal workspace crates; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/vcf-bed-intersect`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Filter a plain-text VCF 4.x variant stream (`variants`) against unsorted
plain-text BED3+ target, clinical panel, or blacklist genomic intervals
(`regions`) using exact VCF 4.x `REF`-span coordinate overlap, with an explicit
guardrail (`chromMismatchPolicy`) against silent chromosome-naming mismatches
such as `chr1` vs `1`, `chrX` vs `X`, and `chrM` vs `MT`/`M`.

### When to use
- Restricting a plain-text VCF 4.x stream to a target gene panel, capture kit,
  or exome BED3+ file (`mode = "keep"`), preserving verbatim VCF header lines
  and matching data rows in original VCF input order.
- Removing variants overlapping a blacklist or low-complexity BED3+ mask such
  as ENCODE blacklist regions (`mode = "exclude"`).
- Catching silent contig-naming mismatches (`chr1` vs `1`, `chrM` vs `MT`) at
  the tool boundary before they silently produce an empty panel output or an
  unfiltered blacklist output (`chromMismatchPolicy = "reject"`, default).
- Copying `crates/vcf-bed-intersect/src/lib.rs` directly into a Rust project as
  a zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.vcf.gz`, BGZF, `.bed.gz`, `.bz2`, `.xz`, `.zst`)
  directly: decompress at the caller/pipeline boundary first (for example via
  `moonwater.gzip-decompress`); both `moonwater-vcfio` and `moonwater-bedio`
  reject compressed signatures at byte offset 0 with `CompressedInput`.
- Binary BCF files or symbolic structural-variant `INFO/END` coordinate spans:
  `vcf-bed-intersect` v0.1.0 operates on plain-text VCF 4.x and computes each
  variant's genomic span strictly from 1-based `POS` and `REF.len()`.
- Automatic contig renaming or harmonizing (`chr1` → `1`): `vcf-bed-intersect`
  never mutates VCF chromosomes or row payloads; under
  `chromMismatchPolicy = "reject"`, it rejects silent naming mismatches so the
  caller can harmonize contigs explicitly.

## 2. Inputs and Outputs

### Input ports
Canonical `moonwater-abi-v2` ascending UTF-8 port order: `"regions"`, `"variants"`.

- **`regions`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text BED3+
    target/panel/blacklist intervals in arbitrary unsorted order, parsed
    strictly via `moonwater-bedio`.
  - Compressed signatures at byte 0 are rejected; blank lines and UCSC
    comment/header lines (`#`, `track `, `track\t`, `browser `, `browser\t`)
    are skipped deterministically; interval lines require `>= 3` tab-separated
    fields with printable non-whitespace ASCII `chrom`, unsigned `u64` `start`
    and `end`, and strict 0-based half-open `start < end`.
  - Empty or header/comment-only BED yields 0 intervals; `variants` is still
    fully parsed and validated.
- **`variants`** (required): `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4` — plain-text VCF 4.x
    stream conforming to `moonwater-vcfio` (`##fileformat=VCFv...` +
    `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO[\tFORMAT[\t...]]`,
    `>= 8` tab-separated columns matching header width, positive 1-based `POS`,
    non-empty printable ASCII `CHROM`/`REF`/`ALT`/`QUAL`/`FILTER`, compressed
    and 0-byte inputs rejected).

### Output port
- **`filtered`** (required): `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4`
  - Comparison policy: `policy.exact.raw-bytes`
  - Verbatim validated VCF 4.x header (`##...` meta-information lines followed
    by `#CHROM\t...`) and matching verbatim VCF data rows in original VCF
    input order, normalized to `\n` line endings (no extra provenance headers
    inserted and no row payloads altered).
  - Header-only VCF inputs, or valid inputs where 0 data rows match, emit the
    validated header (`##...` + `#CHROM\t...`) so the output remains a valid
    `semantic.variants.plain-text-vcf4` stream that composes directly with
    downstream `moonwater-vcfio` tools such as `moonwater.vcf-stats`.
  - On `ChromNamingMismatch` rejection, **0 bytes** are written to the output
    writer in both `"keep"` and `"exclude"` modes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `mode` | `enum` (`string`) | `"keep" \| "exclude"` | `"keep"` | `"keep"` emits VCF records whose `REF` span overlaps at least one BED interval; `"exclude"` emits VCF records whose `REF` span overlaps no BED interval. |
| `chromMismatchPolicy` | `enum` (`string`) | `"reject" \| "ignore"` | `"reject"` | Guardrail against silent chromosome-naming mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`). |

Validation rules:
- Must be a valid UTF-8 JSON object containing both `"mode"` and
  `"chromMismatchPolicy"` with exact allowed string values.
- Missing keys, unknown keys, duplicate keys, non-string values, unknown enum
  values, non-object JSON, invalid UTF-8, or trailing bytes are rejected as
  `InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to both `moonwater-bedio::Limits` and
  `moonwater-vcfio::Limits` (default `1 MiB` native and browser WASM).
- `max_records: usize` — maximum number of records permitted per input stream
  (`regions` and `variants` enforced independently; default `50_000_000`
  native; `500_000` in browser WASM).
- Exceeding either limit returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`) rather than silently truncating or OOMing.

## 4. Exact VCF 4.x Coordinate Semantics and Mismatch Guardrail

### Canonical BED union
All intervals from `regions` are parsed, grouped by exact case-sensitive
chromosome string, sorted by `(start, end)`, and merged in-place into strictly
disjoint half-open intervals `union(BED_chrom)` by merging whenever
`next.start <= cur.end`.

Because every VCF `REF` span `[v_start, v_end)` has `v_start < v_end`, merging
overlapping and book-ended BED intervals preserves exact overlap semantics:
`[v_start, v_end)` overlaps `union(BED_chrom)` if and only if it overlaps at
least one raw interval in `BED_chrom`.

### Exact VCF 4.x `REF`-span coordinate mapping
For each VCF data record with 1-based `POS >= 1` and `REF` byte length
`L = REF.len() as u64 >= 1`:

- `v_start = POS - 1`
- `v_end = v_start.checked_add(L)` (overflow fails with `Error::Overflow`,
  exit code `4`, WASM `STATUS_LIMIT = 4`)

The record **overlaps** `regions` if and only if `CHROM` matches an exact
chromosome key in `union(BED)` and there exists `[b_start, b_end)` in
`union(BED_chrom)` such that:

`max(v_start, b_start) < min(v_end, b_end)`

Evaluated in `O(log |union(BED_chrom)|)` via binary search
(`partition_point(|&(_, b_end)| b_end <= v_start)`).

**Boundary examples:**
- A 1-bp SNP at `POS = 11`, `REF = "C"` has span `[10, 11)`. Against BED
  `[11, 25)`, `max(10, 11) = 11 < min(11, 25) = 11` is false (book-ended, no
  overlap).
- A 3-bp deletion at `POS = 10`, `REF = "ATG"`, `ALT = "A"` has span
  `[9, 12)`. Against BED `[11, 25)`, `max(9, 11) = 11 < min(12, 25) = 12` is
  true (overlaps at 0-based coordinate 11 / 1-based position 12).
- A 1-bp SNP at `POS = 150`, `REF = "A"` has span `[149, 150)`. Against BED
  `[100, 150)`, `max(149, 100) = 149 < min(150, 150) = 150` is true (last base
  of BED interval).

### Silent chromosome-naming mismatch guardrail (`chromMismatchPolicy`)
Define deterministic canonical contig normalization `normalize_chrom(s)`:
1. ASCII-lowercase `s`.
2. If the lowercased string starts with `"chr"` and has length `> 3`, strip the
   leading `"chr"`.
3. If the resulting string is `"mt"`, replace it with `"m"` (so `"chrM"`,
   `"M"`, `"MT"`, and `"chrMT"` all normalize to `"m"`).

When `chromMismatchPolicy == "reject"`:
- If `vcf_records > 0` AND `bed_intervals > 0` AND **zero** VCF records had an
  exact chromosome match in `regions` (`shared_exact == false`) AND there
  exists at least one pair `(vcf_chrom, bed_chrom)` with
  `normalize_chrom(vcf_chrom) == normalize_chrom(bed_chrom)`:
  - Fail deterministically with `Error::ChromNamingMismatch { vcf_chrom,
    bed_chrom }` (exit code `2`, WASM `STATUS_INPUT = 2`, kind
    `"chrom_naming_mismatch"`), selecting the lexicographically smallest
    `(vcf_chrom, bed_chrom)` mismatch pair so diagnostics are 100% independent
    of input row order.
  - **Zero-leak guarantee:** **0 bytes** are written to the output writer on
    `ChromNamingMismatch` in both `"keep"` and `"exclude"` modes:
    - In `"keep"` mode, VCF header emission is deferred until either the first
      exact-matching chromosome is observed or EOF confirms no mismatch
      (requiring zero VCF record buffering).
    - In `"exclude"` mode with `chromMismatchPolicy == "reject"`, excluded
      records are buffered only while `shared_exact == false`; as soon as the
      first exact-matching chromosome is observed, the header and buffered
      records are flushed and execution switches to pure `O(L_max)` streaming.
      If EOF is reached with `shared_exact == false` and a normalized mismatch
      exists, the buffer is discarded with 0 bytes written.
- When `chromMismatchPolicy == "ignore"`:
  - The guardrail is bypassed; the VCF header is emitted immediately and
    records stream in `O(H + L_max + N_r)` memory in both `"keep"` and
    `"exclude"` modes (emitting header-only in `"keep"` or all records in
    `"exclude"` when chromosomes do not match).

### Complexity and invariance
- **Time complexity:** `O(B_v + B_r + N_r log N_r + N_v log N_r)` where
  `B_v, B_r` = input bytes on `variants` and `regions`, `N_r` = BED interval
  count, `N_v` = VCF data record count.
- **Space (RAM) complexity:** `O(H + L_max + N_r)` in `"keep"` mode,
  `chromMismatchPolicy = "ignore"`, and matched `"exclude"` runs, where `H` =
  VCF header bytes and `L_max` = maximum single line length. (In `"exclude"`
  mode with `chromMismatchPolicy = "reject"`, records preceding the first
  exact-matching chromosome are buffered up to `max_records` to uphold the
  zero-leak guarantee on mismatch.) Analytical scaling contract; not a measured
  benchmark.
- **Invariance:** Exact byte-for-byte identical VCF output across arbitrary
  BED row permutations, read buffer chunk sizes (including 1-byte `BufReader`),
  CRLF vs LF line endings, native targets, `wasm32-wasip1`, and browser WASM
  (`moonwater-abi-v2`).

## 5. Error Contract

- **I/O errors** (exit `1`): Output write/flush or underlying stream I/O errors.
- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`):
  - `ChromNamingMismatch` (`kind = "chrom_naming_mismatch"`): 0 shared exact
    chromosomes while a canonical normalized chromosome pair matches under
    `chromMismatchPolicy = "reject"`.
  - `BedIo` parse errors on port `regions` (`compressed_input`,
    `too_few_fields`, `invalid_chrom`, `invalid_start`, `invalid_end`,
    `empty_or_inverted_interval`).
  - `VcfIo` parse errors on port `variants` (`compressed_input`, `empty_input`,
    `missing_fileformat`, `missing_header`, `invalid_header`, `empty_line`,
    `too_few_fields`, `column_count_mismatch`, `invalid_chrom`, `invalid_pos`,
    `invalid_ref`, `invalid_alt`, `invalid_qual`, `invalid_filter`,
    `after_error`).
- **Config / ABI errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`
  or invalid/missing/duplicate/unknown `moonwater-abi-v2` input ports.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`, `overflow`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures (`crates/vcf-bed-intersect/fixtures/`) covering:
   - Unsorted BED3+ with UCSC headers, overlapping intervals, book-ended BED
     union, and multi-sample VCF 4.2 (`panel.bed` × `variants.vcf`) in both
     `mode = "keep"` and `mode = "exclude"`.
   - Exact 3-bp REF deletion boundary (`POS = 10`, `REF = "ATG"`, span
     `[9, 12)` overlapping BED `[11, 25)`).
   - Book-ended non-overlap (`POS = 11`, `REF = "C"`, span `[10, 11)` against
     `[11, 25)` and `POS = 26`, `REF = "T"`, span `[25, 26)` against
     `[11, 25)`).
   - Silent chromosome mismatch rejection (`mismatch-no-chr.bed` using `1`/`2`/`MT`
     against `chr1`/`chr2`/`chrM` rejected with exit `2` and 0 output bytes in
     both `keep` and `exclude` modes, and explicitly bypassed under
     `chromMismatchPolicy = "ignore"`).
   - Empty/header-only BED (`empty.bed`), header-only VCF, and malformed VCF
     (`invalid-pos.vcf` with `POS = 0`).
2. Randomized property/invariant tests verifying exact agreement against an
   independent integer coordinate-set oracle across `keep` and `exclude`, exact
   conservation (`count(keep) + count(exclude) == count(variants)`), BED row
   permutation invariance, CRLF normalization, and 1-byte `BufReader` chunk
   invariance.
3. Independent pure-Python reference verifier
   (`validation/vcf-bed-intersect/verify_reference.py`) cross-checking all
   fixtures, mismatch rejection, and seeded randomized trials byte-for-byte
   against standalone `moonwater-vcf-bed-intersect` and
   `moonwater run moonwater.vcf-bed-intersect --input-port regions=... --input-port variants=...`.

## 7. Opt-In Structural Variant & Breakend Extension (`useSvEnd`, ADR-0019 Phase 2D)

- Optional boolean config field `useSvEnd` (default `false`; CLI `--use-sv-end`).
- When `useSvEnd == false` (or omitted): exact frozen `1.0.0` `REF`-span `[POS - 1, POS - 1 + REF.len())` behavior is preserved bit-for-bit.
- When `useSvEnd == true`:
  1. For records carrying a symbolic allele (`<DEL>`, `<DUP>`, `<INV>`, `<CNV>`, etc.) or `INFO/SVTYPE` (excluding pure BND-only records), if `INFO/END` parses as an integer `>= POS`, the local interval expands to exact 0-based half-open `[POS - 1, END)`.
  2. For records carrying VCF 4.x §5.4 bracketed breakend (`BND`) alleles (`t[chr:pos[`, `t]chr:pos]`, `[chr:pos[t`, `]chr:pos]t`, splitting on the last `:` to support colon-containing contigs), both the local breakend `[POS - 1, POS - 1 + REF.len())` on `CHROM` and each parsed mate breakend `[mate_pos - 1, mate_pos)` on `mate_chrom` are evaluated against `regions` (and tracked by `chromMismatchPolicy`). A record overlaps iff any evaluated interval overlaps at least one BED region.


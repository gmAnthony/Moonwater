# Tool Contract: `moonwater.vcf-stats` v0.1.0

- **Tool ID:** `moonwater.vcf-stats`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08)
- **Kind:** `reducer`
- **Domain:** `variants`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-vcfio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crates (`crates/vcf-stats`, `crates/vcfio`)

## 1. Purpose

Compute exact, streaming, integer variant summary statistics over plain-text
VCF 4.x streams, including sample count, genome-wide and per-chromosome record
counts, `PASS` counts, SNP counts with exact transition (`tsCount`) and
transversion (`tvCount`) totals, indel counts, MNP counts, multiallelic site
counts, and `otherCount` (non-variant `.`, symbolic, breakend, spanning
deletion `*`, IUPAC/ambiguous, or `REF == ALT` alleles)—emitted as canonical
UTF-8 JSON with zero floating-point drift.

### When to use
- Auditing variant composition (`snpCount`, `tsCount`, `tvCount`, `indelCount`,
  `mnpCount`, `multiallelicCount`, `otherCount`), `PASS` filtering rates, sample
  counts, and per-chromosome summaries from plain-text VCF 4.x files (sites-only
  or multi-sample).
- Streaming arbitrarily large plain-text VCF files in bounded `O(L_max + C)`
  memory (where `L_max` is maximum line length and `C` is distinct chromosomes).
- Deriving exact downstream ratios such as `Ti/Tv = tsCount / tvCount` and
  `passRate = passCount / recordCount` without cross-target floating-point drift.

### When not to use
- Compressed inputs (`.vcf.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly:
  decompress at the caller/pipeline boundary first (for example via
  `moonwater.gzip-decompress`); `moonwater-vcfio` rejects compressed signatures
  at byte offset 0 with `CompressedInput`.
- Binary BCF files: `moonwater-vcfio` parses plain-text VCF 4.x only.
- Sample-level genotype summaries (allele frequencies, missingness, GQ/DP
  distributions) or variant normalization/left-alignment: `vcf-stats` classifies
  each VCF record and ALT allele deterministically as written.

## 2. Inputs and Outputs

### Input port
- **`variants`**: `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4` — plain-text VCF 4.x
    bytes conforming to `moonwater-vcfio`:
    - Compressed signatures (gzip, bzip2, xz, zstd) rejected at byte offset 0.
    - Empty 0-byte input rejected with `EmptyInput` (a valid VCF requires both
      `##fileformat=VCFv...` and `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO`).
    - First non-empty line must be `##fileformat=VCFv...` (missing ->
      `MissingFileFormat`).
    - Subsequent `##...` meta-information lines accepted until the single column
      header line starting with `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO`
      (optionally followed by `\tFORMAT` and zero or more sample column names;
      missing -> `MissingHeader`, malformed -> `InvalidHeader`).
    - Data body lines are tab-separated with `>= 8` columns matching the header
      column count; blank lines inside the header/data body are rejected with
      `EmptyLine` (a trailing newline at EOF is handled cleanly).
    - `CHROM`, `REF`, `ALT`, and `FILTER` must be non-empty printable ASCII
      without whitespace (`0x21..=0x7E`); `ALT` must not contain empty
      comma-separated tokens; `POS` must be a positive ASCII unsigned `u64`
      (`>= 1`).

### Output port
- **`stats`**: `moonwater.vcf-stats.summary` v1
  - Semantic contract: `semantic.variants.exact-summary-v1` — canonical JSON
    object (UTF-8, lexicographically sorted keys, no insignificant whitespace,
    exact integers only, zero floating-point numbers):

```json
{"chromCount":3,"chromosomes":[{"chrom":"chr1","indelCount":2,"mnpCount":1,"multiallelicCount":1,"otherCount":2,"passCount":4,"recordCount":5,"snpCount":3,"tsCount":2,"tvCount":1},{"chrom":"chr10","indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":3,"passCount":2,"recordCount":3,"snpCount":0,"tsCount":0,"tvCount":0},{"chrom":"chr2","indelCount":0,"mnpCount":0,"multiallelicCount":0,"otherCount":0,"passCount":1,"recordCount":2,"snpCount":2,"tsCount":1,"tvCount":1}],"indelCount":2,"mnpCount":1,"multiallelicCount":1,"otherCount":5,"passCount":7,"recordCount":10,"sampleCount":3,"snpCount":5,"tsCount":3,"tvCount":2}
```

#### Top-level output fields
| Field | Type | Domain | Meaning |
| --- | --- | --- | --- |
| `chromCount` | `integer` (`u64`) | `>= 0` | Number of distinct chromosomes observed in data records. |
| `chromosomes` | `array<object>` | sorted asc by ASCII `chrom` | Per-chromosome exact statistics. |
| `indelCount` | `integer` (`u64`) | `>= 0` | Exact count of ALT alleles classified as INDEL (standard `A/C/G/T` `REF` and `ALT` with `len(REF) != len(ALT)`). |
| `mnpCount` | `integer` (`u64`) | `>= 0` | Exact count of ALT alleles classified as MNP (standard `A/C/G/T` `REF` and `ALT` with `len(REF) == len(ALT) > 1` and case-insensitive `REF != ALT`). |
| `multiallelicCount` | `integer` (`u64`) | `>= 0` | Exact count of records with more than 1 comma-separated ALT allele (`k > 1`). |
| `otherCount` | `integer` (`u64`) | `>= 0` | Exact count of non-variant `.`, symbolic `<...>`, spanning deletion `*`, breakend `[`/`]`, IUPAC/non-ACGT, or `REF == ALT` allele entries. |
| `passCount` | `integer` (`u64`) | `>= 0` | Exact count of records where `FILTER == "PASS"` (exact case-sensitive match). |
| `recordCount` | `integer` (`u64`) | `>= 0` | Total variant data lines parsed. |
| `sampleCount` | `integer` (`u64`) | `>= 0` | Number of sample columns declared after `FORMAT` in the `#CHROM` header (`0` for 8-column sites-only or 9-column `FORMAT`-only VCFs). |
| `snpCount` | `integer` (`u64`) | `>= 0` | Exact count of ALT alleles classified as SNP (`tsCount + tvCount == snpCount`). |
| `tsCount` | `integer` (`u64`) | `>= 0` | Exact count of transition SNP alleles (`A<->G` or `C<->T`, case-insensitive). |
| `tvCount` | `integer` (`u64`) | `>= 0` | Exact count of transversion SNP alleles (`A<->C`, `A<->T`, `G<->C`, `G<->T`, case-insensitive). |

Each object in `chromosomes` contains exact fields in canonical alphabetical key order:
`chrom`, `indelCount`, `mnpCount`, `multiallelicCount`, `otherCount`,
`passCount`, `recordCount`, `snpCount`, `tsCount`, `tvCount`.

### Derived ratios (outside the exact canonical JSON)
To keep canonical JSON 100% **Exact**, floating-point ratios are omitted from
JSON and provided as convenience methods on `VcfStats` and in `--human` CLI output:
- `ti_tv_ratio(&self) -> Option<f64>` (`ts_count as f64 / tv_count as f64`, `None` iff `tv_count == 0`)
- `pass_rate(&self) -> Option<f64>` (`pass_count as f64 / record_count as f64`, `None` iff `record_count == 0`)

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
Accepts strictly the empty JSON object `{}` (no scientific knobs). Any unknown
key, non-object JSON, invalid UTF-8, or trailing bytes are rejected as
`InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-vcfio::Limits` (default `1 MiB`).
- `max_records: usize` — maximum number of variant records processed
  (default `50_000_000` native; `500_000` in browser WASM). Exceeding either
  limit returns a structured limit error (exit code `4`, WASM `STATUS_LIMIT = 4`).

## 4. Exact Algorithm and Classification Rules

1. **Header validation:** Construct `moonwater_vcfio::VcfReader::with_limits`,
   which rejects compressed input and empty input, validates `##fileformat=VCFv...`
   and `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO[\tFORMAT[\t...]]`, and
   records `sample_count`.
2. **Streaming per-record classification (`O(1)` per record):** For each
   `VcfRecord` read into a single reused record buffer:
   - Increment `recordCount` (genome-wide and per-chromosome).
   - If `FILTER == "PASS"` (exact match), increment `passCount`.
   - If `ALT == "."`, increment `otherCount` by `1` (non-variant / reference-only
     site; not counted as SNP, INDEL, MNP, or multiallelic).
   - Otherwise split `ALT` on `,` into `alt_alleles` (`k = alt_alleles.len()`):
     - If `k > 1`, increment `multiallelicCount` by `1`.
     - For each individual `alt` in `alt_alleles`:
       - If `REF` and `alt` are both composed strictly of ASCII `A`/`C`/`G`/`T`
         (case-insensitive):
         - If `REF.len() == 1 && alt.len() == 1 && !REF.eq_ignore_ascii_case(alt)`:
           **SNP** (`snpCount += 1`); increment `tsCount` for `A<->G` or `C<->T`,
           else `tvCount`.
         - Else if `REF.len() != alt.len()`: **INDEL** (`indelCount += 1`).
         - Else if `REF.len() > 1 && !REF.eq_ignore_ascii_case(alt)`: **MNP**
           (`mnpCount += 1`).
         - Else (`REF.eq_ignore_ascii_case(alt)`): **OTHER** (`otherCount += 1`).
       - Else (`.` within multiallelic `ALT`, symbolic `<...>`, spanning deletion
         `*`, breakends `[`/`]`, IUPAC/N bases, etc.): **OTHER** (`otherCount += 1`).
3. **Finalization:** Sort distinct chromosomes ascending by exact ASCII byte
   order (`chrom.as_bytes()`) and serialize exact integer counters with
   JSON-escaped chromosome names.

### Complexity and invariance
- **Time complexity:** `O(B + C log C)` where `B` = total input bytes and `C` =
  number of distinct chromosomes (linear single-pass streaming scan plus sorting
  the `C` distinct chromosome summaries).
- **Space (RAM) complexity:** `O(L_max + C)` where `L_max` = maximum line length
  in bytes and `C` = number of distinct chromosomes (one reused line/record
  buffer plus one fixed-size counter struct per chromosome; bounded by
  `max_line_bytes` and `max_records`). Analytical scaling contract; not a
  measured benchmark.
- **Invariance:** Exact byte-for-byte identical canonical JSON across arbitrary
  data-row permutations, read buffer chunk sizes (including 1-byte `BufReader`),
  CRLF vs LF line endings, native targets, `wasm32-wasip1`, and browser WASM.
- **Comparison policy:** `policy.exact.canonical-json`.

## 5. Error Contract

- **I/O errors** (exit `1`): underlying filesystem or stream I/O failure.
- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`): `VcfIo` parse errors
  (`compressed_input`, `empty_input`, `missing_fileformat`, `missing_header`,
  `invalid_header`, `empty_line`, `too_few_fields`, `column_count_mismatch`,
  `invalid_chrom`, `invalid_pos`, `invalid_ref`, `invalid_alt`,
  `invalid_filter`, `after_error`) with 1-based `line` and 0-based `record`
  indices when applicable.
- **Config errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`, `overflow`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures covering multi-chromosome unsorted multi-sample
   VCF 4.2 (`sample.vcf` with SNPs, transitions, transversions, lowercase bases,
   indels, MNPs, multiallelic sites, spanning deletion `*`, ref-only `.`,
   symbolic `<DEL>`, IUPAC `N`, `REF == ALT`, and `PASS`/`LowQual`/`.` filters),
   header-only VCF (`header-only.vcf` preserving `sampleCount`), and malformed
   inputs (`invalid-missing-header.vcf`, `invalid-pos-zero.vcf`).
2. Randomized property/invariant tests verifying conservation laws
   (`tsCount + tvCount == snpCount`, `snpCount + indelCount + mnpCount + otherCount == totalAltAlleles`,
   per-chromosome sums == genome-wide totals, `passCount <= recordCount`,
   `multiallelicCount <= recordCount`), row-permutation invariance, and 1-byte
   `BufReader` chunk invariance.
3. Independent Python reference verifier (`validation/vcf-stats/verify_reference.py`)
   cross-checking all fixtures and edge cases byte-for-byte against
   `moonwater-vcf-stats` and `moonwater run moonwater.vcf-stats`.

## 7. Opt-In Structural Variant & Breakend Breakdown (`includeSvBreakdown`, ADR-0019 Phase 2D)

- Optional boolean config field `includeSvBreakdown` (default `false`; CLI `--include-sv-breakdown`).
- When `includeSvBreakdown == false` (or omitted): canonical JSON is byte-identical to `1.0.0` with zero additional keys.
- When `includeSvBreakdown == true`: canonical JSON emits two additive lexicographically sorted keys:
  - `bndCount`: exact count of records whose `INFO/SVTYPE == "BND"` or whose `ALT` contains a valid VCF 4.x §5.4 bracketed breakend (`t[chr:pos[`, `t]chr:pos]`, `[chr:pos[t`, `]chr:pos]t`).
  - `svTypeCounts`: exact lexicographically sorted object mapping each observed SV class (from `INFO/SVTYPE`, `"BND"` fallback for bracketed breakends, or base symbolic `<TYPE[:SUBTYPE]>` token) to its exact integer record count.
- Deterministic across single-threaded, multi-threaded (`--threads N`), and `moonwater-stream-v1` push execution.


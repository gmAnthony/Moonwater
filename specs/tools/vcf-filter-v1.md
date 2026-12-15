# Tool Contract: `moonwater.vcf-filter` v0.1.0

- **Tool ID:** `moonwater.vcf-filter`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08, Anthony Miller)
- **Kind:** `transform`
- **Domain:** `variants`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-vcfio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crates (`crates/vcf-filter`, `crates/vcfio`)

## 1. Purpose

Stream-filter plain-text VCF 4.x variant records by exact `FILTER`, biallelic
status, strict site variant type (`all`, `snp`, `indel`, `mnp`, `other`),
arbitrary-precision decimal `QUAL` threshold with explicit missing-`QUAL`
policy, and exact chromosome name, preserving all validated header lines and
emitting matching data rows verbatim in input order so the output composes
directly with downstream `moonwater-vcfio` tools such as `moonwater.vcf-stats`.

### When to use
- Filtering plain-text VCF 4.x files (sites-only or multi-sample) by `PASS`,
  biallelic site status, pure allele class (`snp`, `indel`, `mnp`, `other`),
  exact `QUAL >= minQual`, missing `QUAL` policy, or exact chromosome before
  computing summary statistics or running downstream analyses.
- Composing a two-step Variants QC recipe
  (`moonwater.vcf-filter` → `moonwater.vcf-stats`) in `O(L_max)` streaming data
  memory with zero floating-point drift.

### When not to use
- Compressed inputs (`.vcf.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly:
  decompress at the caller/pipeline boundary first (for example via
  `moonwater.gzip-decompress`); `moonwater-vcfio` rejects compressed signatures
  at byte offset 0 with `CompressedInput`.
- Binary BCF files: `moonwater-vcfio` parses plain-text VCF 4.x only.
- Sample-level genotype filtering (`GT`, `DP`, `GQ`), `INFO`-expression
  filtering, variant left-alignment, or multiallelic site decomposition:
  `vcf-filter` filters records deterministically as written without altering
  row payloads or mutating header metadata.

## 2. Inputs and Outputs

### Input port
- **`variants`**: `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4` — plain-text VCF 4.x
    bytes conforming to `moonwater-vcfio` (`##fileformat=VCFv...` +
    `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO[\tFORMAT[\t...]]`,
    `>= 8` tab-separated columns matching header width, positive 1-based `POS`,
    non-empty printable ASCII `CHROM`/`REF`/`ALT`/`QUAL`/`FILTER`, compressed
    and 0-byte inputs rejected).
  - Additionally, `QUAL` (column 6) on every data record MUST be either `.`
    (missing) or a valid non-negative finite ASCII decimal number matching
    `^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$`. Negative values
    (`-1`, `-0`), leading `+` on the mantissa (`+30`), `NaN`, `Inf`, or
    non-numeric tokens are rejected deterministically with `InvalidQual`
    (exit code `2`, WASM `STATUS_INPUT = 2`), regardless of filter parameters.

### Output port
- **`filtered`**: `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4`
  - Exact plain-text VCF 4.x preserving ALL original `##` meta-information
    lines and the `#CHROM\t...` column header verbatim (normalized to `\n` line
    endings; no extra provenance meta lines are inserted), followed by matching
    data rows verbatim in original input order (normalized to `\n` line
    endings).
  - Header-only inputs, or inputs where all data rows are filtered out, emit
    the validated header (`##...` + `#CHROM\t...`) so the output remains a
    valid `semantic.variants.plain-text-vcf4` stream that composes directly
    into `moonwater.vcf-stats`.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Bounds / Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `passOnly` | `boolean` | `false`, `true` | `false` | When `true`, keep only records where exact `FILTER == "PASS"` (case-sensitive). |
| `biallelicOnly` | `boolean` | `false`, `true` | `false` | When `true`, keep only records with exactly one non-`.` alternate allele (`ALT != "."` and no `,` in `ALT`; monomorphic `ALT == "."` has 0 alternate alleles and is dropped). |
| `variantType` | `enum` | `"all"`, `"snp"`, `"indel"`, `"mnp"`, `"other"` | `"all"` | Strict/pure site filter: when not `"all"`, every comma-separated `ALT` allele in the record must classify into the requested type under `moonwater.vcf-stats` allele classification rules. |
| `minQual` | `integer` | `0..=1_000_000_000` | `0` | Exact arbitrary-precision decimal comparison `QUAL >= minQual` for non-missing `QUAL` values (zero floating-point drift). |
| `missingQualPolicy` | `enum` | `"keep"`, `"drop"` | `"keep"` | Explicit policy when `QUAL == "."`: keep iff `"keep"`, drop iff `"drop"` (completely orthogonal to `minQual`). |
| `chrom` | `string` | `0..=256` chars | `""` | When non-empty, exact case-sensitive match against `CHROM`. Must be printable non-whitespace ASCII (`0x21..=0x7E`) when non-empty. |

Validation rules:
- All 6 fields are required in JSON configuration (`parse_config`). Missing
  fields, unknown keys, duplicate keys, nested objects/arrays, invalid UTF-8,
  or trailing bytes are rejected as `InvalidConfig` (exit code `3`, WASM
  `STATUS_CONFIG = 3`).
- `minQual > 1_000_000_000` or negative/floating-point `minQual` is rejected as
  `InvalidConfig`.
- Non-empty `chrom` longer than `256` bytes or containing whitespace /
  non-printable-ASCII bytes outside `0x21..=0x7E` is rejected as
  `InvalidConfig`.
- Default configuration (`{"biallelicOnly":false,"chrom":"","minQual":0,"missingQualPolicy":"keep","passOnly":false,"variantType":"all"}`)
  is an exact identity pass-through (up to `\r\n` → `\n` normalization and
  leading blank lines before `##fileformat=` stripped by `vcfio`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-vcfio::Limits` (default `1 MiB`).
- `max_records: usize` — maximum number of variant records processed
  (default `50_000_000` native; `500_000` in browser WASM). Exceeding either
  limit returns a structured limit error (exit code `4`, WASM `STATUS_LIMIT = 4`).

## 4. Exact Filtering Semantics and Streaming Complexity

1. **Header validation and emission:** Construct
   `moonwater_vcfio::VcfReader::with_limits`, validating the leading magic,
   `##fileformat=VCFv...`, all `##...` meta-information lines, and the
   `#CHROM\t...` column header. Emit every validated header line verbatim,
   each terminated with `\n`.
2. **Per-record validation and filtering:** For each `VcfRecord` read into a
   single reused record buffer:
   - Parse and validate `QUAL` strictly as `.` (missing) or a non-negative
     finite decimal token (`^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$`).
     If invalid, fail immediately with `Error::InvalidQual` (exit code `2`).
   - Evaluate exact predicates:
     - **QUAL / missingQualPolicy:** If `QUAL == "."`, pass iff
       `missingQualPolicy == "keep"`; otherwise pass iff exact decimal
       `QUAL >= minQual` (compared via exact base-10 magnitude and significant
       digits with zero `f64` rounding, e.g., `29.9999999999999999 < 30` is
       `false`, `30.000 >= 30` is `true`, `3e1 >= 30` is `true`,
       `2.99999e1 < 30` is `false`).
     - **passOnly:** If `passOnly`, require `record.filter == "PASS"`.
     - **biallelicOnly:** If `biallelicOnly`, require
       `record.alt_raw != "." && !record.alt_raw.contains(',')`.
     - **chrom:** If `!config.chrom.is_empty()`, require
       `record.chrom == config.chrom`.
     - **variantType:** If `variantType != "all"`, classify each allele under
       the exact `moonwater.vcf-stats` rules (`A/C/G/T` case-insensitive:
       1-bp substitution = `snp`, unequal length = `indel`, equal length `> 1`
       and `REF != ALT` = `mnp`, else / `.` / `<...>` / `*` / breakend /
       IUPAC / `REF == ALT` = `other`). Keep iff every comma-separated allele
       in `ALT` matches `variantType` (strict/pure site semantics: e.g.,
       `REF=A, ALT=G,AT` is dropped for both `snp` and `indel`; `ALT="."`
       classifies as `other`).
   - If all predicates pass, write the exact raw normalized input line
     (`reader.last_line()`) followed by `\n`.
3. **Flush:** Flush the output writer and return `FilterReport`
   (`records_read`, `records_kept`, `records_dropped`).

### Complexity and invariance
- **Time complexity:** `O(B)` where `B` = total input bytes (single streaming pass).
- **Space (RAM) complexity:** `O(H + L_max)` where `H` = header bytes and
  `L_max` = maximum single line length in bytes (`O(1)` data records in memory
  using one reused line/record buffer bounded by `max_line_bytes`, independent
  of total data size). Analytical scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical output across read buffer chunk
  sizes (including 1-byte `BufReader`), CRLF vs LF line endings, native targets,
  `wasm32-wasip1`, and browser WASM.
- **Comparison policy:** `policy.exact.raw-bytes`.

## 5. Error Contract

- **I/O errors** (exit `1`): underlying filesystem or stream I/O failure.
- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`): `VcfIo` parse errors
  (`compressed_input`, `empty_input`, `missing_fileformat`, `missing_header`,
  `invalid_header`, `empty_line`, `too_few_fields`, `column_count_mismatch`,
  `invalid_chrom`, `invalid_pos`, `invalid_ref`, `invalid_alt`, `invalid_qual`,
  `invalid_filter`, `after_error`) and `InvalidQual` with 1-based `line` and
  0-based `record` indices when applicable.
- **Config errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `too_many_records`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures covering multi-chromosome multi-sample VCF 4.2
   (`sample.vcf` with `PASS`/`LowQual`/`.`, biallelic and multiallelic sites,
   SNPs, indels, MNPs, mixed multiallelic `G,AT`, ref-only `.`, symbolic `<DEL>`,
   IUPAC `N`, `REF == ALT`, and exact decimal `QUAL` boundaries including
   `29.9999999999999999`, `30.000`, `3e1`, `.`), header-only VCF
   (`header-only.vcf`), and malformed inputs (`invalid-qual.vcf`,
   `invalid-missing-header.vcf`).
2. Randomized property/invariant tests verifying
   `records_kept + records_dropped == records_read`, predicate satisfaction on
   every emitted record when re-parsed by `moonwater-vcfio`, idempotence
   (filtering output twice yields identical bytes), CRLF normalization, and
   1-byte `BufReader` chunk invariance.
3. Independent Python reference verifier
   (`validation/vcf-filter/verify_reference.py`) using `decimal.Decimal`
   cross-checking standalone `moonwater-vcf-filter`, `moonwater run moonwater.vcf-filter`,
   the live pipe `moonwater-vcf-filter | moonwater-vcf-stats`, and
   `moonwater run-recipe recipes/vcf-filter-and-stats.json` byte-for-byte.

## 7. Additive Somatic `FORMAT` Extension (ADR-0018 Phase 3)

- Optional config keys `sampleIndex` (`0..=1_000_000`, default `0`), `minVaf` (`""` or decimal in `[0, 1]`, `<= 12` fractional digits), `maxVaf` (`""` or decimal in `[0, 1]`, `<= 12` fractional digits, `minVaf <= maxVaf`), `minAltReads` (`0..=1_000_000_000`, default `0`), and `missingFormatPolicy` (`"drop" | "keep"`, default `"drop"`).
- When `minVaf == ""`, `maxVaf == ""`, and `minAltReads == 0` (defaults), `FORMAT` and sample columns are untouched and frozen `1.0.0` behavior is preserved byte-for-byte (including sites-only VCFs).
- When any somatic filter is active:
  - Fails closed before header emission with `MissingSample` (`missing_sample`, exit `2`) if `sampleIndex >= header.samples.len()`.
  - Evaluates `minAltReads` against `max(alt_ad)` in `FORMAT/AD`, and evaluates `minVaf`/`maxVaf` via exact zero-float base-10 decimal comparison against `FORMAT/AF` with exact `u128` rational fallback to `max(alt_ad) / (ref_ad + sum(alt_ad))` from `FORMAT/AD` when `FORMAT/AF` is absent or `.`.
  - Malformed `FORMAT/AF` or `FORMAT/AD` numeric values fail closed with PHI-safe `InvalidFormatValue` (`invalid_format_value`, exit `2`) without echoing raw sample values.


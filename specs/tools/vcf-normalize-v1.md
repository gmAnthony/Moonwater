# Tool Contract: `moonwater.vcf-normalize` v0.1.0

- **Tool ID:** `moonwater.vcf-normalize`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-10, Anthony Miller)
- **Kind:** `transform`
- **Domain:** `variants`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-vcfio`, `moonwater-seqio` (internal workspace crates; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/vcf-normalize`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`)

## 1. Purpose

Normalize plain-text VCF 4.x variant records (`variants`) against an explicit
plain-text FASTA reference (`reference`) using exact joint parsimony and
left-alignment ([Tan, Abecasis & Kang, 2015](https://doi.org/10.1093/bioinformatics/btv112),
Algorithm 1), while enforcing explicit reference-allele verification
(`refMismatchPolicy`) and a guardrail against silent chromosome-naming
mismatches (`chromMismatchPolicy`).

### When to use
- Canonicalizing indel and MNP representations in plain-text VCF 4.x files so
  equivalent variants across callers share a unique `(CHROM, POS, REF, ALT)`
  representation before downstream comparison, filtering, or intersection.
- Verifying every VCF `REF` allele against the actual reference FASTA sequence
  (`refMismatchPolicy = "reject"`, default) or explicitly dropping mismatched
  records (`refMismatchPolicy = "skip"`, matching `bcftools norm -c x`).
- Catching silent contig-naming mismatches (`chr1` vs `1`, `chrX` vs `X`,
  `chrM` vs `MT`/`M`) with exit code `2` and 0 bytes leaked to stdout
  (`chromMismatchPolicy = "reject"`, default).
- Copying `crates/vcf-normalize/src/lib.rs` directly into a Rust project as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.vcf.gz`, BGZF, `.fa.gz`, `.bz2`, `.xz`, `.zst`) directly:
  decompress at the caller/pipeline boundary first (for example via
  `moonwater.gzip-decompress`); both `moonwater-vcfio` and `moonwater-seqio`
  reject compressed signatures at byte offset 0 with `CompressedInput`.
- Multiallelic site splitting/joining (`bcftools norm -m -/+`), duplicate
  record deduplication (`bcftools norm -d`), or reference-allele overwriting
  (`bcftools norm -c s`): `vcf-normalize` v0.1.0 performs pure per-record joint
  parsimony and left-alignment without splitting/merging lines or mutating
  `INFO`, `FORMAT`, or genotype columns.
- Symbolic structural variant coordinate recalculation (`<DEL>`, `<DUP>`,
  breakends): records containing any non-nucleotide `ALT` allele are verified
  against `reference` and passed through untouched so `INFO/END` and SV
  annotations are never silently invalidated.

## 2. Inputs and Outputs

### Input ports
Canonical `moonwater-abi-v2` ascending UTF-8 port order: `"reference"`, `"variants"`.

- **`reference`** (required): `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta` — plain-text FASTA
    reference genome parsed strictly via `moonwater-seqio::FastaReader`.
  - Contig name is extracted as the first ASCII-whitespace-delimited token of
    each FASTA header line (`>` stripped) and must be non-empty printable ASCII
    (`0x21..=0x7E`).
  - All reference sequence bases are ASCII-uppercased upon loading.
  - Empty reference files (0 contigs) are rejected with `empty_reference`
    (`EXIT_INPUT = 2`).
  - Duplicate contig names are rejected with `duplicate_chrom`
    (`EXIT_INPUT = 2`).
  - Compressed inputs, `;` comments, non-printable sequence bytes, and missing
    headers are rejected via `moonwater-seqio` (`EXIT_INPUT = 2`).
- **`variants`** (required): `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4` — plain-text VCF 4.x
    stream conforming to `moonwater-vcfio` (`##fileformat=VCFv...` +
    `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO[\tFORMAT[\t...]]`,
    `>= 8` tab-separated columns matching header width, positive 1-based `POS`,
    non-empty printable ASCII `CHROM`/`REF`/`ALT`/`QUAL`/`FILTER`, compressed
    and 0-byte inputs rejected).

### Output port
- **`normalized`** (required): `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4`
  - Comparison policy: `policy.exact.raw-bytes`
  - Validated VCF 4.x header lines (`##...` and `#CHROM\t...`) are emitted
    verbatim (normalized to `\n` line endings; no extra tool meta-headers are
    inserted).
  - Data records are emitted in exact input order with normalized `POS`, `REF`,
    and `ALT`; columns `CHROM`, `ID`, `QUAL`, `FILTER`, `INFO`, `FORMAT`, and
    all sample columns are preserved byte-for-byte verbatim.
  - Header-only VCF inputs (or runs where all records are dropped under
    `refMismatchPolicy = "skip"`) emit the validated header so the output
    remains a valid `semantic.variants.plain-text-vcf4` stream.
  - On `ChromNamingMismatch` rejection (or any failure on the first data
    record), **0 bytes** are written to the output writer.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `refMismatchPolicy` | `enum` (`string`) | `"reject" \| "skip"` | `"reject"` | Policy when a VCF record's uppercase `REF` does not match `reference[CHROM][POS-1 .. POS-1+REF.len()]`. `"reject"` fails closed (exit `2`, matching `bcftools norm -c e`); `"skip"` drops the record cleanly and continues (matching `bcftools norm -c x`). |
| `chromMismatchPolicy` | `enum` (`string`) | `"reject" \| "ignore"` | `"reject"` | Guardrail against silent chromosome-naming mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`). |

Validation rules:
- Must be a valid UTF-8 JSON object containing both `"refMismatchPolicy"` and
  `"chromMismatchPolicy"` with exact allowed string values.
- Missing keys, unknown keys, duplicate keys, non-string values, unknown enum
  values, non-object JSON, invalid UTF-8, or trailing bytes are rejected as
  `InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-vcfio::Limits` (default
  `1 MiB` native and browser WASM).
- `max_record_bytes: usize` — forwarded to `moonwater-seqio::ReaderLimits` for
  any single FASTA contig record (default `1 GiB` native; `16 MiB` browser WASM).
- `max_reference_bytes: usize` — maximum cumulative sequence bytes across all
  FASTA contigs loaded into RAM (default `4 GiB` on 64-bit native / `1 GiB` on
  32-bit native; `16 MiB` browser WASM).
- `max_records: usize` — maximum records permitted independently per input
  stream (`reference` contigs and `variants` records; default `50_000_000`
  native; `500_000` browser WASM).
- Exceeding any limit returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`) rather than silently truncating or OOMing.
- **`--reference-fai <PATH>` (ADR-0017 Pillar 5, execution setting):** Optional
  SAMtools `.fai` index enabling `O(window)` (~64 KiB) GRCh38-safe reference
  loading via `normalize_vcf_indexed`. Strictly an execution setting
  (Constitution Articles 4 & 5): produces 100% bit-for-bit identical normalized
  VCF bytes, errors, and ADR-0008 receipts as full-reference execution.

## 4. Exact Normalization Semantics (Tan, Abecasis & Kang 2015, Algorithm 1)

### Step 1: Contig lookup and silent chromosome-naming mismatch guardrail
Define deterministic canonical contig normalization `normalize_chrom(s)`:
1. ASCII-lowercase `s`.
2. If the lowercased string starts with `"chr"` and has length `> 3`, strip the
   leading `"chr"`.
3. If the resulting string is `"mt"`, replace it with `"m"` (so `"chrM"`,
   `"M"`, `"MT"`, and `"chrMT"` all normalize to `"m"`).

For each VCF record at 1-based line `line` and 0-based record index `record`:
1. Look up `CHROM` by exact byte equality in `reference`.
2. If absent:
   - If `chromMismatchPolicy == "reject"` AND no previous VCF record matched a
     contig in `reference` AND `normalize_chrom(CHROM)` matches at least one
     contig in `reference`, fail closed with `Error::ChromNamingMismatch`
     (selecting the lexicographically smallest matching reference contig name),
     exit code `2`, kind `"chrom_naming_mismatch"`, and **0 stdout bytes**.
   - Otherwise fail closed with `Error::UnknownChrom` (exit code `2`, kind
     `"unknown_chrom"`, `port = "variants"`, `line`, `record`).

### Step 2: Bounds and `REF` verification
Let `pos = POS >= 1` (`u64`), `start0 = pos - 1`, `ref_len = REF.len() as u64`,
and `end0 = start0.checked_add(ref_len)` (arithmetic overflow fails with
`Error::Overflow`, exit code `4`).
1. If `end0 > reference[CHROM].len() as u64`, fail closed with
   `Error::CoordinateOutOfBounds` (exit code `2`, kind
   `"coordinate_out_of_bounds"`, `port = "variants"`, `line`, `record`).
2. Compare `REF` (ASCII-uppercased) byte-for-byte against
   `reference[CHROM][start0 .. end0]`.
3. On any base mismatch:
   - If `refMismatchPolicy == "reject"`, fail closed with `Error::RefMismatch`
     (exit code `2`, kind `"ref_mismatch"`, `port = "variants"`, `line`,
     `record`). The diagnostic message is PHI-safe: it reports `CHROM`, `POS`,
     `REF` length, and first mismatch offset without echoing raw allele
     sequences.
   - If `refMismatchPolicy == "skip"`, drop the record and continue to the next
     VCF record.

### Step 3: Allele classification and pass-through rules
An allele token is a **nucleotide allele** iff it is non-empty and every byte
is ASCII `A`, `C`, `G`, `T`, `N` (case-insensitive).

- If `ALT == "."` (no alternate alleles), OR `REF` is not a nucleotide allele,
  OR **any** comma-separated `ALT` allele is not a nucleotide allele (for
  example spanning deletion `*`, symbolic `<DEL>`/`<DUP>`/`<INS>`, or breakend
  containing `[` or `]`): emit the validated VCF record **untouched** (verbatim
  line with `\n`).
- Otherwise let `alleles = [REF.to_ascii_uppercase(), ALT_1.to_ascii_uppercase(), ..., ALT_k.to_ascii_uppercase()]`.
- If all alleles in `alleles` are identical (`alleles[i] == alleles[0]` for all
  `i >= 1`, e.g., degenerate `AAA -> AAA`), no difference exists to anchor
  left-alignment; emit the record **untouched** rather than sliding to
  `POS = 1`.

### Step 4: Joint parsimony and left-alignment loop
When all alleles are nucleotide alleles and not all identical:

1. **Right-trim and left-align loop:**
   While every allele in `alleles` ends with the same rightmost byte `c`:
   - Pop `c` from the right end of every allele.
   - If **any** allele is now empty:
     - If `pos == 1` (contig start boundary): cannot extend left past position
       1; push `c` back onto the right end of every allele and stop this loop.
     - Else (`pos > 1`): decrement `pos -= 1`, fetch
       `b = reference[CHROM][(pos - 1) as usize]`, and prepend `b` to the left
       end of every allele.
2. **Left-trim loop:**
   While every allele in `alleles` has length `>= 2` AND every allele starts
   with the same leftmost byte:
   - Remove the first byte from every allele and increment `pos += 1`.
3. Emit the record with updated `pos`, `alleles[0]` as `REF`, and
   `alleles[1..].join(",")` as `ALT`, preserving `CHROM`, `ID`, `QUAL`,
   `FILTER`, `INFO`, `FORMAT`, and all sample columns verbatim.

### Observed agreement and documented divergences vs `bcftools norm 1.19`
Cross-checked live against `bcftools 1.19` (`bcftools norm -f <ref.fa> -c e`
and `-c x`):

- **Exact agreement:**
  - All pure-nucleotide sites: SNPs, left/right-padded MNPs, insertions,
    deletions, homopolymer and tandem-repeat left-alignment, `POS == 1` contig
    start boundaries, multiallelic nucleotide sites, and lowercase `REF`/`ALT`
    uppercasing.
  - Spanning deletion `*` (both alone and in multiallelic sites like `A,*`) and
    single breakends (`C[chr2:5[`), which both tools pass through untouched.
  - `REF` mismatch policies: `refMismatchPolicy = "reject"` matches `-c e` and
    `refMismatchPolicy = "skip"` matches `-c x`.
- **Documented deliberate divergences from `bcftools norm 1.19`:**
  1. **Symbolic `<...>` alleles (`<DEL>`, `A,<DEL>`):** `bcftools norm 1.19`
     trims `REF` (and shifts `POS`) even when `<DEL>` is present.
     `moonwater.vcf-normalize` passes any record containing a non-nucleotide
     `ALT` through untouched (after verifying `REF`) so symbolic SV `POS` /
     `INFO/END` coordinates are never silently altered.
  2. **Monomorphic `.` ALT (`AA -> .`):** `bcftools norm 1.19` trims multi-base
     `REF` to 1 base; `moonwater.vcf-normalize` passes `ALT == "."` records
     through untouched (after verifying `REF`).
  3. **Multiallelic breakends (`AA -> A,A[chr2:5[`):** `bcftools norm 1.19`
     aborts with `Non-ACGTN alternate allele`; `moonwater.vcf-normalize` passes
     the record through untouched (after verifying `REF`).
  4. **All-identical alleles (`AAA -> AAA`):** `bcftools norm -c e` aborts with
     `Duplicate alleles` while `-c w` passes through untouched;
     `moonwater.vcf-normalize` passes through untouched.
  5. **Lowercase unchanged alleles:** `bcftools norm 1.19` uppercases alleles
     when a record is trimmed/shifted but preserves lowercase on records that
     require 0 edits; `moonwater.vcf-normalize` canonically ASCII-uppercases
     `REF` and `ALT` on all pure-nucleotide records.
  6. **Headers and record ordering:** `bcftools norm` appends
     `##bcftools_normVersion` / `##bcftools_normCommand` headers and buffers
     records in a realignment window (`-w`); `moonwater.vcf-normalize` preserves
     headers verbatim and streams records in exact input order.
  7. **Silent contig-naming mismatch guardrail:** `moonwater.vcf-normalize`
     distinguishes `chr1`-vs-`1` / `chrM`-vs-`MT` naming mismatches
     (`chrom_naming_mismatch`, 0 stdout bytes) from genuinely missing contigs
     (`unknown_chrom`).

### Complexity and invariance
- **Time complexity:** `O(B_ref + B_v + S_shift)` where `B_ref` = reference
  FASTA bytes, `B_v` = VCF input bytes, and `S_shift` = total left-alignment
  steps summed across all allele copies (each step is `O(1)` via `VecDeque`).
- **Space (RAM) complexity:** `O(B_ref + H + L_max)` where `B_ref` = loaded
  reference FASTA sequence bytes, `H` = VCF header bytes, and `L_max` = maximum
  VCF line length (`O(1)` VCF data records resident in memory at a time).
  Analytical scaling contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte identical VCF output across FASTA line
  wrapping widths, read buffer chunk sizes (including 1-byte `BufReader`), CRLF
  vs LF line endings, native targets, `wasm32-wasip1`, and browser WASM
  (`moonwater-abi-v2`).

## 5. Error Contract

- **I/O errors** (exit `1`): Output write/flush or underlying stream I/O errors.
- **Input errors** (exit `2`, WASM `STATUS_INPUT = 2`):
  - `ChromNamingMismatch` (`kind = "chrom_naming_mismatch"`): 0 exact contig
    matches while a canonical normalized contig matches `reference` under
    `chromMismatchPolicy = "reject"` (0 bytes written).
  - `UnknownChrom` (`kind = "unknown_chrom"`, `port = "variants"`): VCF `CHROM`
    absent from `reference`.
  - `CoordinateOutOfBounds` (`kind = "coordinate_out_of_bounds"`,
    `port = "variants"`): `(POS - 1) + REF.len() > reference[CHROM].len()`.
  - `RefMismatch` (`kind = "ref_mismatch"`, `port = "variants"`): uppercase
    `REF` does not match `reference` under `refMismatchPolicy = "reject"`.
  - `EmptyReference` (`kind = "empty_reference"`, `port = "reference"`): FASTA
    reference contains 0 contigs.
  - `InvalidRefChrom` (`kind = "invalid_chrom"`, `port = "reference"`): empty
    or non-printable ASCII FASTA contig name.
  - `DuplicateChrom` (`kind = "duplicate_chrom"`, `port = "reference"`):
    duplicate contig name in `reference`.
  - `SeqIo` parse errors on port `reference` (`compressed_input`,
    `missing_header`, `comment_line`, `invalid_sequence_byte`, `after_error`).
  - `VcfIo` parse errors on port `variants` (`compressed_input`, `empty_input`,
    `missing_fileformat`, `missing_header`, `invalid_header`, `empty_line`,
    `too_few_fields`, `column_count_mismatch`, `invalid_chrom`, `invalid_pos`,
    `invalid_ref`, `invalid_alt`, `invalid_qual`, `invalid_filter`,
    `after_error`).
- **Config / ABI errors** (exit `3`, WASM `STATUS_CONFIG = 3`): `InvalidConfig`
  or invalid/missing/duplicate/unknown `moonwater-abi-v2` input ports.
- **Limit errors** (exit `4`, WASM `STATUS_LIMIT = 4`): `line_too_long`,
  `record_too_large`, `reference_too_large`, `too_many_records`, `overflow`.

## 6. Reference Oracle and Validation Plan

1. Hand-derived exact fixtures (`crates/vcf-normalize/fixtures/`) covering:
   - SNPs, right-padded indels, left-padded MNPs/indels, homopolymer repeat
     left-alignment, `POS == 1` contig-start boundaries, multiallelic joint
     normalization, lowercase allele uppercasing, and non-nucleotide
     pass-through (`*`, `<DEL>`, `.`, breakends).
   - `REF` mismatch fail-closed rejection (`refMismatchPolicy = "reject"`) and
     skip mode (`refMismatchPolicy = "skip"`).
   - Silent chromosome-naming mismatch (`chr1` vs `1` -> `chrom_naming_mismatch`
     with 0 stdout bytes) and `CoordinateOutOfBounds`.
2. Unit and property tests (`crates/vcf-normalize/tests/normalize.rs`) verifying
   idempotency (`normalize(normalize(vcf)) == normalize(vcf)`), haplotype
   preservation (applying `REF -> ALT` to the reference before and after
   normalization produces the exact same mutated contig sequence!), FASTA line
   wrapping invariance, CRLF invariance, 1-byte `BufReader` chunk invariance,
   limit enforcement, and PHI-safe error diagnostics.
3. Independent pure-Python Tan et al. oracle AND live `bcftools norm` (`1.19`)
   differential verifier (`validation/vcf-normalize/verify_reference.py`)
   cross-checking standalone `moonwater-vcf-normalize`, unified
   `moonwater run moonwater.vcf-normalize`, and `bcftools norm -c e` / `-c x`
   across all fixtures and seeded randomized repeat/homopolymer stress trials.

# Tool Contract: `moonwater.vcf-concordance` v0.1.0

- **Tool ID:** `moonwater.vcf-concordance`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-10, Anthony Miller)
- **Kind:** `reducer`
- **Domain:** `variants`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees)) — exact integer counts (`u64`) and deterministic 6-decimal-place fixed-precision rational formatting via exact `u128` round-half-to-even arithmetic (zero IEEE-754 floating-point drift across native, WebAssembly, and Python).
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-vcfio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/vcf-concordance`)
- **WASM ABI:** `moonwater-abi-v2` (`specs/types/moonwater-abi-v2.md`) and `moonwater-stream-v1` (`specs/types/moonwater-stream-v1.md`, port order `["truth", "query"]`)

## 1. Purpose

Compute exact site-level or exact-allele-level variant concordance (true positives,
false positives, false negatives, precision, recall, F1, per-chromosome breakdown,
and optional single-sample genotype concordance) between two plain-text VCF 4.x
callsets (`truth` and `query`), with explicit `PASS` filtering, optional phasing
sensitivity, and a fail-closed guardrail against silent chromosome-naming
mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`).

### Explicit Scope & Non-Goals (Constitution Article 2)

- **`moonwater.vcf-concordance` is NOT a haplotype-graph benchmarking engine**
  (such as `hap.py` / `rtg vcfeval`). It compares normalized variant keys
  directly by exact `(CHROM, POS, REF, ALT)` tuples (`exact_allele`) or by
  exact `(CHROM, POS)` coordinates (`site_pos`) without reconstructing local
  haplotypes or reconciling complex multi-variant representations.
- **Normalize inputs first:** Before comparing indels or padded alleles across
  variant callers, normalize both VCFs against the same reference FASTA using
  `moonwater.vcf-normalize`.
- **Whole-workflow / clinical validation:** `scientificValidation` is
  `"not-provided"`. Component conformance verifies exact agreement with this
  written contract and the independent Python oracle on synthetic fixtures;
  clinical or biological benchmarking validation always belongs to the
  laboratory or study.

### When to use
- Auditing exact variant-set overlap (`TP`, `FP`, `FN`, `precision`, `recall`,
  `f1`, per-chromosome `byChrom`) between two normalized plain-text VCF 4.x
  files in native Rust, unified CLI, Python, or offline browser WebAssembly.
- Measuring single-sample genotype concordance (diploid `hom_ref`/`het`/`hom_alt`
  and multiallelic/haploid/polyploid `other` states in `exact_allele` mode, or
  resolved allele-base multisets / phased tuples in `site_pos` mode), with
  optional phase sensitivity (`phaseSensitive: true`).
- Catching silent contig-naming mismatches (`chr1` vs `1`, `chrM` vs `MT`) at
  the boundary before they silently report `TP = 0` (`chromMismatchPolicy = "reject"`,
  default).
- Copying `crates/vcf-concordance/src/lib.rs` directly into a Rust project as
  a zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- Compressed inputs (`.vcf.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly:
  decompress at the pipeline boundary first (for example via
  `moonwater.gzip-decompress`); `moonwater-vcfio` rejects compressed signatures
  at byte offset 0 with `CompressedInput`.
- Binary BCF files, gVCF reference blocks requiring genomic interval merging,
  or complex multi-variant haplotype equivalence benchmarking (`hap.py` /
  `rtg vcfeval`).
- Unnormalized indels from disparate variant callers (run
  `moonwater.vcf-normalize` first).

## 2. Inputs and Outputs

### Input ports
Canonical `moonwater-abi-v2` ascending UTF-8 port order: `"query"`, `"truth"`.

- **`query`** (required): `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4` — plain-text VCF 4.x
    evaluation / test callset parsed strictly via `moonwater-vcfio`.
- **`truth`** (required): `bytes` v1
  - Semantic contract: `semantic.variants.plain-text-vcf4` — plain-text VCF 4.x
    baseline / truth callset parsed strictly via `moonwater-vcfio`.

Both streams enforce `moonwater-vcfio` validation:
- Compressed container signatures (gzip, bzip2, xz, zstd) rejected at byte 0.
- 0-byte input rejected (`empty_input`).
- First non-empty line must declare `##fileformat=VCFv...`.
- Mandatory `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO[\tFORMAT[\t...]]` header.
- Every data record must match the header column width (`>= 8`), have positive
  1-based `POS >= 1`, and have non-empty printable ASCII `CHROM`/`REF`/`ALT`/`QUAL`/`FILTER`.

### Output port
- **`report`** (required): `moonwater.vcf-concordance.report` v1
  - Semantic contract: `semantic.variants.concordance-report-v1`
  - Media type: `application/json`
  - Comparison policy: `policy.exact.raw-bytes`
  - Canonical single-line UTF-8 JSON object with lexicographically sorted keys,
    no insignificant whitespace, and a trailing `\n` newline.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `matchMode` | `enum` (`string`) | `"exact_allele" \| "site_pos"` | `"exact_allele"` | Variant key definition: distinct `(CHROM, POS, REF_upper, ALT_upper)` alleles (`"exact_allele"`) or distinct `(CHROM, POS)` coordinates (`"site_pos"`). |
| `passOnly` | `boolean` | `true \| false` | `false` | When `true`, ignore records whose `FILTER` is not exact `"PASS"` in both `truth` and `query`. |
| `compareGenotypes` | `boolean` | `true \| false` | `true` | When `true`, compare genotypes for matched keys at `sampleIndex` and emit `genotypeStats`; when `false`, emit `"genotypeStats":null` and allow sites-only VCFs. |
| `sampleIndex` | `integer` (`u64`) | `0..=1000000` (schema) / any `u64` (core) | `0` | 0-based index into sample columns (after `FORMAT`). Used only when `compareGenotypes == true`. |
| `phaseSensitive` | `boolean` | `true \| false` | `false` | When `true`, concordant genotypes require identical phasing separators (`\|` vs `/`) and exact allele order; `/` unphased never matches `\|` phased. |
| `chromMismatchPolicy` | `enum` (`string`) | `"reject" \| "ignore"` | `"reject"` | Guardrail against silent chromosome-naming mismatches (`chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`/`M`). |
| `assumeSorted` | `boolean` | `true \| false` | `false` | Opt-in coordinate-sorted streaming mode: requires both `truth` and `query` to be sorted in non-decreasing ASCII byte `(CHROM, POS)` order across all parsed data records; runs an `O(L_max + K_pos + C)` two-cursor merge-join with byte-for-byte identical output and fails closed with `unsorted_input` on out-of-order records. |

Validation rules:
- Must be a valid UTF-8 JSON object.
- Omitted fields take their declared defaults above.
- Unknown keys, duplicate keys, wrong JSON types, negative or non-integer
  `sampleIndex`, unknown enum values, non-object JSON, invalid UTF-8, or
  trailing bytes are rejected as `InvalidConfig` (exit code `3`, WASM
  `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — forwarded to `moonwater-vcfio::Limits` independently
  for both `truth` and `query` (default `1 MiB` native and browser WASM).
- `max_records: usize` — maximum number of VCF data records permitted per input
  port (`truth` and `query` enforced independently; default `50_000_000` native;
  `500_000` in browser WASM).
- Exceeding either limit returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`) with explicit port attribution (`"truth"` or `"query"`).

## 4. Exact Variant Set & Genotype Semantics

### 4.1 Record inclusion
For each VCF record read from `truth` or `query`:
1. If `passOnly == true` and `record.filter != "PASS"`, skip the record.
2. Inspect comma-separated tokens of `record.alt_raw`:
   - Tokens equal to `"."` represent no alternate allele and are excluded from
     variant-set matching.
   - Records where all `ALT` tokens are `"."` (for example `ALT == "."`) produce
     0 variant keys.

### 4.2 Variant key extraction and deduplication
- **`matchMode == "exact_allele"`**:
  - Each non-`.` allele `alt_i` at 1-based allele index `a_idx` (`1..=k`) in
    `record.alt_raw.split(',')` yields key
    `(record.chrom, record.pos, record.ref_allele.to_ascii_uppercase(), alt_i.to_ascii_uppercase())`.
  - Multiallelic record `chr1 100 . A C,G` produces two distinct keys:
    `("chr1", 100, "A", "C")` (`a_idx = 1`) and `("chr1", 100, "A", "G")`
    (`a_idx = 2`).
- **`matchMode == "site_pos"`**:
  - Any included record (containing at least one non-`.` `ALT` allele) yields
    key `(record.chrom, record.pos)`.
- **Duplicate key tie-breaking within a single VCF**:
  - Each input forms a mathematical set of distinct keys. If the same key
    appears more than once within `truth` (or within `query`), the **first
    occurrence** is retained (including its extracted genotype) and subsequent
    duplicates within that same VCF do not inflate counts or overwrite the
    first genotype.

### 4.3 Sample availability check (`compareGenotypes == true`)
- When `compareGenotypes == true`, both `truth` and `query` must declare
  strictly more than `sampleIndex` sample columns in their `#CHROM` header
  (`header.sample_count as u64 > sampleIndex`).
- If `truth` fails this check, execution fails closed with exit code `2`,
  `kind: "missing_sample"`, `port: "truth"`.
- Otherwise, if `query` fails this check, execution fails closed with exit code
  `2`, `kind: "missing_sample"`, `port: "query"`.
- When `compareGenotypes == false`, sites-only (8-column) and `FORMAT`-only
  (9-column) VCFs are accepted and `sampleIndex` is ignored.

### 4.4 Genotype (`GT`) extraction and classification
For an included record when `compareGenotypes == true`:
1. Locate the 0-based `FORMAT` column (column index `8`) and target sample
   column (column index `9 + sampleIndex`).
2. Split `FORMAT` on `:` and find the first index `gt_idx` whose subfield equals
   `"GT"`. If `"GT"` is absent, classify as `Missing`.
3. Split the target sample column on `:` and take subfield `gt_idx`. If absent,
   empty, or `"."`, classify as `Missing`.
4. Split the `GT` token on phasing separators `/` and `|`, recording both the
   ordered allele tokens and the ordered separator characters (`'/'` or `'|'`).
   - If any allele token is empty, equals `"."`, or fails to parse as an ASCII
     unsigned base-10 integer (`usize`), classify as `Missing`.

#### In `matchMode == "exact_allele"` (for 1-based allele index `a_idx`):
Map each parsed integer allele index `idx` to a role relative to `a_idx`:
- `0` -> `Ref`
- `idx == a_idx` -> `TargetAlt`
- any other integer -> `OtherAlt`

- When **`phaseSensitive == false`**:
  - Diploid (`2` alleles `(r1, r2)`):
    - `(Ref, Ref)` -> `HomRef` (`0/0`, `0|0`)
    - `(Ref, TargetAlt)` or `(TargetAlt, Ref)` -> `Het` (`0/1`, `1/0`, `0|1`, `1|0`)
    - `(TargetAlt, TargetAlt)` -> `HomAlt` (`1/1`, `1|1`)
    - all other diploid combinations (e.g. `1/2`, `0/2`, `2/2`) -> `Other`
  - Haploid (`1` allele) or polyploid (`>= 3` alleles) -> `Other`.
  - Two non-missing genotypes are concordant iff they map to the same class.
- When **`phaseSensitive == true`**:
  - Preserve the exact ordered separator sequence and ordered allele-role
    sequence `(seps, roles)`.
  - Two non-missing genotypes are concordant iff both `seps` and `roles` are
    identical. For diploid calls, `0|1 != 1|0`, `0/1 != 0|1`, `0/0 != 0|0`, and
    `0|1 == 0|1`.

#### In `matchMode == "site_pos"`:
Resolve each parsed integer allele index `idx` to its uppercase allele string:
- `0` -> `REF_upper`
- `1..=alts.len()` where `alts[idx - 1] != "."` -> `alts[idx - 1].to_ascii_uppercase()`
- Otherwise (out-of-range allele index or `"."` allele) -> classify the entire
  `GT` as `Missing`.

- When **`phaseSensitive == false`**:
  - Sort the resolved allele strings lexicographically ascending (canonical
    allele multiset, e.g. `0/1` and `1/0` for `REF=A, ALT=G` both represent
    `["A", "G"]`, and match `0/2` when `REF=A, ALT=C,G`).
  - Two non-missing genotypes are concordant iff their sorted allele multisets
    are equal.
- When **`phaseSensitive == true`**:
  - Preserve the exact ordered separator sequence and ordered resolved allele
    sequence `(seps, alleles)`.
  - Two non-missing genotypes are concordant iff both `seps` and `alleles` are
    identical.

### 4.5 Silent chromosome-naming mismatch guardrail (`chromMismatchPolicy`)
Canonical contig normalization `normalize_chrom(chrom)`:
1. ASCII-lowercase `chrom`.
2. If length `> 3` and starts with `"chr"`, strip leading `"chr"`.
3. If the result is `"mt"`, map to `"m"`.

Under `chromMismatchPolicy == "reject"` (default):
- Let $C_T$ and $C_Q$ be the sets of exact chromosomes among included variants in
  `truth` and `query`.
- If $C_T \neq \emptyset$, $C_Q \neq \emptyset$, $C_T \cap C_Q = \emptyset$, and
  there exists $(c_t, c_q) \in C_T \times C_Q$ with
  `normalize_chrom(c_t) == normalize_chrom(c_q)`:
  - Fail closed with exit code `2`, `kind: "chrom_naming_mismatch"`, reporting
    the lexicographically smallest matching `(truth_chrom, query_chrom)` pair
    and emitting 0 stdout bytes.

Under `chromMismatchPolicy == "ignore"`:
- Bypass the guardrail and compare strictly on exact case-sensitive chromosome
  names.

### 4.6 Coordinate-sorted streaming mode (`assumeSorted == true`)
When `assumeSorted == true` (opt-in; default `false`):
- **Monotonic sort-order requirement:** Both `truth` and `query` must be sorted
  in non-decreasing `(CHROM_ascii_bytes, POS)` order across **all** parsed data
  records (checked on every record as it is read, prior to `passOnly` and
  `ALT == "."` filtering).
- **Fail-closed rejection:** If any record has
  `(rec.chrom.as_bytes(), rec.pos) < (prev_chrom.as_bytes(), prev_pos)`,
  execution fails closed immediately with exit code `2` (WASM
  `STATUS_INPUT = 2`), `kind: "unsorted_input"`, reporting the PHI-safe
  `port` (`"truth"` or `"query"`), 1-based `line`, 0-based `record`,
  `prev_chrom`, `prev_pos`, `chrom`, and `pos` (never sequences, alleles, or
  sample identifiers).
- **Exact output equivalence:** For any pair of sorted VCFs, the canonical JSON
  output under `assumeSorted == true` is **100% byte-for-byte identical** to
  `assumeSorted == false` across all `matchMode`, `passOnly`,
  `compareGenotypes`, `sampleIndex`, `phaseSensitive`, duplicate-key
  tie-breaking (§4.2), and `chromMismatchPolicy` (§4.5) combinations.
- **Sample availability order:** Identical to §4.3 (`truth` checked first, then
  `query`, right after headers are validated).

## 5. Exact Output Schema & Conservation Laws

Let $T$ be the set of distinct included variant keys in `truth` and $Q$ in `query`.

- `truePositives` ($TP$) = $|T \cap Q|$
- `falsePositives` ($FP$) = $|Q \setminus T|$
- `falseNegatives` ($FN$) = $|T \setminus Q|$
- `truthCount` = $|T| = TP + FN$
- `queryCount` = $|Q| = TP + FP$
- `byChrom`: array of `{ "chrom", "falseNegatives", "falsePositives", "truePositives" }`
  sorted ascending by exact ASCII byte order of `"chrom"` for every chromosome
  with $TP_c + FP_c + FN_c > 0$.
  - Conservation: $\sum_c TP_c = TP$, $\sum_c FP_c = FP$, $\sum_c FN_c = FN$.
- Fixed-precision rational formatting `format_rate(num, den)`:
  - If `den == 0`: emit JSON `null`.
  - If `den > 0` (`0 <= num <= den`): compute exact `u128` quotient and remainder
    of `(num * 1_000_000) / den`, apply round-half-to-even (`2 * rem > den`, or
    `2 * rem == den && q % 2 == 1`), and emit `{whole}.{frac:06}` (e.g.
    `0.000000`, `0.666667`, `0.750000`, `1.000000`).
  - `precision = format_rate(TP, TP + FP)`
  - `recall = format_rate(TP, TP + FN)`
  - `f1 = format_rate(2 * TP, 2 * TP + FP + FN)`
- `genotypeStats`:
  - `null` when `compareGenotypes == false`.
  - Otherwise:
    - `concordant`: matched keys where both sides have non-missing equal GT.
    - `discordant`: matched keys where both sides have non-missing unequal GT.
    - `compared = concordant + discordant`.
    - `missing`: matched keys where at least one side has `Missing` GT.
    - Conservation: `compared + missing == truePositives`.
    - `concordanceRate = format_rate(concordant, compared)`.

Canonical top-level JSON key order:
`byChrom`, `f1`, `falseNegatives`, `falsePositives`, `genotypeStats`,
`matchMode`, `precision`, `queryCount`, `recall`, `truePositives`, `truthCount`.

## 6. Complexity

- **Time:** `O(B_t + B_q + (K_t + K_q) + C log C)` expected (`O(1)` hash-table
  operations per key plus `O(C log C)` sort of distinct chromosomes).
- **Space:**
  - Default (`assumeSorted == false`): `O(L_max + K_t + K_q + C)`.
  - Coordinate-sorted merge-join (`assumeSorted == true`, native `compare_vcf`):
    `O(L_max + K_pos + C)`.
  - Sequential chunked push stream (`moonwater-stream-v1`, port order
    `["truth", "query"]`): `O(L_max + K_t + K_pos + C)` when
    `assumeSorted == true`, or `O(L_max + K_t + FP_q + C)` when
    `assumeSorted == false`.
  - Where:
    - `B_t, B_q` = input bytes on `truth` and `query`
    - `K_t, K_q` = distinct included variant keys on `truth` and `query`
    - `K_pos` = maximum distinct included variant keys at a single `(CHROM, POS)` coordinate
    - `FP_q` = distinct unmatched (`query \ truth`) variant keys
    - `L_max` = maximum line length in bytes
    - `C` = distinct chromosomes across included variants

## 7. Error Contract & Exit Codes

| Exit Code | WASM Status | Condition | Kind(s) |
| --- | --- | --- | --- |
| `0` | `0` | Valid comparison completed | — |
| `1` | — | Host filesystem/stdout I/O failure | `io_error` |
| `2` | `2` | Malformed VCF on `truth` or `query`, compressed/empty input, `missing_sample`, `unsorted_input` (under `assumeSorted == true`), or `chrom_naming_mismatch` | `vcfio` kinds (`port: "truth"\|"query"`), `missing_sample` (`port: "truth"\|"query"`), `unsorted_input` (`port: "truth"\|"query"`, `line`, `record`), `chrom_naming_mismatch` |
| `3` | `3` | Invalid config JSON, unknown/duplicate keys, missing/unknown ports | `invalid_config`, `invalid_usage` |
| `4` | `4` | `max_line_bytes`, `max_records`, or `u64` counter overflow | `line_too_long`, `too_many_records` (`port: "truth"\|"query"`), `overflow` |

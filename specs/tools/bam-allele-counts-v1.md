# `moonwater.bam-allele-counts` v0.1.0 — Contract

- **Tool ID:** `moonwater.bam-allele-counts`
- **Version:** `0.1.0`
- **Domain:** `alignments`
- **Kind:** `reducer` (exact per-site allele-count summarizer; optional format adapter under Constitution Article 10, ADR-0012 Option 2A reusing `moonwater-bamio` / ADR-0004 `flate2 1.1.11` and internal zero-dependency `moonwater-vcfio`; **0 new external crates** in `Cargo.lock`)
- **Maturity:** `experimental`
- **Scientific validation:** `not-provided`
- **Numerical profile:** `Exact` (identical canonical JSON bytes across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- **WebAssembly ABI:** `moonwater-abi-v2` (2 named input ports: `alignments` and `sites`; 0 host imports)
- **License:** `MIT OR Apache-2.0`
- **Safety:** `#![forbid(unsafe_code)]`

## Purpose

Computes exact per-site base and deletion allele counts (`a`, `c`, `g`, `t`, `n`, `del`), `depth`, `refCount`, `altCount`, `otherCount`, and exact 6-decimal `round-half-to-even` `altFraction` and `maf` at biallelic SNP sites supplied in a plain-text VCF 4.x stream (`sites`) directly from a binary SAMv1 §4.2 BAM stream (`alignments`, BGZF- or RFC 1952 gzip-compressed) without requiring a `.bai` index, external C libraries, or floating-point rounding drift.

## Ports & Semantic Contracts

- **Input `alignments`:** `bytes` v1, semantic contract `semantic.alignments.bam-v1` — binary SAMv1 §4.2 BAM byte stream wrapped in BGZF (SAMv1 §4.1) or RFC 1952 gzip. Plain-text SAM, CRAM, uncompressed BAM, or corrupt gzip streams fail closed with exit code `2`.
- **Input `sites`:** `bytes` v1, semantic contract `semantic.variants.plain-text-vcf4` (Approved Decision 3A) — plain-text VCF 4.x parsed via `moonwater-vcfio` (compressed input rejected fail-closed with exit code `2`). Preserves exact input order of retained biallelic SNP sites in the output `sites` array (including duplicate sites if present).
- **Output `counts`:** `moonwater.bam-allele-counts.summary` v1, semantic contract `semantic.alignments.exact-allele-counts-v1` — canonical UTF-8 JSON containing exact unsigned integers, booleans, uppercase strings, exact 6-decimal `round-half-to-even` strings, and explicit `null` sentinels only (zero IEEE 754 floating-point numbers).

## Scientific Configuration (`schema.moonwater.bam-allele-counts.v1`)

Strict JSON object accepting only the following keys:

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `minMapq` | `integer` (`0..=255`) | `0` | Minimum mapping quality required for a read to contribute counts. When `minMapq == 0`, reads of any `MAPQ` (including SAMv1 unavailable sentinel `255`) are eligible. When `minMapq > 0`, reads with `mapq == 255` or `mapq < minMapq` are excluded. |
| `minBaseq` | `integer` (`0..=93`) | `0` | Minimum Phred base quality required for aligned query bases (`M`/`=`/`X`) to be counted. When `minBaseq == 0`, aligned query bases of any quality (including SAMv1 missing `0xFF`) are counted. When `minBaseq > 0`, aligned query bases whose Phred quality byte is `0xFF` or `< minBaseq` are excluded (neither base counter nor `depth` is incremented). Deletion operations (`D`) have no query base quality and are always counted in `del` on eligible reads (matching `samtools mpileup` `*` deletion counting). |
| `primaryOnly` | `boolean` | `true` | When `true`, excludes reads matching flag mask `0xF04` (`unmapped 0x4 \| secondary 0x100 \| qcfail 0x200 \| duplicate 0x400 \| supplementary 0x800`). When `false`, secondary, QC-fail, duplicate, and supplementary alignments are included, while unmapped (`0x4`), unplaced (`ref_id < 0`), or unpositioned (`pos < 0`) records are still always excluded. |
| `nonSnpPolicy` | `"reject" \| "skip"` | `"reject"` | Policy for non-biallelic-SNP VCF records in `sites`. A VCF record is a valid biallelic SNP iff `REF.len() == 1` in `{A,C,G,T}` (case-insensitive), `ALT` has a single allele of length `1` in `{A,C,G,T}` (case-insensitive, no comma), and `ALT.to_ascii_uppercase() != REF.to_ascii_uppercase()`. Otherwise under `"reject"` fails closed with `non_snp_site` (exit code `2`), or under `"skip"` increments `skippedNonSnpCount` and continues. |
| `chromMismatchPolicy` | `"reject" \| "ignore"` | `"reject"` | Guardrail against silent UCSC (`chr1`, `chrX`, `chrM`) vs Ensembl (`1`, `X`, `MT`) chromosome naming mismatches between `alignments` BAM header and retained `sites` VCF chromosomes. Under `"reject"`, if at least one SNP site is retained, the BAM header has `>= 1` reference sequence, `0` retained site chromosomes match any BAM header reference verbatim, and at least one `(bam_chrom, site_chrom)` pair matches after canonical contig normalization, fails closed with `chrom_naming_mismatch` (exit code `2`) and `0` stdout bytes. Under `"ignore"`, matches strictly by exact chromosome name. |
| `requireBgzfEof` | `boolean` | `false` | When `false`, accepts valid BGZF or RFC 1952 gzipped BAM streams without the trailing 28-byte SAMv1 §4.1.2 BGZF EOF marker and reports `bgzfEofPresent` accurately. When `true`, absence of the 28-byte EOF marker fails closed with `missing_bgzf_eof` (exit code `2`). |

- `{}` resolves to:
  ```json
  {"chromMismatchPolicy":"reject","minBaseq":0,"minMapq":0,"nonSnpPolicy":"reject","primaryOnly":true,"requireBgzfEof":false}
  ```
- Unknown keys, duplicate keys, wrong JSON types, out-of-range integers (`minMapq > 255`, `minBaseq > 93`), non-object JSON, invalid UTF-8, or trailing bytes fail closed with `invalid_config` (exit code `3`).

## Canonical Contig Normalization (`chromMismatchPolicy: "reject"`)

Matches `moonwater.bam-depth`, `moonwater.vcf-bed-intersect`, and `moonwater.vcf-normalize`:

1. ASCII-lowercase the contig name.
2. If length `> 3` and the string starts with `"chr"`, strip the leading `"chr"`.
3. Map `"mt"` to `"m"` so `"chrM"`, `"M"`, `"MT"`, and `"chrMT"` all normalize to `"m"`.

When `chromMismatchPolicy == "reject"`, retained `sites` is non-empty, the BAM header has `>= 1` reference sequence, and `0` retained site chromosomes match any BAM header reference verbatim, `moonwater.bam-allele-counts` checks whether any BAM reference and site chromosome share a normalized contig name. If so, it fails closed with `chrom_naming_mismatch` (exit code `2`, lexicographically smallest `(bam_chrom, site_chrom)` pair reported deterministically) and writes `0` output bytes. Disjoint contigs that do not match even after normalization succeed with zero counts on those sites.

## Exact BAM Base, Quality, CIGAR, and Site Indexing Semantics

Authoritative specification: SAMv1 (§1.4, §4.1, §4.2), VCF 4.x (`moonwater-vcfio`), and cross-checked against `samtools mpileup 1.19.2` (`-A -B -d 0 -x --no-output-ins --no-output-ins --no-output-del --no-output-del --no-output-ends -Q <minBaseq> -q <minMapq> --ff <0xF04|0x4>`).

Documented divergences from `samtools mpileup 1.19.2`:
- **`MAPQ == 255` (SAMv1 unavailable sentinel) when `minMapq > 0`:** SAMv1 defines `255` as "mapping quality is not available." Under `moonwater.bam-allele-counts`, when `minMapq > 0`, reads with `mapq == 255` are explicitly excluded rather than treated as passing `255 >= minMapq`. When `minMapq == 0`, reads with `mapq == 255` are eligible.
- **`D` deletion filtering under `minBaseq > 0`:** Under `moonwater.bam-allele-counts`, CIGAR `D` deletion operations have no query base quality and are always counted in `del` on eligible reads regardless of `minBaseq`. By contrast, `samtools mpileup 1.19.2 -Q <minBaseq>` assigns each `*` deletion the Phred quality of the query base immediately preceding the deletion and excludes `*` when that flanking base has `baseQ < minBaseq`. When flanking bases have `baseQ >= minBaseq`, both agree identically.
- **No BAQ, no read-pair overlap down-weighting, no default 8000 depth cap:** Counts every eligible read base directly matching `samtools mpileup -A -B -d 0 -x`.
- **SAMv1 `=` (4-bit nibble `0`) match-reference base code:** Resolves to the evaluated site's VCF `REF` base without requiring an external reference FASTA.
- **Duplicate VCF sites & exact input order:** Every retained VCF SNP row is evaluated independently and emitted in exact VCF input order (including duplicate `(chrom, pos)` records).

### Read Eligibility Filter

For each BAM alignment record:

1. Exclude if `(flag & 0x4) != 0` (unmapped), `ref_id < 0` (unplaced), or `pos < 0`.
2. If `primaryOnly == true`, exclude if `(flag & 0xF00) != 0` (`secondary 0x100 | qcfail 0x200 | duplicate 0x400 | supplementary 0x800`).
3. If `minMapq > 0`, exclude if `mapq == 255` or `mapq < minMapq`.

### Pre-Indexed Site Lookup & CIGAR Walking

1. Each retained SNP site `(chrom, pos, ref, alt)` with 1-based `pos >= 1` is mapped to 0-based coordinate `pos0 = pos - 1` and indexed into a per-`ref_id` slice sorted by `(pos0, site_index)`.
2. For each eligible read, resolve effective CIGAR operations via `BamRecordBuf::effective_cigar_ops()` (transparently validating and resolving SAMv1 §4.2.2 `CG:B,I` long CIGARs).
3. If the read's `ref_id` has no indexed sites, skip after CIGAR validation.
4. Otherwise initialize `ref_pos = pos as u64`, `q_pos = 0`, and locate the first candidate site via `partition_point(|s| s.pos0 < ref_pos)` (`O(log S)`). If no site has `pos0 >= ref_pos`, skip immediately.
5. Walk effective `(op, len)` CIGAR operations (ignoring `len == 0`):
   - `M`, `=`, `X` (consume query + reference): for every indexed site with `ref_pos <= site.pos0 < ref_pos + len`:
     - Query index is `qi = q_pos + (site.pos0 - ref_pos)`.
     - If `l_seq == 0` (SAMv1 `*` absent sequence) or `qi >= l_seq`, no base call or quality is available, so no base counter (nor `depth`) is incremented.
     - Otherwise read `baseq = qual_bytes[qi]`. If `minBaseq > 0` and (`baseq == 0xFF` or `baseq < minBaseq`), exclude this base call.
     - Otherwise decode the 4-bit SAMv1 §4.2 sequence nibble (`=ACMGRSVTWYHKDBN`):
       - `1` (`A`) -> increment `a`
       - `2` (`C`) -> increment `c`
       - `4` (`G`) -> increment `g`
       - `8` (`T`) -> increment `t`
       - `0` (`=`, match-reference sentinel) -> increment the counter for the site's VCF `REF` base (`A`->`a`, `C`->`c`, `G`->`g`, `T`->`t`)
       - Any other IUPAC ambiguity nibble (`3,5,6,7,9,10,11,12,13,14,15`, including `N`) -> increment `n`
     - Advance `ref_pos += len` and `q_pos += len`.
   - `D` (consumes reference only): for every indexed site with `ref_pos <= site.pos0 < ref_pos + len`, increment `del` (regardless of `minBaseq`, and even when `l_seq == 0`). Advance `ref_pos += len`.
   - `N` (skipped reference intron; consumes reference only): advance site cursor past `ref_pos + len` via `partition_point` without incrementing any counter; advance `ref_pos += len`.
   - `I`, `S` (consume query only): advance `q_pos += len`.
   - `H`, `P` (consume neither): advance neither `ref_pos` nor `q_pos`.
6. After streaming all BAM records, call `bam_reader.finish(config.require_bgzf_eof)` to verify full decompression, CRC32/ISIZE, and BGZF EOF status.

### Per-Site Derived Metrics & Exact 6-Decimal `round-half-to-even` Formatting

For every retained site in exact VCF input order:

- `depth = a + c + g + t + n + del`
- `refCount` = count of `ref` base among `{a, c, g, t}`
- `altCount` = count of `alt` base among `{a, c, g, t}`
- `otherCount = depth - refCount - altCount` (exact sum of the two non-ref/non-alt ACGT bases plus `n` plus `del`)
- `biallelic = refCount + altCount`
- `altFraction = format_fixed6_ratio(altCount, biallelic)` (or `null` when `biallelic == 0`)
- `maf = format_fixed6_ratio(min(refCount, altCount), biallelic)` (or `null` when `biallelic == 0`)

Top-level aggregates across all retained sites:

- `siteCount = sites.len()`
- `coveredSiteCount = count(site where site.depth > 0)`
- `totalEvaluatedDepth = sum(site.depth)`
- `skippedNonSnpCount` = count of skipped non-SNP VCF records (`0` when `nonSnpPolicy == "reject"`)
- `bgzfEofPresent` = boolean indicating presence of the trailing 28-byte SAMv1 §4.1.2 BGZF EOF block

Every ratio string is computed from exact `u64` numerator `num` and positive `u64` denominator `den` using exact `u128` arithmetic (zero floating-point operations):

1. `scaled = (num as u128) * 1_000_000`
2. `q = scaled / (den as u128)`, `r = scaled % (den as u128)`
3. If `2 * r > den` or (`2 * r == den` and `q % 2 == 1`), increment `q += 1` (round-half-to-even).
4. Format as `"{int}.{frac:06}"` where `int = q / 1_000_000` and `frac = q % 1_000_000`.

## Canonical JSON Output Schema

All JSON object keys at every nesting level are serialized in strictly lexicographical ASCII order with no insignificant whitespace (`to_canonical_json()`); native CLI output appends a single trailing `\n`.

```json
{
  "bgzfEofPresent": true,
  "coveredSiteCount": 1,
  "siteCount": 1,
  "sites": [
    {
      "a": 3,
      "alt": "G",
      "altCount": 1,
      "altFraction": "0.250000",
      "c": 0,
      "chrom": "chr1",
      "del": 1,
      "depth": 5,
      "g": 1,
      "maf": "0.250000",
      "n": 0,
      "otherCount": 1,
      "pos": 105,
      "ref": "A",
      "refCount": 3,
      "t": 0
    }
  ],
  "skippedNonSnpCount": 0,
  "totalEvaluatedDepth": 5
}
```

## Execution Limits (Not Scientific Configuration)

Execution limits guard against decompression bombs and untrusted memory exhaustion; they never alter valid scientific outputs within the limits:

- `max_decompressed_bytes` (`u64`):
  - Native CLI default: `4_294_967_296` (4 GiB), overridable via `--max-decompressed-bytes <BYTES>`.
  - Browser WASM (`moonwater-abi-v2`) cap: `67_108_864` (64 MiB).
  - Exceeding fails closed with `decompressed_too_large` (exit code `4`).
- `max_line_bytes` (`usize`): default `1_048_576` (1 MiB per VCF line); exceeding fails closed with `line_too_long` (exit code `4`).
- `max_records` (`usize`): native default `50_000_000` (browser WASM: `500_000`) VCF records; exceeding fails closed with `too_many_records` (exit code `4`).
- `max_references` (`u32`): default `10_000_000`; `max_ref_name_bytes` (`usize`): default `1_048_576`; `max_header_text_bytes` (`usize`): default `67_108_864`.

## PHI-Safe Diagnostics Invariant (Constitution Article 3, ADR-0010)

Error messages MUST NEVER echo raw BAM read names (`QNAME`), biological sequences (`SEQ`), quality strings (`QUAL`), SAM header lines, auxiliary tag payloads, or raw VCF sample/INFO/ID payloads. Diagnostics report only structural coordinates (1-based `line` and/or 0-based `record` index when applicable), byte/record limits, and fixed grammar error descriptions.

## Error Semantics

| Condition | Rust `Error` | Machine `kind` | CLI Exit | WASM Status |
| --- | --- | --- | ---: | ---: |
| Malformed/uncompressed/empty BAM, invalid `BAM\x01` magic, bad gzip/CRC32, truncated header/record, invalid `ref_id`/CIGAR/aux, or missing BGZF EOF when required | `Error::BamIo` | `moonwater-bamio` kind (e.g. `invalid_bam_magic`, `invalid_gzip`, `missing_bgzf_eof`, `truncated_bam_record`, `invalid_cigar_op`) | `2` | `2` |
| Malformed/compressed/empty VCF 4.x input on port `sites` | `Error::VcfIo` | `moonwater-vcfio` kind (e.g. `compressed_input`, `empty_input`, `missing_file_format`, `missing_header`, `invalid_pos`) | `2` | `2` |
| Non-biallelic-SNP VCF site under `nonSnpPolicy: "reject"` | `Error::NonSnpSite` | `non_snp_site` | `2` | `2` |
| Silent UCSC vs Ensembl chromosome naming mismatch under `chromMismatchPolicy: "reject"` | `Error::ChromNamingMismatch` | `chrom_naming_mismatch` | `2` | `2` |
| Invalid JSON config, unknown/duplicate key, out-of-range `minMapq`/`minBaseq`, invalid policy string | `Error::InvalidConfig` | `invalid_config` | `3` | `3` |
| Decompressed BAM bytes exceed `max_decompressed_bytes` | `Error::BamIo(DecompressedTooLarge)` | `decompressed_too_large` | `4` | `4` |
| VCF line/record limits or BAM header limits exceeded | `Error::VcfIo` / `Error::BamIo` | `line_too_long` / `too_many_records` / `too_many_references` / `ref_name_too_long` / `header_text_too_large` | `4` | `4` |
| Exact integer counter or coordinate arithmetic overflow | `Error::Overflow` | `overflow` | `4` | `4` |
| Underlying read/write I/O failure | `Error::Io` / `Error::BamIo(Io)` / `Error::VcfIo(Io)` | `io_error` | `1` | `4` |

## Analytical Complexity

- **Time:** `O(B_bam_in + B_bam_out + B_vcf + S log S + R_elig * (log S + C) + H)` where `B_bam_in` / `B_bam_out` are compressed/decompressed BAM bytes, `B_vcf` is VCF bytes, `S` is retained SNP site count, `R_elig` is eligible mapped read count, `C` is average effective CIGAR ops per eligible read, and `H` is total read-site overlaps (`totalEvaluatedDepth` plus baseQ-filtered overlaps).
- **Space:** `O(N_ref + S)` where `N_ref` is BAM header reference count and `S` is retained SNP site count (zero per-read heap retention across the BAM stream).

## Dependency & Safety Classification

- Crate `moonwater-bam-allele-counts` enforces `#![forbid(unsafe_code)]`.
- Depends only on internal `moonwater-bamio` (reusing ADR-0004 `flate2 1.1.11` / `miniz_oxide 0.9.1` + `crc32fast 1.5.6` under ADR-0012 Option 2A) and zero-dependency internal `moonwater-vcfio`: **0 new external crates** in `Cargo.lock`, zero C dependencies, zero WASM host imports.

## Additive Oncology Extension (ADR-0018 Phase 3)

- Optional boolean config key `includeStrandCounts` (default `false`; CLI `--include-strand-counts`).
- When `false` (default), canonical JSON output is byte-for-byte identical to frozen `1.0.0`.
- When `true`, each site object additionally emits strictly ASCII-sorted forward/reverse strand counts (`aForward`, `aReverse`, `altForward`, `altForwardFraction`, `altReverse`, `cForward`, `cReverse`, `gForward`, `gReverse`, `refForward`, `refReverse`, `tForward`, `tReverse`), where strand is determined by BAM `FLAG & 0x10 == 0` (forward) vs `!= 0` (reverse) and `altForwardFraction` is exact 6-decimal round-half-to-even `altForward / altCount` (`null` when `altCount == 0`).


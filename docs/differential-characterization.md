# Real-Tool Differential Characterization Report

> **Tier 2 Component Verification — NOT Tier 3 Clinical Validation.**
> Differential characterization compares Moonwater microtools side-by-side against established community bioinformatics tools (`seqkit`, `bedtools`, `bcftools`) on deterministic, synthetic, zero-PHI stress fixtures. Agreement with a community tool does **not** prove biological accuracy or clinical fitness for any assay, and a documented divergence does **not** claim superiority without explicit contract justification ([Constitution Article 2](../CONSTITUTION.md#article-2-evidence-before-claims)).

Inspired by Nils Homer's *"Benchmarking is not validation"* methodology, every check in this suite refuses to hand-wave away disagreements. Each comparison is executed live against the real binaries and classified honestly as either:

- **`EXACT_AGREEMENT`** — exact integer, canonical record-set, or byte-for-byte agreement with the established community reference tool; or
- **`DELIBERATE_DIVERGENCE`** — both tools run live, their exact differing outputs and exit codes are asserted and recorded, and the written Moonwater contract rationale is cited explicitly.

Any unexpected divergence or uncharacterized behavior causes the suite to fail with a non-zero exit code.

## Recorded Run Environment

| Property | Recorded Value |
| --- | --- |
| **Recorded Date (UTC)** | `2026-12-09` |
| **Host Platform** | `Linux-6.18.65-x86_64-with-glibc2.39` (`x86_64`) |
| **Python Runner** | Python `3.12.16` (zero external dependencies; stdlib only) |
| **Moonwater Binary** | `target/debug/moonwater` (`moonwater-cli v0.1.0`) |
| **Reference — Sequence** | `seqkit v2.3.0` (`/usr/bin/seqkit`) |
| **Reference — Intervals** | `bedtools v2.31.1` (`/usr/bin/bedtools`) |
| **Reference — Variants** | `bcftools 1.19 / Using htslib 1.19` (`/usr/bin/bcftools`) |
| **Suite Result** | **24 / 24 passed** (`15 EXACT_AGREEMENT`, `9 DELIBERATE_DIVERGENCE`, `0 failed`) |

## Real-World-Shaped Stress Corpus

All fixtures live in [`validation/differential/fixtures/`](../validation/differential/fixtures/) (13 files, ~4.5 KiB total, synthetic, zero-PHI, deterministic):

- **Sequence (`messy.fa`, `messy.fq`, `messy_nonempty.fq`, `empty.fa`, `unknown_byte.fa`):** multi-line wrapped FASTA with CRLF (`\r\n`) line endings, mixed-case coverage of all 15 DNA IUPAC bases (`A/C/G/T/N/R/Y/S/W/K/M/B/D/H/V`), tab/space descriptions, Illumina + legacy `/1` FASTQ with `@`-leading (`Q31`) and `+`-leading (`Q10`) quality strings, exact Phred+33 boundary scores (`Q0`, `Q19`, `Q20`, `Q29`, `Q30`, `Q40`), a 0-bp trimmed empty read (`len=0`), a 0-byte empty FASTA file, and a gap-containing DNA sequence (`ACGT-TGCA`).
- **Genomic Intervals (`unsorted_a.bed`, `unsorted_b.bed`, `sorted_a.bed`, `sorted_b.bed`, `disjoint_a.bed`, `disjoint_b.bed`):** unsorted multi-chromosome BED6 + BED3 with UCSC `browser`/`track` headers and `#` comments, overlapping and book-ended intervals (`[100, 200)` and `[200, 300)`), exact gap boundaries (`d=10` vs `d=11`), duplicate `A` records, and `chr1`/`chr10`/`chr2`/`chrX` lexicographic vs natural ordering.
- **Variants (`clinical_edge_cases.vcf`, `panel_chr.bed`, `panel_no_chr.bed`):** multi-sample phased VCF 4.2 (`S1`, `S2`, `S3`; `FORMAT=GT:DP:GQ`) with lowercase SNPs, transitions/transversions, a 45-bp `FLT3-ITD`-like insertion, a 7-bp deletion (`chr1:396`, `REF=ATGCGTA`) whose `REF` span `[395, 402)` crosses into exon `chr1:400-510`, an MNP (`ACG -> TTC`), a mixed multiallelic site (`A -> G,ATG`), a pure multiallelic SNP site (`C -> A,T`), a symbolic SV (`<DEL>`), a breakend (`G]chr2:12345]`), a spanning deletion (`*`), a non-variant site (`ALT=.`), `FILTER=PASS`/`LowQual`/`.`, missing `QUAL=.`, scientific notation `QUAL=3e1`, exact boundary `QUAL=29.9999999999999999` vs `30.0`, plus matching `chr1`/`chr2`/`chrM` and mismatched `1`/`2`/`MT` panel BED files.

## Agreement & Deliberate-Divergence Matrix

Generated from live execution of `python3 validation/differential/run_differential.py --require-all-refs`:

| # | Case ID | Moonwater Tool | Reference Command | Classification | Moonwater Observed | Reference Observed | Contract Rationale |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `seq-stats-fasta-messy` | `moonwater.seq-stats` | `seqkit stats -T -a` | `EXACT_AGREEMENT` | recordCount=5, totalBases=241, min=15, max=91, n50=60, l50=2, gcBases/total=89/241 (36.93%) | num_seqs=5, sum_len=241, min_len=15, max_len=91, N50=60, GC(%)=36.93 | Exact integer agreement across wrapped CRLF FASTA with all 15 DNA IUPAC codes and tab/space headers; Moonwater exposes exact integer gcBases/calledBases/totalBases so downstream code avoids float rounding drift. |
| 2 | `seq-stats-fastq-nonempty` | `moonwater.seq-stats` | `seqkit stats -T -a` | `EXACT_AGREEMENT` | recordCount=4, totalBases=90, min=10, max=40, n50=25, gcBases/total=43/90 (47.78%) | num_seqs=4, sum_len=90, min_len=10, max_len=40, N50=25, GC(%)=47.78 | Exact agreement on FASTQ counts, lengths, N50, and derived GC% including reads whose quality strings begin with '@' (Q31) or '+' (Q10). |
| 3 | `seq-stats-fastq-empty-read` | `moonwater.seq-stats` | `seqkit stats -T -a` | `EXACT_AGREEMENT` | recordCount=5, emptyRecordCount=1, totalBases=90, min=0, max=40, n50=25 | num_seqs=5, sum_len=90, min_len=0, max_len=40, N50=25 | Both tools retain and count 0-bp FASTQ records consistently (`min_len=0`, `num_seqs=5`, `N50=25`); Moonwater additionally reports explicit `emptyRecordCount=1`. |
| 4 | `seq-stats-empty-file-null` | `moonwater.seq-stats` | `seqkit stats -T -a` | `DELIBERATE_DIVERGENCE` | exit=0; recordCount=0, minLength=null, maxLength=null, n50=null, l50=null | exit=0; num_seqs=0, min_len=0, max_len=0, N50=0, GC(%)=0.00 | Contract `seq-stats-v1` emits explicit JSON `null` for undefined summary statistics when `recordCount == 0` so an empty file cannot be conflated with a file of 0-bp records. |
| 5 | `seq-filter-fasta-length` | `moonwater.seq-filter` | `seqkit seq -m 30 -M 60 -w 0` | `EXACT_AGREEMENT` | exit=0; 3/5 records kept (contig_mid_02, contig_short_03, contig_s4_30bp), 255 bytes | exit=0; identical 255 bytes (exact byte-for-byte match) | Exact byte-for-byte agreement on kept headers, sequences, and unwrapped LF formatting. (Note: Moonwater additionally supports exact `maxNBases` filtering, which has no single equivalent flag in `seqkit seq`.) |
| 6 | `seq-filter-fastq-length` | `moonwater.seq-filter` | `seqkit seq -m 10 -M 30 -w 0` | `EXACT_AGREEMENT` | exit=0; 3/5 reads kept, 210 bytes | exit=0; identical 210 bytes (exact byte-for-byte match) | Exact byte-for-byte agreement on kept FASTQ reads, including reads with '@' and '+' leading quality characters and clean exclusion of the 0-bp empty read. |
| 7 | `seq-revcomp-dna-iupac` | `moonwater.seq-revcomp` | `seqkit seq -r -p --seq-type dna -w 0` | `EXACT_AGREEMENT` | exit=0; FASTA=434 bytes, FASTQ=389 bytes | exit=0; FASTA=434 bytes, FASTQ=389 bytes (exact byte-for-byte match on both) | Exact byte-for-byte agreement across all 30 upper/lowercase DNA IUPAC symbols, CRLF normalization, lockstep FASTQ quality reversal (including '@'- and '+'-leading qualities), and 0-bp empty read preservation. |
| 8 | `seq-revcomp-unknown-byte-policy` | `moonwater.seq-revcomp` | `seqkit seq -r -p --seq-type dna -w 0` | `DELIBERATE_DIVERGENCE` | unknownBytePolicy='reject' (default): exit=2 (invalid_alphabet_byte on '-'); unknownBytePolicy='keep': exit=0, exact byte match with seqkit | exit=0; silently passes '-' through unchanged (`>gap_dna ...\nTGCA-ACGT\n`) | Contract `seq-revcomp-v1` defaults to `unknownBytePolicy: 'reject'` (fail-closed) so alignment gaps or unexpected bytes never propagate silently; callers wanting pass-through behavior opt in explicitly via `unknownBytePolicy: 'keep'`. |
| 9 | `seq-qual-phred33-q20-q30` | `moonwater.seq-qual` | `seqkit stats -T -a` | `EXACT_AGREEMENT` | q20Bases=71/90 (78.89%), q30Bases=57/90 (63.33%), minQ=0, medianQ=31, maxQ=40 | num_seqs=5, sum_len=90, Q20(%)=78.89, Q30(%)=63.33 | Exact agreement on Q20/Q30 proportions across exact boundary scores ('4'=Q19, '5'=Q20, '>'=Q29, '?'=Q30) and '@'-/'+'-leading quality strings; Moonwater requires explicit `encoding` (`phred33` vs `phred64`) and emits exact integer numerators/histogram. |
| 10 | `bed-merge-sorted-d0` | `moonwater.bed-merge` | `bedtools merge -d 0` | `EXACT_AGREEMENT` | exit=0; 6 merged BED3 intervals, 78 bytes | exit=0; identical 78 bytes (exact byte-for-byte match) | Exact byte-for-byte agreement on ASCII-sorted BED3 including overlapping intervals, duplicate rows, book-ended merges (`[100,200)` + `[200,300)` -> `[100,300)`), and lexicographic `chr1 < chr10 < chr2 < chrX` ordering. |
| 11 | `bed-merge-sorted-d10` | `moonwater.bed-merge` | `bedtools merge -d 10` | `EXACT_AGREEMENT` | exit=0; 5 merged BED3 intervals, 65 bytes | exit=0; identical 65 bytes (exact byte-for-byte match) | Exact byte-for-byte agreement on `distance=10` boundary: `chr1:100-300` merges with `chr1:310-350` (gap=10), while `chr1:361-400` (gap=11) remains disjoint. |
| 12 | `bed-merge-unsorted-ucsc` | `moonwater.bed-merge` | `bedtools merge (raw unsorted) vs LC_ALL=C sort \| bedtools merge` | `DELIBERATE_DIVERGENCE` | exit=0; strips UCSC/comments, sorts ASCII lexicographically, emits 78 bytes (exact byte match to `LC_ALL=C sort \| bedtools merge`) | raw `bedtools merge`: exit=1 (`out of order record`); after `LC_ALL=C sort -k1,1 -k2,2n -k3,3n`: exact byte match | Contract `bed-merge-v1` guarantees row-permutation invariance by sorting in-tool in exact ASCII order (`chr1 < chr10 < chr2 < chrX`) rather than requiring external GNU `sort` with locale-sensitive `LC_ALL=C`. |
| 13 | `bed-stats-union-coverage` | `moonwater.bed-stats` | `LC_ALL=C sort \| bedtools merge -d 0 (+ exact sum)` | `EXACT_AGREEMENT` | mergedBases=649, mergedIntervalCount=6, intervalCount=10, totalBases=769 across 4 chroms | bedtools merge sum: mergedBases=649, mergedIntervalCount=6 (all 4 chroms match exactly) | Exact integer agreement genome-wide and per-chromosome (`chr1`, `chr10`, `chr2`, `chrX`) directly from unsorted BED6 with UCSC headers. |
| 14 | `bed-intersect-disjoint-exact` | `moonwater.bed-intersect` | `bedtools intersect -a ... -b ...` | `EXACT_AGREEMENT` | exit=0; 5 intersected BED3 intervals, 65 bytes | exit=0; identical 65 bytes (exact byte-for-byte match) | Exact byte-for-byte agreement on pre-sorted disjoint BED3 sets, including half-open book-ended non-overlap (`chr1:300-400` vs `chr1:400-450` produces no intersection). |
| 15 | `bed-intersect-overlapping-symmetric` | `moonwater.bed-intersect` | `bedtools intersect -a unsorted_a -b unsorted_b` | `DELIBERATE_DIVERGENCE` | exit=0; 4 canonical disjoint sorted BED3 intervals; symmetric (`intersect(A,B) == intersect(B,A)`) | exit=0; 10 unsorted overlapping/duplicate BED6 per-pair clips (merging clips yields exact byte match to Moonwater) | Contract `bed-intersect-v1` defines `mode='intersect'` as the exact mathematical coordinate set `union(A) ∩ union(B)` — symmetric, idempotent, and permutation-invariant — rather than emitting duplicate overlapping per-pair clips. |
| 16 | `bed-intersect-keep-a-exclude-a` | `moonwater.bed-intersect` | `bedtools intersect -u / -v` | `EXACT_AGREEMENT` | exit=0; keep-a=7 rows, exclude-a=3 rows (7 + 3 = 10) | exit=0; -u=7 rows, -v=3 rows (exact byte-for-byte match on both) | Exact byte-for-byte agreement on both `-u` (`keep-a`) and `-v` (`exclude-a`), including duplicate `chr10:50-120` retention and book-ended `chr2:200-300` vs `chr2:300-350` non-overlap. |
| 17 | `vcf-stats-core-counts-and-tstv` | `moonwater.vcf-stats` | `bcftools stats` | `EXACT_AGREEMENT` | records=14, samples=3, multiallelic=2, indels=3, mnps=1, ts=5, tv=3 | records=14, samples=3, multiallelic=2, indels=3, MNPs=1, TSTV=(5, 3) | Exact integer agreement across SNPs (including lowercase alleles), 45-bp FLT3-ITD insertion, multi-bp deletion, MNP, multiallelic sites, and all-allele Ti/Tv counts. |
| 18 | `vcf-stats-allele-partition-vs-site-counts` | `moonwater.vcf-stats` | `bcftools stats` | `DELIBERATE_DIVERGENCE` | per-ALT-allele partition: snp=8 (ts+tv=5+3), indel=3, mnp=1, other=4 (`.`, `<DEL>`, BND, `*`); sum=16 alleles | per-site SNPs=7 (counts `C->A,T` once), others=1 (`<DEL>` only), no-ALTs=1 (`.`); BND and `*` omitted from subtype counters | Contract `vcf-stats-v1` enforces exact algebraic conservation across every ALT allele (`snp + indel + mnp + other == totalAltAlleles` and `ts + tv == snp`), classifying symbolic `<DEL>`, breakends, spanning deletions `*`, and `.` explicitly in `otherCount`. |
| 19 | `vcf-filter-pass-biallelic-chrom` | `moonwater.vcf-filter` | `bcftools view -f PASS / -m2 -M2 / -t chr1` | `EXACT_AGREEMENT` | passOnly=11/14, biallelicOnly=11/14, chrom='chr1'=10/14 (verbatim rows/headers) | PASS=11/14, -m2 -M2=11/14, -t chr1=10/14 (identical record sequence) | Exact record-set and order agreement on all three predicates. (As a formatting note, Moonwater preserves raw VCF headers and `QUAL` tokens verbatim without inserting tool-command headers or float-reformatting `3e1`/`88.0`.) |
| 20 | `vcf-filter-qual-exact-vs-f32` | `moonwater.vcf-filter` | `bcftools view -i 'QUAL>=30'` | `DELIBERATE_DIVERGENCE` | 11/14 kept; drops `rs2` (`29.9999999999999999 < 30`) and `QUAL=.`; keeps `30.0` & `3e1` | 12/14 kept; htslib `float` rounds `29.9999999999999999` up to `30` and keeps `rs2` (all other 11 kept / 2 dropped records agree identically) | Contract `vcf-filter-v1` compares `QUAL` using exact arbitrary-precision base-10 decimals with zero IEEE 754 float rounding drift (Constitution Article 5). |
| 21 | `vcf-filter-variant-type-mixed-ma` | `moonwater.vcf-filter` | `bcftools view -v snps` | `DELIBERATE_DIVERGENCE` | 6/14 kept; drops `mixed_ma` (`G,ATG` contains an INDEL allele) | 7/14 kept; keeps `mixed_ma` because at least one ALT allele (`G`) is a SNP | Contract `vcf-filter-v1` specifies strict/pure-site semantics for `variantType` so a downstream SNP-only consumer never unexpectedly receives an INDEL allele on a mixed line. |
| 22 | `vcf-bed-intersect-ref-span-keep-exclude` | `moonwater.vcf-bed-intersect` | `bcftools view -R (indexed) & -T --targets-overlap 1` | `EXACT_AGREEMENT` | keep=8/14 (includes `chr1:396 del_boundary` REF span [395,402) hitting BED [400,510)), exclude=6/14 | `bcftools view -R` (indexed) & `-T --targets-overlap 1`: keep=8/14, exclude=6/14 (identical record sequence) | Exact record-set agreement across `chr1`, `chr2`, and `chrM`, including the multi-bp deletion whose 0-based REF span `[395, 402)` crosses into exon `chr1:400-510` and the exact 1-bp BED interval `chr2:1049-1050`. |
| 23 | `vcf-bed-intersect-targets-pos-only-trap` | `moonwater.vcf-bed-intersect` | `bcftools view -T panel_chr.bed (default --targets-overlap 0)` | `DELIBERATE_DIVERGENCE` | keep=8/14; keeps `chr1:396 del_boundary` via full VCF 4.x REF-span overlap | keep=7/14; default `-T` checks 1-based `POS` only (`396 < 401`) and silently drops `del_boundary` unless `--targets-overlap 1` or indexed `-R` is used | Contract `vcf-bed-intersect-v1` always uses exact VCF 4.x `REF`-span overlap `[POS-1, POS-1+len(REF))` regardless of indexing, preventing silent clinical loss of deletions spanning into target exons. |
| 24 | `vcf-bed-intersect-chrom-mismatch-guardrail` | `moonwater.vcf-bed-intersect` | `bcftools view -R / -T panel_no_chr.bed` | `DELIBERATE_DIVERGENCE` | chromMismatchPolicy='reject' (default): exit=2 (`chrom_naming_mismatch`), 0 leaked stdout bytes in both `keep` and `exclude` modes; `'ignore'` returns 0 variants | `bcftools view -R` and `-T`: exit=0 and silently emit 0 variant rows | Contract `vcf-bed-intersect-v1` catches silent UCSC-vs-Ensembl contig mismatches at the boundary (exit 2, zero-leak guarantee) so clinical panels never silently drop 100% of variants. |

## Notable Real-World Findings Observed Live

Running the suite directly against `seqkit v2.3.0`, `bedtools v2.31.1`, and `bcftools 1.19` highlighted several concrete edge cases that rarely surface in synthetic unit tests alone:

1. **htslib 32-bit `float` `QUAL` rounding (`bcftools view -i 'QUAL>=30'`):** Because `htslib` stores `bcf1_t::qual` as a 32-bit IEEE 754 `float`, `QUAL=29.9999999999999999` rounds up to `30.0f` during parsing, causing `bcftools` both to keep `rs2` under `QUAL>=30` and to rewrite its `QUAL` column to `30`. Moonwater's `vcf-filter` evaluates base-10 decimals with exact arbitrary precision (`29.9999999999999999 < 30`) and emits surviving rows verbatim.
2. **Default `bcftools view -T` (`--targets-overlap 0`) POS-only trap:** On unindexed VCF streams, `bcftools view -T panel.bed` checks only 1-based `POS` by default, silently dropping `chr1:396 del_boundary` (`REF=ATGCGTA`, 0-based span `[395, 402)`) against target exon `chr1:400-510`. Passing `--targets-overlap 1` (or BGZF+CSI indexing with `-R`) brings `bcftools` into 100% agreement with `moonwater.vcf-bed-intersect`.
3. **Silent contig naming mismatch (`chr1`/`chrM` vs `1`/`MT`):** Both `bcftools view -R` and `bcftools view -T` exit `0` with zero variant rows when a UCSC-prefixed VCF is intersected against an Ensembl-named BED panel. Moonwater's default `chromMismatchPolicy: "reject"` fails closed with exit code `2` (`chrom_naming_mismatch`) and zero leaked stdout bytes in both `keep` and `exclude` modes.
4. **Per-site vs. per-ALT-allele variant accounting (`bcftools stats`):** On `clinical_edge_cases.vcf`, `bcftools stats` counts multiallelic `C -> A,T` once as 1 SNP site (`number of SNPs = 7`) and does not increment `number of others` or `number of no-ALTs` for breakend `G]chr2:12345]` or spanning deletion `*`. Moonwater's `vcf-stats` counts per ALT allele so `snpCount + indelCount + mnpCount + otherCount == totalAltAlleles` (`8 + 3 + 1 + 4 == 16`) and `tsCount + tvCount == snpCount` (`5 + 3 == 8`) hold identically.
5. **FASTQ `+` separator strictness (`moonwater-seqio`):** While authoring fixtures, we observed that `seqkit` accepts a FASTQ `+` separator repeating only the read ID without the header description (`@ID desc` / `+ID`), whereas `moonwater-seqio` requires either a bare `+` or an exact match to the full `@` header line (`separator_mismatch`, exit `2`). This strictness is intentional in `seqio`, and users converting legacy FASTQ files with truncated `+` headers should normalize `+` lines first.

## Known Scope Boundaries & Unsupported Real-World Constructs

Moonwater microtools are intentionally narrow, zero-dependency, `#![forbid(unsafe_code)]` components. The following constructs are **out of scope** for the v0.1.0 microtools characterized above (use `samtools`/`bcftools`/`bedtools` or explicit upstream preprocessing when needed):

- **Binary formats:** BCF, BAM, CRAM, BigBed, BigWig, and BGZF-indexed random access (`tabix`/`.csi`/`.tbi`). Moonwater operates on plain-text streams (with explicit opt-in `--decompress gzip` or `moonwater.gzip-decompress` at the CLI/recipe boundary).
- **BED12 exon-block awareness & BED4+ column preservation:** `bed-merge`, `bed-stats`, and `bed-intersect` operate strictly on BED3 0-based half-open `[start, end)` intervals; BED12 `blockSizes`/`blockStarts`, strand-specific merging/intersection (`-s`/`-S`), fractional overlap (`-f`/`-r`), and BED4+ column pass-through are not implemented.
- **Custom genome-order sorting (`-g genome.txt`):** `bed-merge` and `bed-intersect` sort chromosomes in deterministic ASCII lexicographical order (`chr1 < chr10 < chr2 < chrX`), not karyotypic or external `.genome` file order.
- **Variant normalization & left-alignment:** Neither `vcf-stats` nor `vcf-filter` left-aligns indels, splits multiallelic sites (`bcftools norm -m -`), or trims redundant REF/ALT padding bases.
- **Genotype-level and INFO-expression filtering:** `vcf-filter` filters on site-level `FILTER`, biallelic status, `variantType`, `QUAL`, and `CHROM`; sample-level `GT`/`DP`/`GQ` filtering and arbitrary `INFO` expressions are out of scope.
- **Symbolic SV `INFO/END` coordinate spans:** `vcf-bed-intersect` computes each variant's genomic span strictly from `POS` and `REF.len()` (`[POS - 1, POS - 1 + len(REF))`), not symbolic `INFO/END` tags.
- **Quality-based read trimming & adapter removal:** `seq-filter` filters on exact sequence length and `N`-base count; sliding-window quality trimming belongs outside `seq-filter`.

## Reproducing Locally

From the repository root (with `seqkit`, `bedtools`, and `bcftools` installed on `PATH`):

```bash
cargo build -p moonwater-cli --locked
python3 validation/differential/run_differential.py --require-all-refs
```

To emit machine-readable JSON or a fresh Markdown matrix:

```bash
python3 validation/differential/run_differential.py \
  --require-all-refs \
  --json-out differential-report.json \
  --markdown-out differential-matrix.md
```

Without `--require-all-refs`, any reference tool absent from `PATH` is cleanly skipped and reported as skipped rather than treated as a passing check.

# ADR-0036: Goal 5 Wave B — Real-Time Long-Read and Phasing QC Glue (`bam-time-slice`, `bam-longread-qc`, `vcf-phase-stats`)

- **Date:** 2026-12-30
- **Status:** Proposed (Awaiting maintainer review and approval of §4 open contract decisions before implementation)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Milestone:** [Goal 5: Long-read & oncology pipeline plumbing completeness](https://github.com/gmAnthony/Moonwater/milestone/5) (Wave B)
- **Scope:** Three new Tier A `0.1.0` (`experimental`) microtools (`moonwater.bam-time-slice`, `moonwater.bam-longread-qc`, `moonwater.vcf-phase-stats`), their `-wasm` streaming targets (`moonwater-stream-v1`, 0 host imports), CLI wiring, independent Python oracles, live differential checks, and Lean 4 specification proofs.
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1, 2, 3, 4, 5, 6, 9, 10, 11, and 12; [ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md); [ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md); [ADR-0033](0033-goal-5-wave-a-indexing-and-interval-vcf-glue.md).

---

## 1. Context

Long-read sequencing workflows—especially real-time Oxford Nanopore adaptive sampling, intraoperative rapid runs, and phased somatic/germline calling—rely on three recurring deterministic QC and slicing seams that currently force teams to write ad-hoc Python/`pysam`/`whatshap stats` scripts outside Moonwater:

1. **Time-windowing real-time sequencing BAMs (`moonwater.bam-time-slice`):** MinKNOW/Dorado BAMs stamp each read with an ISO-8601 UTC start timestamp (`st:Z:` auxiliary tag) and/or `@RG DT:` run start time. Reproducing an exact 15-minute, 30-minute, or 60-minute intraoperative snapshot offline requires deterministic timestamp parsing and BGZF BAM emission without host wall-clock or timezone dependence.
2. **Long-read & adaptive-sampling enrichment QC (`moonwater.bam-longread-qc`):** Standard short-read `bam-stats` reports SAM flagstat counts and min/max length, but long-read and adaptive-sampling teams specifically need exact read-length N50/N90, yield-by-length histograms, mapped-base yield, haplotype-phased read fraction (`HP:i:` / `PS:i:` tags), and on-target vs. off-target read/base enrichment against an optional target BED panel (`bedio`) in a single streaming pass.
3. **Closed-form phasing block statistics (`moonwater.vcf-phase-stats`):** Phased VCF 4.2/4.3 files encode heterozygous phasing blocks via `FORMAT/GT` (`|` vs `/`) and `FORMAT/PS` (phase-set integer). Labs need exact per-chromosome and genome-wide phase-block count, phased heterozygous fraction, NG50/N50 phase-block span (in bp), and longest block span without installing external phasing suites just to compute summary metrics.

### Four-Gate Anti-Drift Evaluation ([Roadmap](../roadmap.md))

| Gate | Assessment |
| --- | --- |
| **1. Last-Mile Priority Gate** | Eliminates ad-hoc `pysam` / `whatshap stats` / custom awk scripts in adaptive-sampling, real-time long-read, and phased-calling pipelines across single-binary CLI and offline browser WASM. |
| **2. Seam & Deployment ROI Gate** | All three tools stream in `moonwater-stream-v1` Web Workers and native CLI under one [ADR-0008](0008-self-certifying-provenance-receipts.md) provenance receipt, enabling direct composition with `bam-cat`, `bam-index`, and `bam-mod-pileup`. |
| **3. Honest Oracle Gate** | Every tool implements a closed-form exact integer / ISO-8601 / BED-overlap specification with an independent stdlib Python oracle and live differential checks against `samtools`/`bedtools`/`bcftools` (for BAM filtering, on-target overlap, and `GT`/`PS` extraction). |
| **4. Constitutional Zero-Bloat Gate** | **`0` new external crates** in `Cargo.lock` (`vcf-phase-stats` uses strictly zero-dependency `moonwater-vcfio`; `bam-time-slice` and `bam-longread-qc` reuse `moonwater-bamio` / `moonwater-bedio` under ADR-0004/ADR-0012), `#![forbid(unsafe_code)]`, and **`0` WASM host imports (`{}`)**. |

---

## 2. Shared Constitutional Invariants for Wave B

- **Initial maturity:** All three tools ship at **`0.1.0` (`experimental`)** with `scientificValidation: "not-provided"`.
- **Zero ambient clock / timezone dependence:** All timestamp parsing in `bam-time-slice` operates purely on explicit RFC 3339 / ISO-8601 UTC offsets in the input BAM and explicit config bounds—never calling `SystemTime::now()` or reading `TZ`.
- **Cross-target bit identity:** Native CLI, `wasm32-wasip1`, and `wasm32-unknown-unknown` (`moonwater-stream-v1` at any chunk size `1 B .. 16 MiB`) MUST produce byte-identical outputs.
- **PHI-safe errors:** Error Contract v2 messages never echo `QNAME`, sequences, qualities, sample names, or raw auxiliary tag payloads.

---

## 3. Proposed Microtool Contracts

### 3.1 `moonwater.bam-time-slice@0.1.0`

**Purpose:** Deterministic, single-pass streaming BAM filter selecting alignment records whose `st:Z:` start timestamp falls within an explicit half-open UTC or run-relative time window `[start, end)`.

- **Core crate dependencies:** `moonwater-bamio` only (`0` new external crates).
- **Ports (`moonwater-stream-v1`):**
  - Input port `alignments` (`semantic.alignments.bam-v1`, BGZF BAM).
  - Output port `sliced` (`semantic.alignments.bam-v1`, deterministic BGZF BAM with `MTIME=0`, `OS=255`).
- **Scientific Configuration (`schema.moonwater.bam-time-slice.v1`):**
  - `mode`: `"elapsed_seconds"` (default) | `"utc_window"`.
  - Under `"elapsed_seconds"`:
    - `runStartUtc`: optional RFC 3339 timestamp string (`YYYY-MM-DDTHH:MM:SS[.fff...](Z|+HH:MM|-HH:MM)`). If `null`, resolved strictly from `@RG DT:` (see Open Decision #1).
    - `minElapsedSeconds`: `u64` (default `0`, inclusive).
    - `maxElapsedSeconds`: optional `u64` (exclusive upper bound; `null` = unbounded).
  - Under `"utc_window"`:
    - `startUtc`: optional RFC 3339 timestamp (inclusive).
    - `endUtc`: optional RFC 3339 timestamp (exclusive).
  - `missingTagPolicy`: `"reject"` (default) | `"drop"` | `"keep"` — explicit policy when a BAM record lacks an `st:Z:` tag (see Open Decision #2).
  - `compressionLevel`: `u32` (`0..=9`, default `6` per [ADR-0029](0029-bgzf-default-compression-level-policy.md)).
- **Exact arithmetic:** Parses RFC 3339 timestamps into exact signed integer nanoseconds since Unix epoch (`i128`) using proleptic Gregorian calendar arithmetic (zero `chrono`/`time` crate dependencies, zero floating-point rounding).
- **Error kinds:** `invalid_config`, `invalid_bgzf`, `invalid_bam`, `missing_run_start`, `ambiguous_run_start`, `missing_st_tag`, `invalid_timestamp`, `truncated_input`, `limit_exceeded`, `io_error`.

---

### 3.2 `moonwater.bam-longread-qc@0.1.0`

**Purpose:** Single-pass streaming long-read and adaptive-sampling QC reducer over BGZF BAM (with optional target-region BED3+ input), reporting exact read-length N50/N90, yield distributions, phased-read fractions, and on-target vs. off-target enrichment.

- **Core crate dependencies:** `moonwater-bamio` + `moonwater-bedio` (`0` new external crates).
- **Ports (`moonwater-stream-v1` + `moonwater-abi-v2`):**
  - Port `targets` (`semantic.intervals.bed-v1`, optional — may be empty `0` bytes when no adaptive-sampling panel is supplied).
  - Port `alignments` (`semantic.alignments.bam-v1`, BGZF BAM).
  - Port order: `["targets", "alignments"]`.
  - Output port `summary` (`json.canonical-v1`).
- **Scientific Configuration (`schema.moonwater.bam-longread-qc.v1`):**
  - `minMapq`: `u8` (default `0`; reads below `minMapq` remain in `allReads` totals and are excluded from `mappedQcPass` metrics).
  - `includeSecondary`: `boolean` (default `false`; excludes `0x100` secondary alignments from read-yield/N50 totals so reads are not double-counted).
  - `includeSupplementary`: `boolean` (default `false`; excludes `0x800` supplementary alignments from read-yield/N50 totals by default).
  - `lengthThresholds`: `u64[]` (default `[1000, 5000, 10000, 20000, 50000, 100000]`; exact count & base yield of reads with `len >= T`).
  - `minTargetOverlapBp`: `u64` (default `1`; minimum overlapping reference bases between a mapped primary alignment and merged `targets` to classify as `onTarget`).
- **Canonical JSON output fields:**
  - `readCount`, `totalBases`, `mappedReads`, `mappedBases`, `unmappedReads`, `minLength`, `maxLength`, `meanLength` (formatted deterministically / exact numerator+denominator), `n50`, `n90` (exact hybrid length histogram matching `moonwater.seq-stats` ADR-0020).
  - `thresholdYields`: exact `{ minLength, readCount, totalBases }` per threshold.
  - `phasing`: `{ hpTaggedReads, hp1Reads, hp2Reads, hpOtherReads, psTaggedReads, phasedFraction }`.
  - `adaptiveSampling` (populated when `targets` is non-empty, `null` otherwise): `{ targetSpanBp, onTargetReads, onTargetBases, offTargetReads, offTargetBases, onTargetMeanLength, offTargetMeanLength, baseEnrichmentRatio }`.
- **Complexity:** $O(B_{\text{bam}} + R \log M_{\text{bed}})$ time, $O(M_{\text{bed}} + H_{\text{len}})$ RAM.

---

### 3.3 `moonwater.vcf-phase-stats@0.1.0`

**Purpose:** Deterministic, streaming closed-form phase-block QC calculator over plain-text VCF 4.2/4.3 files with `FORMAT/GT` and `FORMAT/PS` tags.

- **Core crate dependencies:** `moonwater-vcfio` only (`0` external crates).
- **Ports (`moonwater-stream-v1`):**
  - Input port `variants` (`semantic.variants.vcf-v1`).
  - Output port `summary` (`json.canonical-v1`).
- **Scientific Configuration (`schema.moonwater.vcf-phase-stats.v1`):**
  - `sample`: optional `string` (default `null` = first sample column if single-sample VCF; fails closed with `ambiguous_sample` if multi-sample VCF and `sample` is omitted — see Open Decision #3).
  - `passOnly`: `boolean` (default `true`; counts only `FILTER == "PASS"` or `"."` records when `true`).
  - `snpOnly`: `boolean` (default `false`; when `true`, restricts phasing statistics to biallelic/multiallelic SNVs `len(REF) == 1 && all(len(ALT) == 1)`).
  - `genomeLengthBp`: optional `u64` (default `null`; when provided, additionally reports exact `ng50Bp` alongside `n50Bp`).
- **Exact block definition (standard VCF 4.2/4.3 `PS` semantics):**
  - A site is a **phased heterozygous site** for the target sample if its `GT` uses `|` separator, is diploid with two distinct non-missing alleles (`a != b`), and carries an integer `FORMAT/PS` value (or belongs to the chromosome's implicit single-contig phase block if `PS` is absent — see Open Decision #4).
  - Each phase block `(chrom, ps)` spans `[min_pos, max_pos]` (span in bp = `max_pos - min_pos` for blocks with `>= 2` phased het sites; singleton blocks with 1 site have span `0` and are counted separately as `singletonBlocks`).
  - `n50Bp` is the exact weighted median block span over all multi-site blocks (`span > 0`): largest span `L` such that sum of spans `>= L` is `>= ceil(total_phased_span / 2)` (identical to `seq-stats` N50 tie-breaking).
- **Canonical JSON output:** Genome-wide totals (`totalHetSites`, `phasedHetSites`, `unphasedHetSites`, `phasedHetFraction`, `multiSiteBlocks`, `singletonBlocks`, `totalPhasedSpanBp`, `n50Bp`, `ng50Bp`, `maxBlockSpanBp`, `maxBlockVariants`) plus per-chromosome array in exact input/contig order.

---

## 4. Open Contract Decisions Requiring Maintainer Approval

Please confirm or override these four semantic choices before Wave B implementation begins:

1. **`bam-time-slice` — `@RG DT:` fallback when `runStartUtc` is omitted:**
   - **Recommended:** If `runStartUtc` is `null` in `elapsed_seconds` mode, parse `@RG DT:` across all `@RG` header lines; if all `@RG` lines agree on one unique `DT:` timestamp, use it; if `@RG DT:` is missing or multiple distinct `DT:` timestamps exist, fail closed (`missing_run_start` / `ambiguous_run_start`, exit code `2`). Never infer run start from the minimum `st:Z:` of the stream (which would break single-pass streaming).
2. **`bam-time-slice` — default `missingTagPolicy` when `st:Z:` is absent:**
   - **Recommended:** Default to `"reject"` (exit code `2`, `missing_st_tag`) to prevent silent read loss on BAMs that lack start timestamps, with explicit opt-in `"drop"` or `"keep"`.
3. **`vcf-phase-stats` — multi-sample VCF when `sample` is omitted:**
   - **Recommended:** Default to failing closed (`ambiguous_sample`, exit code `3`) when a VCF has `>= 2` sample columns and `sample` is `null`, requiring explicit sample selection (consistent with Constitution Article 4). Single-sample VCFs select the sole sample automatically when `sample` is `null`.
4. **`vcf-phase-stats` — phased `GT` (`0|1`) lacking `FORMAT/PS` (e.g., whole-chromosome statistical phasing):**
   - **Recommended:** Treat `|`-phased heterozygous sites without `FORMAT/PS` as belonging to a single implicit chromosome-wide phase set `(chrom, IMPLICIT_CHR_PS)` only when `allowImplicitChromBlock: true` (default `false`, where missing `PS` on a `|` het site is counted under `phasedWithoutPsSites` and excluded from `PS`-keyed block N50).

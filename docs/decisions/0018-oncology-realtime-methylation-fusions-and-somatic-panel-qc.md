# ADR-0018: Oncology Track — Real-Time Intraoperative Methylation Streaming, Chimeric Fusions & Targeted Somatic Panel Hardening

- **Date:** 2026-12-15
- **Status:** Accepted (Approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** Post-alignment deterministic microtools, curated recipes, and reproducible reference benchmark harnesses for clinical oncology modalities in LMIC and resource-constrained laboratories—specifically real-time Nanopore intraoperative methylation classification (`STURGEON` / `TUCAN` / `LAMPREY` / `OPTiC`-style), deterministic chimeric `SA:Z:` gene-fusion extraction (`NASVar` / RNA fusions), and targeted FFPE somatic panel QC/hardening
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 7 (Scientific Configuration and Models), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), and 12 (Versioning & Human Authority)

## 1. Context

Following `v1.2.0` browser-edge streaming (`PR #110`) and pure-Rust streaming BAM transforms (`PR #111`), domain review for **clinical oncology workflows in LMIC healthcare facilities** highlighted why targeted somatic panels (`50 MB – 2 GB`) and rapid Nanopore methylation classification (`bam-mod-pileup` → `mlp-infer`) are natural high-impact fits for Moonwater's zero-dependency, offline, zero-upload WASM/native architecture—while exposing three concrete deterministic capability gaps between Moonwater's current primitives and complete production oncology workflows:

1. **Real-Time Intraoperative Nanopore Methylation Loop (`STURGEON` / `TUCAN` / `LAMPREY` / `OPTiC`):**
   - Intraoperative tumor classification (e.g., CNS tumors, sarcomas, leukemias within ~45 minutes of biopsy) ingests sequential 1–2 minute Nanopore BAM batches as sequencing progresses. Re-scanning all prior BAMs from byte 0 on every tick wastes compute and breaks incremental updates, whereas `moonwater.bam-mod-pileup` emits an exact additive `(modCount, unmodCount)` count table that forms a **commutative monoid** under exact integer summation.
   - Downstream sparse Nanopore methylation classifiers require explicit 3-state `{-1, 0, +1}` bipolar encoding (distinguishing unmethylated `-1` from uncovered/missing `0` and methylated `+1`), temperature-calibrated softmax (`logits / T`), multi-submodel ensemble averaging inside a frozen `safetensors` file, and an explicit **abstention gate** (`minCoveredFeatures`, `minConfidence`, `minMargin`) so sparse early-biopsy runs (e.g., 5 min) explicitly report `abstained: true` instead of emitting a false confident call.
2. **Deterministic Chimeric / Gene-Fusion Extraction (RNA Fusions & `NASVar` Fusions/ITDs):**
   - Upstream aligners (`minimap2`, `STAR`) emit split/chimeric alignments via SAMv1 `SA:Z:` auxiliary tags and supplementary records (`0x800`). Downstream breakpoint clustering, orientation/strand canonicalization, and gene-pair annotation against `gff-to-bed` exon/gene models are purely deterministic post-alignment plumbing currently missing from the catalog.
3. **Targeted Somatic Panel & FFPE Hardening:**
   - Somatic oncology panels face low VAF (`1–5%`), `QUAL=.` somatic VCFs (`Mutect2`, `Strelka2`, `LoFreq`, `VarDict`, `ClairS`) relying on `FORMAT/AF` and `FORMAT/AD`, FFPE single-strand `C>T` / `8-oxoG` (`G>T`) deamination artifacts visible only when pileup counts are split by strand (`A+/A-`, `C+/C-`, `G+/G-`, `T+/T-`), actionable exon drop-out hidden by high mean depth, and Tumor–Normal sample swaps.

## 2. Decisions

### 2.1 Constitutional & Scope Boundaries (Non-Negotiable)

- **Upstream empirical engines stay upstream (Tier C boundary):** Moonwater does NOT rewrite Dorado, `minimap2`, `STAR`, `Mutect2`, `ClairS`, or statistical fusion callers. Moonwater owns only the deterministic post-alignment parsing, accumulation, annotation, filtering, frozen-model inference, and provenance layers.
- **Zero clinical weights shipped; `scientificValidation: "not-provided"`:** All fixtures and benchmark models are strictly synthetic non-clinical artifacts. Passing numerical parity (`< 1e-6`), monoid exactness, and differential tests never constitutes CAP/CLIA or clinical diagnostic validation (Constitution Articles 2 & 7).
- **Zero new external Rust crates in `Cargo.lock` & `#![forbid(unsafe_code)]`:** New scientific-core crates (such as `moonwater-mod-pileup-merge`) have **0 external dependencies**; BAM-reading tools reuse strictly `moonwater-bamio` (ADR-0004/ADR-0012 pure-Rust `flate2`).
- **Frozen `1.0.0` backwards compatibility:** All 32 frozen Tier A `1.0.0` tools keep identical default outputs byte-for-byte. New tools ship at **`0.1.0` (`maturity: "experimental"`)**, and additive options on `moonwater.mlp-infer@0.1.0` (and later `bam-allele-counts`, `bam-depth`, `vcf-filter`) preserve existing default outputs byte-for-byte.

### 2.2 Three Approved Phases (Delivered Incrementally via Separate Verified PRs)

#### Phase 1 — Real-Time Intraoperative Nanopore Methylation Loop & Benchmark Harness
1. **`moonwater.mod-pileup-merge@0.1.0` (`experimental`, 0 external deps, `#![forbid(unsafe_code)]`):**
   - Dedicated contract: [specs/tools/mod-pileup-merge-v1.md](../../specs/tools/mod-pileup-merge-v1.md).
   - Two-port streaming (`moonwater-abi-v2` + `moonwater-stream-v1`, `STREAM_PORT_ORDER = ["left", "right"]`) commutative monoid accumulator over `bam-mod-pileup` 8-column BED3+ pileups. Sums exact `(modCount, unmodCount)` per `(chrom, start, strand)`, enforces `validCov == modCount + unmodCount` fail-closed, guards against UCSC/Ensembl contig mismatches (`chromMismatchPolicy`), applies `minValidCov` on the merged counts, and recomputes exact 6-decimal round-half-to-even `modFraction` via `u128` arithmetic.
   - Guarantees `merge(empty, A) == A`, `merge(A, B) == merge(B, A)` (under canonical lexicographic ordering), `merge(merge(A, B), C) == merge(A, merge(B, C))`, and exact site-for-site equality with monolithic `bam-mod-pileup(chunk_1 ∪ chunk_2)`.
2. **Additive `moonwater.mlp-infer@0.1.0` (`experimental`) Intraoperative Classifier Ergonomics:**
   - Contract update: [specs/tools/mlp-infer-v1.md](../../specs/tools/mlp-infer-v1.md).
   - `featureEncoding`: `"raw"` (default, exact existing behavior) | `"bipolar_threshold"` (maps observed `>= bipolarThreshold` to `+1.0`, `< bipolarThreshold` to `-1.0`, and missing/`.` to `0.0` under `missingFeaturePolicy: "zero"`).
   - `bipolarThreshold`: finite `f64` (default `0.5`).
   - `temperature`: finite positive `f64` (default `1.0`), dividing logits by `temperature` prior to `softmax`.
   - `ensembleModels` (`array<array<LayerSpec>> | null`, default `null`, mutually exclusive with `layers`) + `ensembleAggregation` (`"mean_probabilities"` | `"mean_logits"`, default `"mean_probabilities"`): executes multiple frozen sub-networks packed in one `safetensors` artifact.
   - `abstention` (`null` default — omitting all abstention keys for byte-for-byte backwards compatibility — or `{minCoveredFeatures, minConfidence, minMargin}`): emits deterministic `coveredFeatureCount`, `confidence`, `topMargin`, `abstained`, and `abstentionReasons` on every prediction.
3. **Curated Recipe & Reproducible Intraoperative Benchmark Harness:**
   - `recipes/nanopore-intraoperative-methylation-step.json` (`moonwater.nanopore-intraoperative-methylation-step@0.1.0`, `experimental`): `bam-mod-pileup` (new batch) + `prior_pileup` → `mod-pileup-merge` → `bed-map` (against `bed-slop` CpG probes) → `mlp-infer` (bipolar + ensemble + temperature + abstention).
   - `validation/oncology/benchmark_intraoperative_methylation.py`: simulates a 9-batch (`5 min → 45 min`) Nanopore biopsy stream and verifies (a) exact monoid equivalence between incremental accumulation and monolithic `bam-mod-pileup`, (b) `< 1e-6` numerical parity against an independent pure-Python reference oracle across bipolar encoding, ensemble averaging, temperature scaling, and abstention gates, and (c) measured per-tick native CLI wall-clock latency and peak RSS.

#### Phase 2 — Deterministic Chimeric / Gene-Fusion Extraction (`NASVar` / RNA Fusions)
- `moonwater.bam-chimeric@0.1.0` (`experimental`, reusing `moonwater-bamio`): pure-Rust streaming SAMv1 `SA:Z:` / supplementary split-alignment breakpoint extractor with explicit MAPQ, clip-length, and minimum read-support thresholds, plus gene-pair annotation recipe composing `gff-to-bed` + `bam-chimeric`.

#### Phase 3 — Targeted Somatic Panel & FFPE Hardening
- Additive, default-preserving extensions for oncology panels:
  - `bam-allele-counts`: optional strand-split counts (`A+/A-`, `C+/C-`, `G+/G-`, `T+/T-`) to expose FFPE `C>T` / `8-oxoG` strand bias.
  - `bam-depth`: optional on-target read percentage (`onTargetReads / eligibleMappedReads`) and exon drop-out interval flags (`intervalsBelowDepth`).
  - `vcf-filter`: additive somatic `FORMAT/AF` / `FORMAT/AD` VAF and minimum alt-read filtering for `QUAL=.` somatic VCFs.
  - Tumor–Normal SNP fingerprinting concordance tool/recipe built on `bam-allele-counts` to catch sample swaps pre-upload.

## 3. Consequences

- **Real intraoperative streaming loop:** Clinics and oncology researchers can benchmark and verify an end-to-end 5 → 45 min Nanopore methylation loop with provable incremental monoid equivalence, sparse `{-1, 0, +1}` CpG handling, ensemble temperature calibration, and explicit abstention gates—100% offline in CLI, Python, or browser WASM.
- **ADR-0017 Waves 3D & 3E remain preserved:** Deterministic parallel BGZF (`--threads <N>`), `seq-trim` poly-G/Myers matching, and `.fai`/`.bai`/`.tbi`/`.csi` indexing stay explicitly tracked in [docs/roadmap.md](../roadmap.md) and are scheduled immediately after or interleaved with ADR-0018 phases.

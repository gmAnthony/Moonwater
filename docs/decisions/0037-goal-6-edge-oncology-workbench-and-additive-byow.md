# ADR-0037: Goal 6 — Deterministic Methylation Projection, cfDNA/sWGS Binning, Additive BYOW Inference, and Biological Null-Control Verification

- **Date:** 2026-12-30
- **Status:** Accepted (2026-12-30; all four §4 recommended defaults approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Milestone:** [Goal 6: Zero-upload edge oncology workbench & additive BYOW inference](https://github.com/gmAnthony/Moonwater/milestone/6)
- **Scope:** Three new microtools (`moonwater.mod-pileup-to-features@0.1.0` Tier A, `moonwater.bam-bin-counts@0.1.0` Tier A, and additive frozen-model BYOW primitive `moonwater.linear-infer@0.1.0` Tier B alongside `moonwater.mlp-infer@1.0.0`), `examples/byow-linear-export/`, browser OPFS live-progress workbench upgrades, the biological/statistical Null-Control Gauntlet, a published `0.5×/2.0×` Constant-Sensitivity Ledger, and extended Phase E long-read BAM recipe fusion (`bam-longread-qc`, `bam-bin-counts`, `bam-mod-pileup`).
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1, 2, 3, 4, 5, 6, 7 (Scientific Configuration and Models), 9, 10, 11, 12, and 13; [ADR-0014](0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md); [ADR-0018](0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md); [ADR-0025](0025-phase-e-bioinformatics-fusion-compiler.md).

---

## 1. Context

Moonwater already ships the low-level building blocks for local methylation and oncology pre-flight analysis (`bam-mod-pileup@1.0.0`, `mod-pileup-merge@1.0.0`, `bed-liftover@1.0.0`, `mlp-infer@1.0.0`), all executing offline in zero-import WebAssembly and single-binary CLI with zero clinical weights shipped. However, translational researchers and clinical-research laboratories evaluating zero-upload methylation classification, shallow whole-genome sequencing (sWGS) copy-number pre-flight, and cell-free DNA (cfDNA) fragmentomics still face three concrete gaps:

1. **No deterministic CpG/probe feature projector (`moonwater.mod-pileup-to-features`):** `bam-mod-pileup` emits bedMethyl rows, whereas `mlp-infer@1.0.0` (and other tabular bring-your-own-weights models) consume an ordered feature vector indexed by an explicit probe/CpG manifest (e.g., 450K/EPIC CpG probe coordinates with explicit missing-site masks and coverage thresholds). Today, users must write custom glue scripts to project bedMethyl pileups onto a fixed probe manifest and handle missing or low-coverage probes deterministically.
2. **No closed-form fixed-window BAM read-count & fragment-length binner (`moonwater.bam-bin-counts`):** Shallow-WGS and cfDNA liquid-biopsy workflows bin aligned reads into fixed genomic windows (e.g., 50 kb / 100 kb / 500 kb / 1 Mb) alongside optional GC-content/mappability masks and short/long fragment-length splits (e.g., `90–150 bp` vs. `151–220 bp` cfDNA ratios). `bam-depth` computes per-base coverage over small panel BEDs, not genome-wide fixed-window fragment binning.
3. **Single frozen-model architecture (`mlp-infer@1.0.0` only):** While Moonwater is explicitly **not** a general ML framework ([Roadmap Non-Goals](../roadmap.md#explicit-non-goals)), real-world open-source methylation and liquid-biopsy classifiers frequently publish frozen **masked linear/logistic models** (with missing-feature renormalization), **non-negative least squares (NNLS) cell-type/tissue deconvolution matrices**, or **compact gradient-boosted/random-forest tree ensembles**. Supporting a tiny, audited, zero-dependency additive BYOW primitive alongside `mlp-infer@1.0.0`—with mandatory abstention gates and zero shipped clinical weights—removes the last Python/PyTorch/scikit-learn runtime seam at the clinic edge.

### Constitutional Guardrail (Strict Non-Negotiable Boundary)

- **Zero clinical weights shipped:** Moonwater ships **only** synthetic toy fixtures for unit/conformance testing. Users supply their own externally validated model weights (`modelSha256` pinned in ADR-0008 receipts).
- **`scientificValidation: "not-provided"`:** All Goal 6 tools, recipes, and workbench views remain strictly software-verified components; assay accuracy and clinical Performance Qualification (PQ) always belong to the laboratory.
- **Zero new external crates:** `Cargo.lock` adds `0` new external dependencies; all arithmetic is `#![forbid(unsafe_code)]`, `f64` deterministic IEEE-754 (Constitution Article 5), and `0` WASM host imports.

---

## 2. Proposed Components

### 2.1 `moonwater.mod-pileup-to-features@0.1.0` (Tier A)

**Purpose:** Deterministic projection of bedMethyl pileup rows (`bam-mod-pileup` / `mod-pileup-merge` output) onto an ordered probe/CpG manifest (BED4+: `chrom`, `start`, `end`, `feature_id`), emitting a canonical feature table with explicit missing-site mask and coverage metadata directly consumable by `mlp-infer` and additive BYOW scorers.

- **Core crate dependencies:** `moonwater-bedio` only (`0` external crates).
- **Ports (`moonwater-stream-v1` + `moonwater-abi-v2`):**
  - Port `manifest` (`semantic.intervals.bed-v1`, ordered BED4+ probe/CpG manifest; duplicate `feature_id` rejected fail-closed).
  - Port `pileup` (`semantic.methylation.bedmethyl-v1`, bedMethyl rows).
  - Port order: `["manifest", "pileup"]`.
  - Output port `features` (`tsv` or `json` per explicit `outputFormat`).
- **Scientific Configuration (`schema.moonwater.mod-pileup-to-features.v1`):**
  - `minValidCoverage`: `u64` (default `1`; probes with total valid coverage `< minValidCoverage` are marked `missing = true`).
  - `aggregation`: `"weighted_beta"` (default: `sum(n_mod) / sum(n_valid)` across CpGs overlapping a probe) | `"binary_call"` (`1.0` if `weighted_beta >= binaryThreshold` else `0.0`).
  - `binaryThreshold`: `f64` (default `0.5`; validated finite in `[0.0, 1.0]`).
  - `missingPolicy`: `"mask_and_emit_na"` (default: emit `missingValue` + explicit `observed` mask column `0`/`1`) | `"impute_constant"` (requires explicit finite `imputeValue`) | `"reject"`.
  - `outputFormat`: `"tsv"` (default: `feature_id\tvalue\tobserved\tvalid_cov\tmod_count`) | `"mlp_tsv"` (header + single feature row compatible with `mlp-infer` `tsv` input) | `"json"`.
  - `minObservedFraction`: optional `f64` in `[0.0, 1.0]` (default `null`; if set and `observed / total < minObservedFraction`, emits explicit abstention/QC warning metadata or fails closed per `belowMinObservedPolicy`).
- **Determinism:** Exact integer summation (`u64`) of `n_mod` and `n_valid` per probe before a single final `f64` division `(n_mod as f64) / (n_valid as f64)`, eliminating accumulation-order drift across strand/row permutations.

---

### 2.2 `moonwater.bam-bin-counts@0.1.0` (Tier A)

**Purpose:** Single-pass streaming fixed-window read/fragment binner and cfDNA fragment-length QC over BGZF BAM files.

- **Core crate dependencies:** `moonwater-bamio` + `moonwater-bedio` (`0` new external crates).
- **Ports (`moonwater-stream-v1` + `moonwater-abi-v2`):**
  - Port `windows` (`semantic.intervals.bed-v1`, optional pre-annotated windows BED3+ with optional `gc` / `mappability` columns; if empty, uniform fixed-size bins of `binSizeBp` are generated directly from the BAM `@SQ` header!).
  - Port `alignments` (`semantic.alignments.bam-v1`, BGZF BAM).
  - Port order: `["windows", "alignments"]`.
  - Output port `bins` (canonical TSV: `chrom\tstart\tend\tcount\tshort_count\tlong_count\tshort_long_ratio` + optional `gc`/`mappability` passthrough).
- **Scientific Configuration (`schema.moonwater.bam-bin-counts.v1`):**
  - `binSizeBp`: `u64` (default `100_000`; used when `windows` port is empty; must be `>= 1000`).
  - `minMapq`: `u8` (default `20`).
  - `excludeFlags`: `u16` (default `0x0704`: unmapped, secondary, QC-fail, duplicate).
  - `pairedEndMode`: `"proper_first_in_pair"` (default for cfDNA fragmentomics: counts each proper pair once at fragment midpoint using `abs(TLEN)`) | `"all_reads"` (single-end / long-read midpoint counting).
  - `shortFragmentRange`: `[u32, u32]` (default `[90, 150]`, inclusive bp).
  - `longFragmentRange`: `[u32, u32]` (default `[151, 220]`, inclusive bp).
  - `maxFragmentLength`: `u32` (default `1000`; ignores implausible `abs(TLEN)` outliers in paired-end mode).

---

### 2.3 Additive Frozen-Model BYOW Inference Primitive (Tier B, alongside `mlp-infer@1.0.0`)

Following [ADR-0014](0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md) and Constitution Article 7, add **one or two narrowly scoped, closed-form frozen-model inference primitives** (never a general ONNX/autograd runtime) sharing `mlp-infer`'s strict `.safetensors` header parser, `modelSha256` receipt attestation, and abstention-gate schema:

- **Candidate A — `moonwater.linear-infer@0.1.0` (Masked Linear / Logistic / Softmax & NNLS Deconvolution):**
  - Evaluates $z = W x_{\text{obs}} + b$ over observed features (explicitly skipping `observed == 0` entries with optional missing-feature weight renormalization, matching sparse methylation classifiers that classify from 1–5% observed CpGs during real-time Nanopore runs!), followed by explicit `activation`: `"identity"` | `"sigmoid"` | `"softmax"`, plus optional **bounded active-set NNLS** (`min ||A w - y||_2^2` s.t. `w >= 0` for tissue/cell-type deconvolution with explicit deterministic pivot tie-breaking).
  - Supports **abstention gates**: `minObservedFeatures`, `minTopProbability`, `minTopMargin` → emits `"abstain": true` + explicit `abstainReasons[]` instead of a forced argmax label!
- **Candidate B — `moonwater.tree-infer@0.1.0` (Frozen Oblivious / Axis-Aligned Decision Tree Ensemble):**
  - Evaluates a pinned JSON/binary flat-array random forest or gradient-boosted tree ensemble (e.g., exported from `scikit-learn` / `xgboost` / `lightgbm` via an offline stdlib exporter script under `examples/byow-tree-export/`) with explicit missing-value branch routing (`default_left`), `f64` leaf summation, sigmoid/softmax link, and the same abstention gates.
- *(See Open Decision #1 in §4 on shipping Candidate A first vs. both Candidates A & B.)*

---

### 2.4 Biological Null-Control Gauntlet & Tier B Constant-Sensitivity Ledger

Complementing the syntax-level Ugly-Data Gauntlet (`validation/differential/ugly_data_gauntlet.py`):

1. **Biological / Statistical Null-Control Gauntlet (`validation/null-controls/run_null_controls.py`):**
   - **Pure-reference control:** Zero-modification BAM (`no-mods.bam`) and uniform-coverage diploid BAM MUST yield `0.0` modified fraction across all CpGs, flat bin-count variance (`CV == 0`), and `abstain: true` (or null class) under calibrated toy models.
   - **Depth-gradient control:** Subsampling the same BAM at `1×`, `5×`, `20×`, `50×` verifies monotone variance contraction and exact missing-site mask behavior as coverage drops below `minValidCoverage`.
   - **PCR-jackpot / duplicate-burst control:** Injecting 100× duplicate reads (`0x400` flagged) verifies exact invariance under `excludeFlags` (duplicates excluded) vs. explicit shift when duplicates are retained.
   - **Cross-sample / swapped-manifest control:** Shuffling probe manifest order verifies exact feature-ID equivariance (every output value follows its `feature_id` identically).
2. **Tier B Constant-Sensitivity Ledger (`docs/constant-sensitivity-ledger.md`):**
   - Automated script perturbing every default numeric threshold in Tier B primitives (`minValidCoverage`, `binaryThreshold`, `minTopProbability`, `minTopMargin`, `shortFragmentRange`, `minMapq`) by `0.5×` and `2.0×` on synthetic boundary fixtures and recording the exact discrete decision delta—making threshold sensitivity auditable rather than hidden ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees)).

---

### 2.5 Extended Phase E Single-Pass Long-Read Fusion & Browser Workbench

- Extend `moonwater compile-recipe` ([ADR-0025](0025-phase-e-bioinformatics-fusion-compiler.md)) to fuse single-pass long-read BAM recipes (e.g., `bam-cat` → `bam-index` + `bam-longread-qc` + `bam-mod-pileup` → `mod-pileup-to-features` → `linear-infer`) so each BGZF BAM block is inflated once under one ADR-0008 provenance receipt.
- Add an **OPFS crash-resumable live-progress view** on [moonwater.dev](https://moonwater.dev) showing per-batch streaming progress, observed-feature coverage, and abstention gate status (strictly adhering to `docs/design-system.md` and `scientificValidation: "not-provided"` labeling).

---

## 4. Resolved Contract Decisions (Approved 2026-12-30)

All four semantic choices were approved by the maintainer with the recommended defaults:

1. **Additive BYOW scope (`linear-infer` first, `tree-infer` deferred to Phase 6.2 — Approved):**
   - Ship **`moonwater.linear-infer@0.1.0`** (masked linear/logistic/softmax + optional bounded active-set NNLS deconvolution, HuggingFace `.safetensors` format matching `mlp-infer`) alongside `moonwater.mod-pileup-to-features@0.1.0` and `moonwater.bam-bin-counts@0.1.0` plus `examples/byow-linear-export/`. Defer `moonwater.tree-infer@0.1.0` to Phase 6.2 after burn-in.
2. **Abstention behavior on BYOW inference tools (Approved):**
   - Abstention (`minObservedFeatures`, `minTopProbability`, `minTopMargin`) exits with code **`0`** and emits `"abstain": true`, `"predictedClass": null`, and explicit `"abstainReasons": [...]` in canonical JSON (preserving raw probabilities/scores for auditability), rather than failing with exit code `2` (which is reserved for malformed inputs).
3. **`mod-pileup-to-features` multi-CpG probe aggregation (Approved):**
   - Default to `"weighted_beta"` (`sum(n_mod) / sum(n_valid)` across all bedMethyl sites overlapping a probe interval) rather than unweighted mean of per-CpG percentages, because weighted aggregation is strictly associative across incremental `mod-pileup-merge` batches.
4. **`bam-bin-counts` paired-end fragment midpoint coordinate (Approved):**
   - For proper pairs (`(flag & 0x2) != 0`, `(flag & 0x40) != 0`, `tlen != 0`), assign the fragment to the bin containing `pos + abs(tlen) / 2` (for `tlen > 0`) or `(pos + ref_len) - abs(tlen) / 2` (for `tlen < 0`), clamped to `[0, contig_len - 1]`, matching standard cfDNA midpoint binning while remaining strictly integer and streaming-safe.

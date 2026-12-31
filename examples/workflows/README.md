# Project Moonwater — OCI Containers & Workflow Engine Starter Modules

Drop-in container definitions and workflow modules for running Moonwater's
deterministic, zero-dependency Rust microtools and self-certifying ADR-0008
provenance receipts inside **Nextflow (nf-core DSL2)**, **Snakemake**, and
**WDL 1.1** (Cromwell / MiniWDL / Terra).

> **Scientific validation notice (Constitution Article 2):** Passing component
> conformance tests, container smoke tests, or recipe structural checks
> (`composition: "compatible"`) does **not** constitute biological or clinical
> validation (`scientificValidation: "not-provided"`). Whole-assay Performance
> Qualification (PQ) always belongs to the laboratory or study.

---

## 1. Two OCI Image Variants (Published to GHCR)

Every release builds and attests two multi-architecture (`linux/amd64`,
`linux/arm64`) OCI images from the repository root [`Dockerfile`](../../Dockerfile)
via [`.github/workflows/publish-oci.yml`](../../.github/workflows/publish-oci.yml):

| Tag | Base | Purpose | Shell included? |
| --- | --- | --- | --- |
| `ghcr.io/gmanthony/moonwater:<VERSION>` (`:latest`, `:<VERSION>-scratch`) | `FROM scratch` | Direct `docker run`, Kubernetes jobs, air-gapped & sandboxed AI-agent execution. Non-root UID `65532`, zero C libraries, zero shell attack surface. | **No** (`ENTRYPOINT ["/usr/local/bin/moonwater"]`) |
| `ghcr.io/gmanthony/moonwater:<VERSION>-workflow` (`:workflow`) | `alpine:3.21` + `bash` | **Nextflow / nf-core, Snakemake, WDL, and Apptainer/Singularity.** Exposes `moonwater` on `$PATH` with `/bin/bash` and no `ENTRYPOINT` override so workflow task wrappers run natively. | **Yes** (`/bin/bash`, `/bin/sh`) |

### Verify Container Provenance Before Running

Multi-arch manifests are signed via GitHub Actions OIDC SLSA build provenance
(`actions/attest-build-provenance`, zero static keys):

```bash
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.7.0 --owner gmAnthony
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.7.0-workflow --owner gmAnthony
```

### Pull for HPC (Apptainer / Singularity)

```bash
apptainer pull moonwater-1.7.0-workflow.sif docker://ghcr.io/gmanthony/moonwater:1.7.0-workflow
```

### Build Locally from Source

```bash
# Minimal zero-shell FROM scratch image (default target)
docker build --target scratch -t moonwater:local-scratch .

# Workflow-engine image (Nextflow / Snakemake / WDL)
docker build --target workflow -t moonwater:local-workflow .
```

---

## 2. Included Drop-In Modules

- **Nextflow / nf-core DSL2 ([`nextflow/`](nextflow/)):**
  - `modules/moonwater/bam_stats/main.nf` — `MOONWATER_BAM_STATS` single-tool process emitting `<prefix>.bam-stats.json`, `<prefix>.bam-stats.receipt.json`, and `versions.yml`.
  - `modules/moonwater/run_recipe/main.nf` — `MOONWATER_RUN_RECIPE` multi-port DAG recipe runner forwarding `--threads ${task.cpus}` and verifying the ADR-0008 SHA-256 receipt before task exit.
  - `modules/moonwater/bam_longread_qc/main.nf`, `modules/moonwater/bam_bin_counts/main.nf`, `modules/moonwater/vcf_phase_stats/main.nf`, `modules/moonwater/methylation_byow/main.nf` — Goal 5/6 single-container modules for long-read adaptive-sampling QC, cfDNA fixed-window binning, VCF phasing QC, and methylation projection + additive BYOW linear inference.
  - `subworkflows/moonwater/preflight_qc/main.nf` — `MOONWATER_PREFLIGHT_QC` copy-pasteable `nf-core` DSL2 subworkflow composing all four pre-flight QC gates (`MOONWATER_FASTQ_PAIR_CHECK`, `MOONWATER_FASTQ_QC_BUNDLE`, `MOONWATER_BAM_PANEL_QC`, and `MOONWATER_CLINICAL_PANEL_VCF_QC`) with `take:`, `emit:`, `versions.yml`, and offline `verify-receipt` checks.
  - `subworkflows/moonwater/longread_oncology_glue/main.nf` — `MOONWATER_LONGREAD_ONCOLOGY_GLUE` composable `nf-core` DSL2 subworkflow bracketing external Tier C aligners/callers (`Dorado`, `minimap2`, `DeepVariant`, `Mutect2`) with verified ADR-0008 receipts and zero shipped clinical weights.
  - `main.nf` & `nextflow.config` — ready-to-adapt panel QC pipeline with `docker`, `singularity`, `apptainer`, and `local` profiles.
- **Snakemake 8+ ([`snakemake/`](snakemake/)):**
  - `Snakefile` & `config.yaml` — container-pinned rules (`container: "docker://ghcr.io/gmanthony/moonwater:1.7.0-workflow"`) running `moonwater.bam-stats`, `moonwater.vcf-filter`, and `moonwater.clinical-panel-vcf-qc` with ADR-0008 receipt verification.
  - `preflight_qc.smk` — modular `include:`-ready ruleset covering all four pre-flight QC gates, offline `verify-receipt` checks, and `moonwater_preflight_qc_manifest` (writes `results/{sample}.preflight-manifest.json` with SHA-256 digests and `"scientificValidation": "not-provided"`).
  - `longread_oncology_glue.smk` — modular `include:`-ready Goal 5/6 ruleset covering `bam-longread-qc`, `bam-bin-counts`, `vcf-phase-stats`, `bam-mod-pileup` → `mod-pileup-to-features` → `linear-infer` (BYOW), offline `verify-receipt` checks, and `moonwater_longread_oncology_manifest`.
- **WDL 1.0 / 1.1 ([`wdl/`](wdl/)):**
  - `moonwater_panel_qc.wdl` & `inputs.example.json` — valid WDL 1.1 workflow for Cromwell, MiniWDL, and Terra (`runtime { docker: "ghcr.io/gmanthony/moonwater:1.7.0-workflow" }`) emitting verified outputs and receipts.
  - `moonwater_preflight_qc.wdl` — `MoonwaterPreflightQc` WDL 1.1 subworkflow composing `FastqPairCheck`, `FastqQcBundle`, `BamPanelQc`, and `ClinicalPanelVcfQc` with `runtime { docker: container_image }` and verified ADR-0008 receipt outputs.
  - `moonwater_longread_oncology_glue.wdl` — `MoonwaterLongreadOncologyGlue` WDL 1.0 workflow and six tasks (`BamLongreadQc`, `BamBinCounts`, `VcfPhaseStats`, `BamModPileup`, `ModPileupToFeatures`, `LinearInfer`) pinned to `ghcr.io/gmanthony/moonwater:1.7.0-workflow` with verified ADR-0008 receipts.

---

## 3. Drop-In Pre-Flight QC Subworkflows

Clinical and production pipelines can drop in the four deterministic pre-flight
QC gates ahead of alignment or variant interpretation:

| Gate | Tool / Recipe | Key Safeguard |
| --- | --- | --- |
| 1. Paired-end FASTQ lockstep check | `moonwater.fastq-pair-check@1.0.0` | Catches swapped R1/R2 mates, ID mismatches, and truncated reads (`mismatchPolicy: "reject"` default) |
| 2. Single-pass FASTQ QC bundle | `recipes/fastq-qc-bundle.json` | 1-to-3 fan-out (`seq-filter` → `seq-stats` + `seq-qual` + `seq-kmer`) into canonical JSON |
| 3. BAM alignment & target panel QC | `moonwater.bam-stats@1.0.0` + `moonwater.bam-depth@1.0.0` | Exact `samtools`-compatible flagstat/idxstats + per-base panel depth, `includePanelQc: true`, `dropoutDepth: 10`, and silent `chr1`/`1` mismatch rejection |
| 4. Clinical panel VCF QC | `recipes/clinical-panel-vcf-qc.json` | Multi-port DAG (`vcf-filter` + `bed-merge` → `vcf-bed-intersect` → `vcf-stats`) |

Every gate runs `moonwater verify-receipt` offline before task exit so corrupt,
tampered, or mismatched artifacts fail closed.

### Nextflow (`nf-core` DSL2)

Copy `examples/workflows/nextflow/subworkflows/moonwater/preflight_qc/main.nf`
into your pipeline's `subworkflows/moonwater/preflight_qc/main.nf`:

```groovy
include { MOONWATER_PREFLIGHT_QC } from './subworkflows/moonwater/preflight_qc/main'

MOONWATER_PREFLIGHT_QC (
    ch_fastq_pairs,   // [ val(meta), path(r1), path(r2) ]
    ch_fastq_reads,   // [ val(meta), path(reads) ]
    ch_bam_panel,     // [ val(meta), path(bam), path(panel) ]
    ch_vcf_panel,     // [ val(meta), path(variants), path(panel) ]
    file("${projectDir}/recipes/fastq-qc-bundle.json", checkIfExists: true),
    file("${projectDir}/recipes/clinical-panel-vcf-qc.json", checkIfExists: true),
)
```

Pass recipe JSON inputs as value channels (such as `file(...)` or `.first()`)
so every sample reuses the sealed recipe definitions. Configure optional tool
settings via `task.ext.*` (`id_matching`, `mismatch_policy`, `require_bgzf_eof`,
`min_mapq`, `dropout_depth`, `depth_thresholds`, `count_deletions`,
`include_panel_qc`, `chrom_mismatch_policy`).

### Snakemake 8+

Place `include:` after your primary `rule all:` in your `Snakefile`:

```python
rule all:
    input:
        expand("results/{sample}.preflight-manifest.json", sample=config["samples"]),

include: "examples/workflows/snakemake/preflight_qc.smk"
```

Required `config.yaml` entries: `moonwater_container`, `fastq_qc_recipe_json`,
`vcf_qc_recipe_json`, `panel_bed`, and `samples.<id>.{r1,r2,bam,vcf}` (optional
`fastq` overrides `r1` for `moonwater_fastq_qc_bundle`). The aggregator rule
`moonwater_preflight_qc_manifest` executes on host Python (no Python needed
inside the Alpine workflow image) and writes SHA-256 digests for all five QC
outputs and receipts with `"scientificValidation": "not-provided"`.

### WDL 1.1 (Cromwell / MiniWDL / Terra)

Import `examples/workflows/wdl/moonwater_preflight_qc.wdl` into your parent
workflow or run `MoonwaterPreflightQc` directly with `fastq_qc_recipe_json`
(`recipes/fastq-qc-bundle.json`), `vcf_qc_recipe_json`
(`recipes/clinical-panel-vcf-qc.json`), and `container_image` pinned to
`ghcr.io/gmanthony/moonwater:1.7.0-workflow`. Optional `qc_reads_fastq` defaults
to `r1_fastq`.

---

## 4. Drop-In Goal 5/6 Long-Read & Oncology Glue Subworkflows

These modules replace multi-container `samtools`/`bcftools`/`bedtools` glue
steps bracketing external Tier C basecallers, aligners, and empirical callers
(`Dorado`, `minimap2`, `DeepVariant`, `Mutect2`) under offline-verified
ADR-0008 provenance receipts:

| Step | Pinned Tool | Role |
| --- | --- | --- |
| 1. Long-read & adaptive-sampling QC | `moonwater.bam-longread-qc@0.1.0` | Hybrid-histogram N50/N90, length-threshold yield, `HP`/`PS` phasing fractions, and BED3+ on-target enrichment |
| 2. Fixed-window BAM & cfDNA binning | `moonwater.bam-bin-counts@0.1.0` | Uniform `@SQ` tiling or annotated GC/mappability BED3+ window counts with short/long cfDNA fragment ratios |
| 3. Phased VCF QC | `moonwater.vcf-phase-stats@0.1.0` | Genome-wide and per-chromosome phased heterozygous fractions, `FORMAT/PS` block spans, and exact N50/NG50 |
| 4a. Base-modification pileup | `moonwater.bam-mod-pileup@1.0.0` | Exact streaming SAMv1 `MM`/`ML` 5mC/5hmC/6mA pileup into 8-column bedMethyl |
| 4b. Probe-manifest feature projection | `moonwater.mod-pileup-to-features@0.1.0` | Exact `u64` weighted-beta projection onto an ordered BED4+ CpG/probe manifest with explicit missing-site masks |
| 4c. Additive BYOW linear inference | `moonwater.linear-infer@0.1.0` | Frozen-model masked linear/softmax or Lawson-Hanson NNLS runner over user-supplied `.safetensors` (`modelSha256` embedded) |

> **Zero clinical weights & honest validation boundary:** Moonwater ships **zero**
> clinical or diagnostic model weights. Users supply their own frozen
> `.safetensors` weights (BYOW), and every inference output and manifest carries
> `scientificValidation: "not-provided"`. Experimental `0.1.0` tools remain
> subject to pre-`1.0.0` contract graduation; whole-assay Performance
> Qualification (PQ) belongs exclusively to the laboratory or study.

- **Nextflow (`nf-core` DSL2):** Include `MOONWATER_LONGREAD_ONCOLOGY_GLUE` from `nextflow/subworkflows/moonwater/longread_oncology_glue/main.nf` (or any single process from `nextflow/modules/moonwater/{bam_longread_qc,bam_bin_counts,vcf_phase_stats,methylation_byow}/main.nf`).
- **Snakemake 8+:** `include: "examples/workflows/snakemake/longread_oncology_glue.smk"` after `rule all:`; emits per-step outputs/receipts plus `results/{sample}.longread-oncology-manifest.json` (`"clinicalWeightsShipped": false`, `"scientificValidation": "not-provided"`).
- **WDL 1.0:** Import `examples/workflows/wdl/moonwater_longread_oncology_glue.wdl` and call `MoonwaterLongreadOncologyGlue` (or individual tasks) with `container_image` pinned to `ghcr.io/gmanthony/moonwater:1.7.0-workflow`.

---

## 5. Verifying the Modules Against a Local Binary or Container

Run the automated module contract & native CLI E2E test (validates all
Nextflow, Snakemake, and WDL definitions against `crates/*/moonwater-tool.json`
and `recipes/*.json`, then executes every Pre-Flight QC gate and every Goal 5/6
Long-Read & Oncology Glue command—including the 3-step methylation BYOW chain—and
offline `verify-receipt --json` checks against sealed fixtures from
`web/public/catalog/snapshot.json`):

```bash
PYTHONDONTWRITEBYTECODE=1 python3 examples/workflows/test_workflows.py --cli-bin target/release/moonwater
```

To also verify both `scratch` and `workflow` Docker images end-to-end:

```bash
PYTHONDONTWRITEBYTECODE=1 python3 examples/workflows/test_workflows.py \
  --scratch-image moonwater:local-scratch \
  --workflow-image moonwater:local-workflow
```


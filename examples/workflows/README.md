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
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.2.0 --owner gmAnthony
gh attestation verify oci://ghcr.io/gmanthony/moonwater:1.2.0-workflow --owner gmAnthony
```

### Pull for HPC (Apptainer / Singularity)

```bash
apptainer pull moonwater-1.2.0-workflow.sif docker://ghcr.io/gmanthony/moonwater:1.2.0-workflow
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
  - `main.nf` & `nextflow.config` — ready-to-adapt panel QC pipeline with `docker`, `singularity`, `apptainer`, and `local` profiles.
- **Snakemake 8+ ([`snakemake/`](snakemake/)):**
  - `Snakefile` & `config.yaml` — container-pinned rules (`container: "docker://ghcr.io/gmanthony/moonwater:1.2.0-workflow"`) running `moonwater.bam-stats`, `moonwater.vcf-filter`, and `moonwater.clinical-panel-vcf-qc` with ADR-0008 receipt verification.
- **WDL 1.1 ([`wdl/`](wdl/)):**
  - `moonwater_panel_qc.wdl` & `inputs.example.json` — valid WDL 1.1 workflow for Cromwell, MiniWDL, and Terra (`runtime { docker: "ghcr.io/gmanthony/moonwater:1.2.0-workflow" }`) emitting verified outputs and receipts.

---

## 3. Verifying the Modules Against a Local Container

Run the automated module contract & container smoke test (verifies Nextflow,
Snakemake, and WDL definitions against `moonwater list --json` and executes the
exact module commands inside both `scratch` and `workflow` Docker images):

```bash
python3 examples/workflows/test_workflows.py \
  --scratch-image moonwater:local-scratch \
  --workflow-image moonwater:local-workflow
```

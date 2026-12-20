"""
Project Moonwater — Modular Pre-Flight QC Ruleset (Snakemake 8+)

Include-ready Snakemake rules covering all four deterministic pre-flight QC
gates with offline ADR-0008 SHA-256 provenance receipt verification plus a
per-sample aggregated manifest:
  1. moonwater_fastq_pair_check      (moonwater.fastq-pair-check@1.0.0)
  2. moonwater_fastq_qc_bundle       (recipes/fastq-qc-bundle.json)
  3. moonwater_bam_panel_qc          (moonwater.bam-stats@1.0.0 + moonwater.bam-depth@1.0.0)
  4. moonwater_clinical_panel_vcf_qc (recipes/clinical-panel-vcf-qc.json)
  5. moonwater_preflight_qc_manifest (aggregated SHA-256 manifest JSON)

Usage inside an existing Snakefile (place `include:` after your `rule all:`):
  include: "examples/workflows/snakemake/preflight_qc.smk"

Required `config.yaml` keys:
  moonwater_container: "docker://ghcr.io/gmanthony/moonwater:1.4.0-workflow"
  fastq_qc_recipe_json: "recipes/fastq-qc-bundle.json"
  vcf_qc_recipe_json: "recipes/clinical-panel-vcf-qc.json"
  panel_bed: "panel.bed"
  samples:
    sample01:
      r1: "data/sample01_R1.fq"
      r2: "data/sample01_R2.fq"
      # Optional override for fastq-qc-bundle (defaults to r1)
      # fastq: "data/sample01_R1.fq"
      bam: "data/sample01.bam"
      vcf: "data/sample01.vcf"

Scientific validation notice (Constitution Article 2):
Passing component conformance or pre-flight QC gates does NOT constitute
clinical or biological validation (`scientificValidation: "not-provided"`).
Whole-assay Performance Qualification (PQ) belongs to the laboratory.
"""

import hashlib
import json
import pathlib

MOONWATER_PREFLIGHT_CONTAINER = config.get(
    "moonwater_container",
    "docker://ghcr.io/gmanthony/moonwater:1.4.0-workflow",
)
PREFLIGHT_SAMPLES = config.get("samples", {})
PREFLIGHT_PANEL_BED = config.get("panel_bed", "panel.bed")
PREFLIGHT_FASTQ_QC_RECIPE = config.get(
    "fastq_qc_recipe_json", "recipes/fastq-qc-bundle.json"
)
PREFLIGHT_VCF_QC_RECIPE = config.get(
    "vcf_qc_recipe_json", "recipes/clinical-panel-vcf-qc.json"
)
PREFLIGHT_ID_MATCHING = config.get("id_matching", "illumina")
PREFLIGHT_MISMATCH_POLICY = config.get("mismatch_policy", "reject")
PREFLIGHT_REQUIRE_BGZF_EOF = "true" if config.get("require_bgzf_eof", False) else "false"
PREFLIGHT_PRIMARY_ONLY = "true" if config.get("primary_only", True) else "false"
PREFLIGHT_COUNT_DELETIONS = "true" if config.get("count_deletions", False) else "false"
PREFLIGHT_INCLUDE_PANEL_QC = "true" if config.get("include_panel_qc", True) else "false"
PREFLIGHT_CHROM_MISMATCH = config.get("chrom_mismatch_policy", "reject")
PREFLIGHT_MIN_MAPQ = int(config.get("min_mapq", 0))
PREFLIGHT_DROPOUT_DEPTH = int(config.get("dropout_depth", 10))
PREFLIGHT_DEPTH_THRESHOLDS = config.get("depth_thresholds", [1, 10, 20, 30])
PREFLIGHT_THREADS = int(config.get("threads", 2))
PREFLIGHT_OUTDIR = config.get("preflight_outdir", "results")


def _preflight_thresholds_json() -> str:
    return json.dumps([int(t) for t in PREFLIGHT_DEPTH_THRESHOLDS], separators=(",", ":"))


rule moonwater_preflight_qc_all:
    input:
        expand(f"{PREFLIGHT_OUTDIR}/{{sample}}.preflight-manifest.json", sample=PREFLIGHT_SAMPLES),


rule moonwater_fastq_pair_check:
    input:
        r1=lambda wc: PREFLIGHT_SAMPLES[wc.sample]["r1"],
        r2=lambda wc: PREFLIGHT_SAMPLES[wc.sample]["r2"],
    output:
        report=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-pair-check.json",
        receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-pair-check.receipt.json",
    params:
        id_matching=PREFLIGHT_ID_MATCHING,
        mismatch_policy=PREFLIGHT_MISMATCH_POLICY,
    container:
        MOONWATER_PREFLIGHT_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.fastq-pair-check@1.0.0 \
            --config '{{"idMatching":"{params.id_matching}","mismatchPolicy":"{params.mismatch_policy}"}}' \
            --input-port "r1={input.r1}" \
            --input-port "r2={input.r2}" \
            --output "{output.report}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --input-port "r1={input.r1}" \
            --input-port "r2={input.r2}" \
            --output "{output.report}" > /dev/null
        """


rule moonwater_fastq_qc_bundle:
    input:
        reads=lambda wc: PREFLIGHT_SAMPLES[wc.sample].get(
            "fastq", PREFLIGHT_SAMPLES[wc.sample]["r1"]
        ),
        recipe=PREFLIGHT_FASTQ_QC_RECIPE,
    output:
        bundle=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-qc-bundle.json",
        receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-qc-bundle.receipt.json",
    threads: PREFLIGHT_THREADS
    container:
        MOONWATER_PREFLIGHT_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater check-recipe "{input.recipe}" > /dev/null
        moonwater run-recipe "{input.recipe}" \
            --input "{input.reads}" \
            --threads {threads} \
            --output "{output.bundle}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --recipe "{input.recipe}" \
            --input "{input.reads}" \
            --output "{output.bundle}" \
            --threads {threads} > /dev/null
        """


rule moonwater_bam_panel_qc:
    input:
        bam=lambda wc: PREFLIGHT_SAMPLES[wc.sample]["bam"],
        panel=PREFLIGHT_PANEL_BED,
    output:
        stats=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-stats.json",
        stats_receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-stats.receipt.json",
        depth=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-depth.json",
        depth_receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-depth.receipt.json",
    params:
        require_eof=PREFLIGHT_REQUIRE_BGZF_EOF,
        primary_only=PREFLIGHT_PRIMARY_ONLY,
        count_deletions=PREFLIGHT_COUNT_DELETIONS,
        include_panel_qc=PREFLIGHT_INCLUDE_PANEL_QC,
        chrom_mismatch=PREFLIGHT_CHROM_MISMATCH,
        min_mapq=PREFLIGHT_MIN_MAPQ,
        dropout_depth=PREFLIGHT_DROPOUT_DEPTH,
        depth_thresholds=_preflight_thresholds_json(),
    container:
        MOONWATER_PREFLIGHT_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.bam-stats@1.0.0 \
            --config '{{"requireBgzfEof":{params.require_eof}}}' \
            --input "{input.bam}" \
            --output "{output.stats}" \
            --receipt "{output.stats_receipt}"
        moonwater verify-receipt "{output.stats_receipt}" \
            --input "{input.bam}" \
            --output "{output.stats}" > /dev/null

        moonwater run moonwater.bam-depth@1.0.0 \
            --config '{{"chromMismatchPolicy":"{params.chrom_mismatch}","countDeletions":{params.count_deletions},"depthThresholds":{params.depth_thresholds},"dropoutDepth":{params.dropout_depth},"includePanelQc":{params.include_panel_qc},"minMapq":{params.min_mapq},"primaryOnly":{params.primary_only},"requireBgzfEof":{params.require_eof}}}' \
            --input-port "alignments={input.bam}" \
            --input-port "targets={input.panel}" \
            --output "{output.depth}" \
            --receipt "{output.depth_receipt}"
        moonwater verify-receipt "{output.depth_receipt}" \
            --input-port "alignments={input.bam}" \
            --input-port "targets={input.panel}" \
            --output "{output.depth}" > /dev/null
        """


rule moonwater_clinical_panel_vcf_qc:
    input:
        variants=lambda wc: PREFLIGHT_SAMPLES[wc.sample]["vcf"],
        panel=PREFLIGHT_PANEL_BED,
        recipe=PREFLIGHT_VCF_QC_RECIPE,
    output:
        summary=f"{PREFLIGHT_OUTDIR}/{{sample}}.panel-vcf-qc.json",
        receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.panel-vcf-qc.receipt.json",
    threads: PREFLIGHT_THREADS
    container:
        MOONWATER_PREFLIGHT_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater check-recipe "{input.recipe}" > /dev/null
        moonwater run-recipe "{input.recipe}" \
            --input-port "variants={input.variants}" \
            --input-port "panel={input.panel}" \
            --threads {threads} \
            --output "{output.summary}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --recipe "{input.recipe}" \
            --input-port "variants={input.variants}" \
            --input-port "panel={input.panel}" \
            --output "{output.summary}" \
            --threads {threads} > /dev/null
        """


rule moonwater_preflight_qc_manifest:
    input:
        fastq_pair_report=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-pair-check.json",
        fastq_pair_receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-pair-check.receipt.json",
        fastq_qc_bundle=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-qc-bundle.json",
        fastq_qc_receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.fastq-qc-bundle.receipt.json",
        bam_stats=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-stats.json",
        bam_stats_receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-stats.receipt.json",
        bam_depth=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-depth.json",
        bam_depth_receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.bam-depth.receipt.json",
        vcf_qc_summary=f"{PREFLIGHT_OUTDIR}/{{sample}}.panel-vcf-qc.json",
        vcf_qc_receipt=f"{PREFLIGHT_OUTDIR}/{{sample}}.panel-vcf-qc.receipt.json",
    output:
        manifest=f"{PREFLIGHT_OUTDIR}/{{sample}}.preflight-manifest.json",
    run:
        def sha256_file(path_str: str) -> str:
            return hashlib.sha256(pathlib.Path(path_str).read_bytes()).hexdigest()

        gates = {
            "fastqPairCheck": {
                "ref": "moonwater.fastq-pair-check@1.0.0",
                "output": input.fastq_pair_report,
                "outputSha256": sha256_file(input.fastq_pair_report),
                "receipt": input.fastq_pair_receipt,
                "receiptSha256": sha256_file(input.fastq_pair_receipt),
            },
            "fastqQcBundle": {
                "ref": "moonwater.fastq-qc-bundle@1.0.0",
                "output": input.fastq_qc_bundle,
                "outputSha256": sha256_file(input.fastq_qc_bundle),
                "receipt": input.fastq_qc_receipt,
                "receiptSha256": sha256_file(input.fastq_qc_receipt),
            },
            "bamStats": {
                "ref": "moonwater.bam-stats@1.0.0",
                "output": input.bam_stats,
                "outputSha256": sha256_file(input.bam_stats),
                "receipt": input.bam_stats_receipt,
                "receiptSha256": sha256_file(input.bam_stats_receipt),
            },
            "bamDepth": {
                "ref": "moonwater.bam-depth@1.0.0",
                "output": input.bam_depth,
                "outputSha256": sha256_file(input.bam_depth),
                "receipt": input.bam_depth_receipt,
                "receiptSha256": sha256_file(input.bam_depth_receipt),
            },
            "clinicalPanelVcfQc": {
                "ref": "moonwater.clinical-panel-vcf-qc@1.0.0",
                "output": input.vcf_qc_summary,
                "outputSha256": sha256_file(input.vcf_qc_summary),
                "receipt": input.vcf_qc_receipt,
                "receiptSha256": sha256_file(input.vcf_qc_receipt),
            },
        }
        manifest = {
            "schemaVersion": "1",
            "sample": wildcards.sample,
            "scientificValidation": "not-provided",
            "gates": gates,
        }
        pathlib.Path(output.manifest).write_text(
            json.dumps(manifest, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )

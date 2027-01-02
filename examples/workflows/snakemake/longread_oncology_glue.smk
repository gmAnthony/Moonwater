"""
Project Moonwater — Modular Long-Read & Oncology Glue Ruleset (Snakemake 8+)

Include-ready Snakemake rules covering Goal 5/6 deterministic long-read
adaptive-sampling QC, cfDNA fixed-window fragment binning, phased VCF QC, and
methylation projection into user-supplied BYOW linear inference. Replaces
multi-container `samtools`/`bcftools`/`bedtools` glue steps bracketing external
Tier C basecallers, aligners, and empirical callers (`Dorado`, `minimap2`,
`DeepVariant`, `Mutect2`) with offline-verified ADR-0008 SHA-256 receipts:
  1. moonwater_bam_longread_qc           (moonwater.bam-longread-qc@0.1.0)
  2. moonwater_bam_bin_counts            (moonwater.bam-bin-counts@0.1.0)
  3. moonwater_vcf_phase_stats           (moonwater.vcf-phase-stats@0.1.0)
  4. moonwater_bam_mod_pileup            (moonwater.bam-mod-pileup@1.0.0)
  5. moonwater_mod_pileup_to_features    (moonwater.mod-pileup-to-features@0.1.0)
  6. moonwater_linear_infer              (moonwater.linear-infer@0.1.0, BYOW)
  7. moonwater_longread_oncology_manifest (aggregated SHA-256 manifest JSON)

Usage inside an existing Snakefile (place `include:` after your `rule all:`):
  include: "examples/workflows/snakemake/longread_oncology_glue.smk"

Required `config.yaml` keys:
  moonwater_container: "docker://ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  targets_bed: "panel/adaptive-targets.bed"
  windows_bed: "panel/cfdna-windows.bed"
  manifest_bed: "panel/cpg-manifest.bed"
  byow_model_safetensors: "models/lab-frozen-linear.safetensors"
  samples:
    sample01:
      longread_bam: "data/sample01.longread.bam"
      # Optional overrides (default to longread_bam):
      # cfdna_bam: "data/sample01.cfdna.bam"
      # mod_bam: "data/sample01.mod.bam"
      phased_vcf: "data/sample01.phased.vcf"

Zero shipped clinical weights & scientific validation notice (Constitution Article 2):
Moonwater ships ZERO clinical or diagnostic model weights. Users supply their
own frozen `.safetensors` weights (BYOW). Passing component conformance or glue
receipt checks does NOT constitute clinical or biological validation
(`scientificValidation: "not-provided"`). Whole-assay Performance Qualification
(PQ) belongs to the laboratory.
"""

import hashlib
import json
import pathlib

MOONWATER_LONGREAD_CONTAINER = config.get(
    "moonwater_container",
    "docker://ghcr.io/gmanthony/moonwater:1.8.0-workflow",
)
LONGREAD_SAMPLES = config.get("samples", {})
LONGREAD_TARGETS_BED = config.get("targets_bed", "targets.bed")
LONGREAD_WINDOWS_BED = config.get("windows_bed", "windows.bed")
LONGREAD_MANIFEST_BED = config.get("manifest_bed", "manifest.bed")
LONGREAD_BYOW_MODEL = config.get("byow_model_safetensors", "model.safetensors")
LONGREAD_OUTDIR = config.get("longread_outdir", "results")

# bam-longread-qc@0.1.0 settings
LR_CHROM_MISMATCH = config.get("longread_chrom_mismatch_policy", "reject")
LR_INCLUDE_SECONDARY = "true" if config.get("longread_include_secondary", False) else "false"
LR_INCLUDE_SUPPLEMENTARY = (
    "true" if config.get("longread_include_supplementary", False) else "false"
)
LR_LENGTH_THRESHOLDS = config.get(
    "longread_length_thresholds", [1000, 5000, 10000, 20000, 50000, 100000]
)
LR_MIN_MAPQ = int(config.get("longread_min_mapq", 0))
LR_MIN_TARGET_OVERLAP_BP = int(config.get("longread_min_target_overlap_bp", 1))
LR_REQUIRE_BGZF_EOF = "true" if config.get("require_bgzf_eof", False) else "false"

# bam-bin-counts@0.1.0 settings
BIN_SIZE_BP = int(config.get("bin_size_bp", 100000))
BIN_CHROM_MISMATCH = config.get("bin_chrom_mismatch_policy", "reject")
BIN_EXCLUDE_FLAGS = int(config.get("bin_exclude_flags", 1796))
BIN_LONG_FRAGMENT_RANGE = config.get("bin_long_fragment_range", [151, 220])
BIN_MAX_FRAGMENT_LENGTH = int(config.get("bin_max_fragment_length", 1000))
BIN_MIN_MAPQ = int(config.get("bin_min_mapq", 20))
BIN_PAIRED_END_MODE = config.get("bin_paired_end_mode", "proper_first_in_pair")
BIN_SHORT_FRAGMENT_RANGE = config.get("bin_short_fragment_range", [90, 150])

# vcf-phase-stats@0.1.0 settings
PHASE_ALLOW_IMPLICIT = (
    "true" if config.get("phase_allow_implicit_chrom_block", False) else "false"
)
PHASE_GENOME_LENGTH_BP = config.get("phase_genome_length_bp", None)
PHASE_PASS_ONLY = "true" if config.get("phase_pass_only", True) else "false"
PHASE_SAMPLE = config.get("phase_sample", None)
PHASE_SNP_ONLY = "true" if config.get("phase_snp_only", False) else "false"

# bam-mod-pileup@1.0.0 settings
MOD_BASE = config.get("mod_base", "C")
MOD_CODES = config.get("mod_codes", ["m"])
MOD_MIN_MAPQ = int(config.get("mod_min_mapq", 0))
MOD_MIN_MOD_PROB_BYTE = int(config.get("mod_min_mod_prob_byte", 128))
MOD_MAX_UNMOD_PROB_BYTE = int(config.get("mod_max_unmod_prob_byte", 127))
MOD_MIN_VALID_COV = int(config.get("mod_min_valid_cov", 1))
MOD_PRIMARY_ONLY = "true" if config.get("mod_primary_only", True) else "false"

# mod-pileup-to-features@0.1.0 settings
FEAT_AGGREGATION = config.get("feature_aggregation", "weighted_beta")
FEAT_CHROM_MISMATCH = config.get("feature_chrom_mismatch_policy", "reject")
FEAT_MIN_VALID_COVERAGE = int(config.get("feature_min_valid_coverage", 1))
FEAT_MISSING_POLICY = config.get("feature_missing_policy", "mask_and_emit_na")
FEAT_OUTPUT_FORMAT = config.get("feature_output_format", "tsv")

# linear-infer@0.1.0 BYOW settings
INFER_MODE = config.get("linear_infer_mode", "linear")
INFER_ACTIVATION = config.get("linear_infer_activation", "softmax")
INFER_WEIGHT_TENSOR = config.get("linear_infer_weight_tensor", "weight")
INFER_BIAS_TENSOR = config.get("linear_infer_bias_tensor", "bias")
INFER_FEATURE_NAMES = config.get("linear_infer_feature_names", None)
INFER_CLASS_LABELS = config.get("linear_infer_class_labels", None)
INFER_RENORMALIZE_MISSING = (
    "true" if config.get("linear_infer_renormalize_missing", True) else "false"
)
INFER_MIN_OBSERVED_FEATURES = config.get("linear_infer_min_observed_features", None)
INFER_MIN_TOP_PROBABILITY = config.get("linear_infer_min_top_probability", None)
INFER_TEMPERATURE = str(config.get("linear_infer_temperature", "1.0"))


def _compact_json(value) -> str:
    return json.dumps(value, separators=(",", ":"))


rule moonwater_longread_oncology_glue_all:
    input:
        expand(
            f"{LONGREAD_OUTDIR}/{{sample}}.longread-oncology-manifest.json",
            sample=LONGREAD_SAMPLES,
        ),


rule moonwater_bam_longread_qc:
    input:
        bam=lambda wc: LONGREAD_SAMPLES[wc.sample]["longread_bam"],
        targets=LONGREAD_TARGETS_BED,
    output:
        report=f"{LONGREAD_OUTDIR}/{{sample}}.bam-longread-qc.json",
        receipt=f"{LONGREAD_OUTDIR}/{{sample}}.bam-longread-qc.receipt.json",
    params:
        chrom_mismatch=LR_CHROM_MISMATCH,
        include_secondary=LR_INCLUDE_SECONDARY,
        include_supplementary=LR_INCLUDE_SUPPLEMENTARY,
        length_thresholds=_compact_json([int(t) for t in LR_LENGTH_THRESHOLDS]),
        min_mapq=LR_MIN_MAPQ,
        min_target_overlap_bp=LR_MIN_TARGET_OVERLAP_BP,
        require_eof=LR_REQUIRE_BGZF_EOF,
    container:
        MOONWATER_LONGREAD_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.bam-longread-qc@0.1.0 \
            --config '{{"chromMismatchPolicy":"{params.chrom_mismatch}","includeSecondary":{params.include_secondary},"includeSupplementary":{params.include_supplementary},"lengthThresholds":{params.length_thresholds},"minMapq":{params.min_mapq},"minTargetOverlapBp":{params.min_target_overlap_bp},"requireBgzfEof":{params.require_eof}}}' \
            --input-port "alignments={input.bam}" \
            --input-port "targets={input.targets}" \
            --output "{output.report}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --input-port "alignments={input.bam}" \
            --input-port "targets={input.targets}" \
            --output "{output.report}" > /dev/null
        """


rule moonwater_bam_bin_counts:
    input:
        bam=lambda wc: LONGREAD_SAMPLES[wc.sample].get(
            "cfdna_bam", LONGREAD_SAMPLES[wc.sample]["longread_bam"]
        ),
        windows=LONGREAD_WINDOWS_BED,
    output:
        bins=f"{LONGREAD_OUTDIR}/{{sample}}.bam-bin-counts.tsv",
        receipt=f"{LONGREAD_OUTDIR}/{{sample}}.bam-bin-counts.receipt.json",
    params:
        bin_size_bp=BIN_SIZE_BP,
        chrom_mismatch=BIN_CHROM_MISMATCH,
        exclude_flags=BIN_EXCLUDE_FLAGS,
        long_fragment_range=_compact_json([int(v) for v in BIN_LONG_FRAGMENT_RANGE]),
        max_fragment_length=BIN_MAX_FRAGMENT_LENGTH,
        min_mapq=BIN_MIN_MAPQ,
        paired_end_mode=BIN_PAIRED_END_MODE,
        require_eof=LR_REQUIRE_BGZF_EOF,
        short_fragment_range=_compact_json([int(v) for v in BIN_SHORT_FRAGMENT_RANGE]),
    container:
        MOONWATER_LONGREAD_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.bam-bin-counts@0.1.0 \
            --config '{{"binSizeBp":{params.bin_size_bp},"chromMismatchPolicy":"{params.chrom_mismatch}","excludeFlags":{params.exclude_flags},"longFragmentRange":{params.long_fragment_range},"maxFragmentLength":{params.max_fragment_length},"minMapq":{params.min_mapq},"pairedEndMode":"{params.paired_end_mode}","requireBgzfEof":{params.require_eof},"shortFragmentRange":{params.short_fragment_range}}}' \
            --input-port "alignments={input.bam}" \
            --input-port "windows={input.windows}" \
            --output "{output.bins}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --input-port "alignments={input.bam}" \
            --input-port "windows={input.windows}" \
            --output "{output.bins}" > /dev/null
        """


rule moonwater_vcf_phase_stats:
    input:
        vcf=lambda wc: LONGREAD_SAMPLES[wc.sample]["phased_vcf"],
    output:
        summary=f"{LONGREAD_OUTDIR}/{{sample}}.vcf-phase-stats.json",
        receipt=f"{LONGREAD_OUTDIR}/{{sample}}.vcf-phase-stats.receipt.json",
    params:
        allow_implicit=PHASE_ALLOW_IMPLICIT,
        genome_length_json=_compact_json(PHASE_GENOME_LENGTH_BP),
        pass_only=PHASE_PASS_ONLY,
        sample_json=_compact_json(PHASE_SAMPLE),
        snp_only=PHASE_SNP_ONLY,
    container:
        MOONWATER_LONGREAD_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.vcf-phase-stats@0.1.0 \
            --config '{{"allowImplicitChromBlock":{params.allow_implicit},"genomeLengthBp":{params.genome_length_json},"passOnly":{params.pass_only},"sample":{params.sample_json},"snpOnly":{params.snp_only}}}' \
            --input "{input.vcf}" \
            --output "{output.summary}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --input "{input.vcf}" \
            --output "{output.summary}" > /dev/null
        """


rule moonwater_bam_mod_pileup:
    input:
        bam=lambda wc: LONGREAD_SAMPLES[wc.sample].get(
            "mod_bam", LONGREAD_SAMPLES[wc.sample]["longread_bam"]
        ),
    output:
        pileup=f"{LONGREAD_OUTDIR}/{{sample}}.mod-pileup.bed",
        receipt=f"{LONGREAD_OUTDIR}/{{sample}}.mod-pileup.receipt.json",
    params:
        base=MOD_BASE,
        max_unmod_prob_byte=MOD_MAX_UNMOD_PROB_BYTE,
        min_mapq=MOD_MIN_MAPQ,
        min_mod_prob_byte=MOD_MIN_MOD_PROB_BYTE,
        min_valid_cov=MOD_MIN_VALID_COV,
        mod_codes=_compact_json(MOD_CODES),
        primary_only=MOD_PRIMARY_ONLY,
        require_eof=LR_REQUIRE_BGZF_EOF,
    container:
        MOONWATER_LONGREAD_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.bam-mod-pileup@1.0.0 \
            --config '{{"base":"{params.base}","maxUnmodProbByte":{params.max_unmod_prob_byte},"minMapq":{params.min_mapq},"minModProbByte":{params.min_mod_prob_byte},"minValidCov":{params.min_valid_cov},"modCodes":{params.mod_codes},"primaryOnly":{params.primary_only},"requireBgzfEof":{params.require_eof}}}' \
            --input "{input.bam}" \
            --output "{output.pileup}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --input "{input.bam}" \
            --output "{output.pileup}" > /dev/null
        """


rule moonwater_mod_pileup_to_features:
    input:
        manifest=LONGREAD_MANIFEST_BED,
        pileup=f"{LONGREAD_OUTDIR}/{{sample}}.mod-pileup.bed",
    output:
        features=f"{LONGREAD_OUTDIR}/{{sample}}.mod-features.tsv",
        receipt=f"{LONGREAD_OUTDIR}/{{sample}}.mod-features.receipt.json",
    params:
        aggregation=FEAT_AGGREGATION,
        chrom_mismatch=FEAT_CHROM_MISMATCH,
        min_valid_coverage=FEAT_MIN_VALID_COVERAGE,
        missing_policy=FEAT_MISSING_POLICY,
        output_format=FEAT_OUTPUT_FORMAT,
    container:
        MOONWATER_LONGREAD_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.mod-pileup-to-features@0.1.0 \
            --config '{{"aggregation":"{params.aggregation}","chromMismatchPolicy":"{params.chrom_mismatch}","minValidCoverage":{params.min_valid_coverage},"missingPolicy":"{params.missing_policy}","outputFormat":"{params.output_format}","sampleId":"{wildcards.sample}"}}' \
            --input-port "manifest={input.manifest}" \
            --input-port "pileup={input.pileup}" \
            --output "{output.features}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --input-port "manifest={input.manifest}" \
            --input-port "pileup={input.pileup}" \
            --output "{output.features}" > /dev/null
        """


rule moonwater_linear_infer:
    input:
        model=LONGREAD_BYOW_MODEL,
        features=f"{LONGREAD_OUTDIR}/{{sample}}.mod-features.tsv",
    output:
        predictions=f"{LONGREAD_OUTDIR}/{{sample}}.linear-infer.json",
        receipt=f"{LONGREAD_OUTDIR}/{{sample}}.linear-infer.receipt.json",
    params:
        activation=INFER_ACTIVATION,
        bias_tensor_json=_compact_json(INFER_BIAS_TENSOR),
        class_labels_json=_compact_json(INFER_CLASS_LABELS),
        feature_names_json=_compact_json(INFER_FEATURE_NAMES),
        min_obs_features_json=_compact_json(INFER_MIN_OBSERVED_FEATURES),
        min_top_prob_json=_compact_json(
            str(INFER_MIN_TOP_PROBABILITY) if INFER_MIN_TOP_PROBABILITY is not None else None
        ),
        mode=INFER_MODE,
        renormalize_missing=INFER_RENORMALIZE_MISSING,
        temperature=INFER_TEMPERATURE,
        weight_tensor=INFER_WEIGHT_TENSOR,
    container:
        MOONWATER_LONGREAD_CONTAINER
    shell:
        r"""
        set -euo pipefail
        moonwater run moonwater.linear-infer@0.1.0 \
            --config '{{"activation":"{params.activation}","biasTensor":{params.bias_tensor_json},"classLabels":{params.class_labels_json},"featureNames":{params.feature_names_json},"format":"feature_tsv","minObservedFeatures":{params.min_obs_features_json},"minTopProbability":{params.min_top_prob_json},"mode":"{params.mode}","renormalizeMissing":{params.renormalize_missing},"sampleId":"{wildcards.sample}","temperature":"{params.temperature}","weightTensor":"{params.weight_tensor}"}}' \
            --input-port "model={input.model}" \
            --input-port "features={input.features}" \
            --output "{output.predictions}" \
            --receipt "{output.receipt}"
        moonwater verify-receipt "{output.receipt}" \
            --input-port "model={input.model}" \
            --input-port "features={input.features}" \
            --output "{output.predictions}" > /dev/null
        """


rule moonwater_longread_oncology_manifest:
    input:
        longread_qc=f"{LONGREAD_OUTDIR}/{{sample}}.bam-longread-qc.json",
        longread_qc_receipt=f"{LONGREAD_OUTDIR}/{{sample}}.bam-longread-qc.receipt.json",
        bin_counts=f"{LONGREAD_OUTDIR}/{{sample}}.bam-bin-counts.tsv",
        bin_counts_receipt=f"{LONGREAD_OUTDIR}/{{sample}}.bam-bin-counts.receipt.json",
        phase_stats=f"{LONGREAD_OUTDIR}/{{sample}}.vcf-phase-stats.json",
        phase_stats_receipt=f"{LONGREAD_OUTDIR}/{{sample}}.vcf-phase-stats.receipt.json",
        mod_pileup=f"{LONGREAD_OUTDIR}/{{sample}}.mod-pileup.bed",
        mod_pileup_receipt=f"{LONGREAD_OUTDIR}/{{sample}}.mod-pileup.receipt.json",
        mod_features=f"{LONGREAD_OUTDIR}/{{sample}}.mod-features.tsv",
        mod_features_receipt=f"{LONGREAD_OUTDIR}/{{sample}}.mod-features.receipt.json",
        linear_infer=f"{LONGREAD_OUTDIR}/{{sample}}.linear-infer.json",
        linear_infer_receipt=f"{LONGREAD_OUTDIR}/{{sample}}.linear-infer.receipt.json",
    output:
        manifest=f"{LONGREAD_OUTDIR}/{{sample}}.longread-oncology-manifest.json",
    run:
        def sha256_file(path_str: str) -> str:
            return hashlib.sha256(pathlib.Path(path_str).read_bytes()).hexdigest()

        steps = {
            "bamLongreadQc": {
                "ref": "moonwater.bam-longread-qc@0.1.0",
                "output": input.longread_qc,
                "outputSha256": sha256_file(input.longread_qc),
                "receipt": input.longread_qc_receipt,
                "receiptSha256": sha256_file(input.longread_qc_receipt),
            },
            "bamBinCounts": {
                "ref": "moonwater.bam-bin-counts@0.1.0",
                "output": input.bin_counts,
                "outputSha256": sha256_file(input.bin_counts),
                "receipt": input.bin_counts_receipt,
                "receiptSha256": sha256_file(input.bin_counts_receipt),
            },
            "vcfPhaseStats": {
                "ref": "moonwater.vcf-phase-stats@0.1.0",
                "output": input.phase_stats,
                "outputSha256": sha256_file(input.phase_stats),
                "receipt": input.phase_stats_receipt,
                "receiptSha256": sha256_file(input.phase_stats_receipt),
            },
            "bamModPileup": {
                "ref": "moonwater.bam-mod-pileup@1.0.0",
                "output": input.mod_pileup,
                "outputSha256": sha256_file(input.mod_pileup),
                "receipt": input.mod_pileup_receipt,
                "receiptSha256": sha256_file(input.mod_pileup_receipt),
            },
            "modPileupToFeatures": {
                "ref": "moonwater.mod-pileup-to-features@0.1.0",
                "output": input.mod_features,
                "outputSha256": sha256_file(input.mod_features),
                "receipt": input.mod_features_receipt,
                "receiptSha256": sha256_file(input.mod_features_receipt),
            },
            "linearInfer": {
                "ref": "moonwater.linear-infer@0.1.0",
                "output": input.linear_infer,
                "outputSha256": sha256_file(input.linear_infer),
                "receipt": input.linear_infer_receipt,
                "receiptSha256": sha256_file(input.linear_infer_receipt),
            },
        }
        manifest = {
            "schemaVersion": "1",
            "sample": wildcards.sample,
            "clinicalWeightsShipped": False,
            "scientificValidation": "not-provided",
            "steps": steps,
        }
        pathlib.Path(output.manifest).write_text(
            json.dumps(manifest, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )

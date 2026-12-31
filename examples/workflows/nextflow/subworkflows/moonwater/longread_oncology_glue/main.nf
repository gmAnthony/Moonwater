/*
 * Project Moonwater — Long-Read & Oncology Glue Subworkflow (Nextflow / nf-core DSL2)
 *
 * Composes four deterministic Moonwater Goal 5/6 modules (all pinned to
 * `ghcr.io/gmanthony/moonwater:1.7.0-workflow`) to replace multi-container
 * `samtools`/`bcftools`/`bedtools` glue steps bracketing external Tier C
 * basecallers, aligners, and empirical variant callers (`Dorado`, `minimap2`,
 * `DeepVariant`, `Mutect2`) with offline-verified ADR-0008 SHA-256 receipts:
 *   1. MOONWATER_BAM_LONGREAD_QC  (moonwater.bam-longread-qc@0.1.0)
 *   2. MOONWATER_BAM_BIN_COUNTS   (moonwater.bam-bin-counts@0.1.0)
 *   3. MOONWATER_VCF_PHASE_STATS  (moonwater.vcf-phase-stats@0.1.0)
 *   4. MOONWATER_METHYLATION_BYOW (moonwater.bam-mod-pileup@1.0.0 ->
 *                                  moonwater.mod-pileup-to-features@0.1.0 ->
 *                                  moonwater.linear-infer@0.1.0)
 *
 * Usage (nf-core DSL2):
 *   include { MOONWATER_LONGREAD_ONCOLOGY_GLUE } from './subworkflows/moonwater/longread_oncology_glue/main'
 *
 *   MOONWATER_LONGREAD_ONCOLOGY_GLUE (
 *       ch_longread_bam_targets,  // [ val(meta), path(bam), path(targets_bed) ]
 *       ch_cfdna_bam_windows,     // [ val(meta), path(bam), path(windows_bed) ]
 *       ch_phased_vcf,            // [ val(meta), path(vcf) ]
 *       ch_mod_bam,               // [ val(meta), path(mod_bam) ]
 *       file("${projectDir}/manifest.bed", checkIfExists: true),
 *       file("${projectDir}/byow-model.safetensors", checkIfExists: true),
 *   )
 *
 * Note: Pass `ch_manifest_bed` and `ch_model_safetensors` as value channels
 * (e.g. `file(...)` or `.first()`) when running across multiple samples.
 *
 * Zero shipped clinical weights & scientific validation notice (Constitution Article 2):
 * Moonwater ships ZERO clinical or diagnostic model weights. Users supply their
 * own frozen `.safetensors` weights (BYOW). Component conformance and recipe
 * checks do NOT constitute clinical or biological validation
 * (`scientificValidation: "not-provided"`). Whole-assay Performance
 * Qualification (PQ) belongs to the laboratory.
 */

include { MOONWATER_BAM_LONGREAD_QC  } from '../../../modules/moonwater/bam_longread_qc/main'
include { MOONWATER_BAM_BIN_COUNTS   } from '../../../modules/moonwater/bam_bin_counts/main'
include { MOONWATER_VCF_PHASE_STATS  } from '../../../modules/moonwater/vcf_phase_stats/main'
include { MOONWATER_METHYLATION_BYOW } from '../../../modules/moonwater/methylation_byow/main'

workflow MOONWATER_LONGREAD_ONCOLOGY_GLUE {
    take:
    ch_longread_bam_targets // channel: [ val(meta), path(bam), path(targets_bed) ]
    ch_cfdna_bam_windows    // channel: [ val(meta), path(bam), path(windows_bed) ]
    ch_phased_vcf           // channel: [ val(meta), path(vcf) ]
    ch_mod_bam              // channel: [ val(meta), path(mod_bam) ]
    ch_manifest_bed         // value/path: BED4+ CpG/probe manifest
    ch_model_safetensors    // value/path: user-supplied BYOW .safetensors weights

    main:
    ch_versions = Channel.empty()

    MOONWATER_BAM_LONGREAD_QC(ch_longread_bam_targets)
    ch_versions = ch_versions.mix(MOONWATER_BAM_LONGREAD_QC.out.versions.first())

    MOONWATER_BAM_BIN_COUNTS(ch_cfdna_bam_windows)
    ch_versions = ch_versions.mix(MOONWATER_BAM_BIN_COUNTS.out.versions.first())

    MOONWATER_VCF_PHASE_STATS(ch_phased_vcf)
    ch_versions = ch_versions.mix(MOONWATER_VCF_PHASE_STATS.out.versions.first())

    MOONWATER_METHYLATION_BYOW(ch_mod_bam, ch_manifest_bed, ch_model_safetensors)
    ch_versions = ch_versions.mix(MOONWATER_METHYLATION_BYOW.out.versions.first())

    emit:
    longread_qc_report        = MOONWATER_BAM_LONGREAD_QC.out.report
    longread_qc_receipt       = MOONWATER_BAM_LONGREAD_QC.out.receipt
    bam_bin_counts            = MOONWATER_BAM_BIN_COUNTS.out.bins
    bam_bin_counts_receipt    = MOONWATER_BAM_BIN_COUNTS.out.receipt
    vcf_phase_stats           = MOONWATER_VCF_PHASE_STATS.out.summary
    vcf_phase_stats_receipt   = MOONWATER_VCF_PHASE_STATS.out.receipt
    mod_pileup                = MOONWATER_METHYLATION_BYOW.out.pileup
    mod_pileup_receipt        = MOONWATER_METHYLATION_BYOW.out.pileup_receipt
    mod_features              = MOONWATER_METHYLATION_BYOW.out.features
    mod_features_receipt      = MOONWATER_METHYLATION_BYOW.out.features_receipt
    linear_infer_predictions  = MOONWATER_METHYLATION_BYOW.out.predictions
    linear_infer_receipt      = MOONWATER_METHYLATION_BYOW.out.predictions_receipt
    versions                  = ch_versions
}

/*
 * Project Moonwater — Methylation Projection & Additive BYOW Linear Inference Module (Nextflow / nf-core DSL2)
 *
 * Chains three deterministic Moonwater microtools inside one container step
 * downstream of external Tier C basecallers/aligners (`Dorado`, `minimap2`):
 *   1. moonwater.bam-mod-pileup@1.0.0          (SAMv1 MM/ML -> 8-column bedMethyl)
 *   2. moonwater.mod-pileup-to-features@0.1.0  (bedMethyl + BED4+ manifest -> feature TSV)
 *   3. moonwater.linear-infer@0.1.0            (user-supplied BYOW .safetensors -> predictions JSON)
 *
 * Every stage emits and offline-verifies its own ADR-0008 SHA-256 provenance
 * receipt (`modelSha256` is embedded in the predictions JSON).
 *
 * Zero shipped clinical weights & scientific validation notice (Constitution Article 2):
 * Moonwater ships ZERO clinical or diagnostic model weights. Users supply their
 * own frozen `.safetensors` weights (BYOW). Outputs always carry
 * `scientificValidation: "not-provided"`; whole-assay Performance Qualification
 * (PQ) belongs exclusively to the laboratory or study.
 */

process MOONWATER_METHYLATION_BYOW {
    tag "$meta.id"
    label 'process_single'

    container 'ghcr.io/gmanthony/moonwater:1.7.0-workflow'

    input:
    tuple val(meta), path(bam)
    path manifest_bed
    path model_safetensors

    output:
    tuple val(meta), path("${prefix}.mod-pileup.bed")             , emit: pileup
    tuple val(meta), path("${prefix}.mod-pileup.receipt.json")    , emit: pileup_receipt
    tuple val(meta), path("${prefix}.mod-features.tsv")           , emit: features
    tuple val(meta), path("${prefix}.mod-features.receipt.json")  , emit: features_receipt
    tuple val(meta), path("${prefix}.linear-infer.json")          , emit: predictions
    tuple val(meta), path("${prefix}.linear-infer.receipt.json")  , emit: predictions_receipt
    path "versions.yml"                                           , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    def base_char          = task.ext.base ?: 'C'
    def mod_codes          = task.ext.mod_codes instanceof List
        ? "[${task.ext.mod_codes.collect { "\"${it}\"" }.join(',')}]"
        : (task.ext.mod_codes ?: '["m"]')
    def min_mapq           = task.ext.min_mapq != null ? task.ext.min_mapq : 0
    def min_mod_prob_byte  = task.ext.min_mod_prob_byte != null ? task.ext.min_mod_prob_byte : 128
    def max_unmod_prob_byte = task.ext.max_unmod_prob_byte != null ? task.ext.max_unmod_prob_byte : 127
    def min_valid_cov      = task.ext.min_valid_cov != null ? task.ext.min_valid_cov : 1
    def primary_only       = task.ext.primary_only == false ? 'false' : 'true'
    def require_eof        = task.ext.require_bgzf_eof ? 'true' : 'false'

    def aggregation        = task.ext.aggregation ?: 'weighted_beta'
    def chrom_mismatch     = task.ext.chrom_mismatch_policy ?: 'reject'
    def min_valid_coverage = task.ext.min_valid_coverage != null ? task.ext.min_valid_coverage : 1
    def missing_policy     = task.ext.missing_policy ?: 'mask_and_emit_na'
    def output_format      = task.ext.output_format ?: 'tsv'

    def infer_mode         = task.ext.infer_mode ?: 'linear'
    def activation         = task.ext.activation ?: 'softmax'
    def weight_tensor      = task.ext.weight_tensor ?: 'weight'
    def bias_tensor_json   = task.ext.bias_tensor == false
        ? 'null'
        : "\"${task.ext.bias_tensor ?: 'bias'}\""
    def feature_names_json = task.ext.feature_names instanceof List
        ? "[${task.ext.feature_names.collect { "\"${it}\"" }.join(',')}]"
        : (task.ext.feature_names ?: 'null')
    def class_labels_json  = task.ext.class_labels instanceof List
        ? "[${task.ext.class_labels.collect { "\"${it}\"" }.join(',')}]"
        : (task.ext.class_labels ?: 'null')
    def renormalize_missing = task.ext.renormalize_missing == false ? 'false' : 'true'
    def min_obs_features   = task.ext.min_observed_features != null ? "${task.ext.min_observed_features}" : 'null'
    def min_top_prob       = task.ext.min_top_probability != null ? "\"${task.ext.min_top_probability}\"" : 'null'
    def temperature        = task.ext.temperature ?: '1.0'
    prefix                 = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater run moonwater.bam-mod-pileup@1.0.0 \\
        --config '{"base":"${base_char}","maxUnmodProbByte":${max_unmod_prob_byte},"minMapq":${min_mapq},"minModProbByte":${min_mod_prob_byte},"minValidCov":${min_valid_cov},"modCodes":${mod_codes},"primaryOnly":${primary_only},"requireBgzfEof":${require_eof}}' \\
        --input "${bam}" \\
        --output "${prefix}.mod-pileup.bed" \\
        --receipt "${prefix}.mod-pileup.receipt.json"

    moonwater verify-receipt "${prefix}.mod-pileup.receipt.json" \\
        --input "${bam}" \\
        --output "${prefix}.mod-pileup.bed" > /dev/null

    moonwater run moonwater.mod-pileup-to-features@0.1.0 \\
        --config '{"aggregation":"${aggregation}","chromMismatchPolicy":"${chrom_mismatch}","minValidCoverage":${min_valid_coverage},"missingPolicy":"${missing_policy}","outputFormat":"${output_format}","sampleId":"${prefix}"}' \\
        --input-port "manifest=${manifest_bed}" \\
        --input-port "pileup=${prefix}.mod-pileup.bed" \\
        --output "${prefix}.mod-features.tsv" \\
        --receipt "${prefix}.mod-features.receipt.json"

    moonwater verify-receipt "${prefix}.mod-features.receipt.json" \\
        --input-port "manifest=${manifest_bed}" \\
        --input-port "pileup=${prefix}.mod-pileup.bed" \\
        --output "${prefix}.mod-features.tsv" > /dev/null

    moonwater run moonwater.linear-infer@0.1.0 \\
        --config '{"activation":"${activation}","biasTensor":${bias_tensor_json},"classLabels":${class_labels_json},"featureNames":${feature_names_json},"format":"feature_tsv","minObservedFeatures":${min_obs_features},"minTopProbability":${min_top_prob},"mode":"${infer_mode}","renormalizeMissing":${renormalize_missing},"sampleId":"${prefix}","temperature":"${temperature}","weightTensor":"${weight_tensor}"}' \\
        --input-port "model=${model_safetensors}" \\
        --input-port "features=${prefix}.mod-features.tsv" \\
        --output "${prefix}.linear-infer.json" \\
        --receipt "${prefix}.linear-infer.receipt.json"

    moonwater verify-receipt "${prefix}.linear-infer.receipt.json" \\
        --input-port "model=${model_safetensors}" \\
        --input-port "features=${prefix}.mod-features.tsv" \\
        --output "${prefix}.linear-infer.json" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-mod-pileup: \$(moonwater describe moonwater.bam-mod-pileup | awk -F'@' 'NR==1 {print \$2}')
        moonwater.mod-pileup-to-features: \$(moonwater describe moonwater.mod-pileup-to-features | awk -F'@' 'NR==1 {print \$2}')
        moonwater.linear-infer: \$(moonwater describe moonwater.linear-infer | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    touch "${prefix}.mod-pileup.bed"
    echo '{}' > "${prefix}.mod-pileup.receipt.json"
    printf 'feature_id\\tvalue\\tobserved\\tvalid_cov\\tmod_count\\n' > "${prefix}.mod-features.tsv"
    echo '{}' > "${prefix}.mod-features.receipt.json"
    echo '{"scientificValidation":"not-provided"}' > "${prefix}.linear-infer.json"
    echo '{}' > "${prefix}.linear-infer.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-mod-pileup: \$(moonwater describe moonwater.bam-mod-pileup | awk -F'@' 'NR==1 {print \$2}')
        moonwater.mod-pileup-to-features: \$(moonwater describe moonwater.mod-pileup-to-features | awk -F'@' 'NR==1 {print \$2}')
        moonwater.linear-infer: \$(moonwater describe moonwater.linear-infer | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

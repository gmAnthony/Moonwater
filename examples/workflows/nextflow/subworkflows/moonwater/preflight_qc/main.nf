/*
 * Project Moonwater — Pre-Flight QC Subworkflow (Nextflow / nf-core DSL2)
 *
 * Drop-in, container-pinned pre-flight QC gates with offline ADR-0008 SHA-256
 * provenance receipt verification for every emitted artifact:
 *   1. MOONWATER_FASTQ_PAIR_CHECK      (moonwater.fastq-pair-check@1.0.0)
 *   2. MOONWATER_FASTQ_QC_BUNDLE       (recipes/fastq-qc-bundle.json)
 *   3. MOONWATER_BAM_PANEL_QC          (moonwater.bam-stats@1.0.0 + moonwater.bam-depth@1.0.0)
 *   4. MOONWATER_CLINICAL_PANEL_VCF_QC (recipes/clinical-panel-vcf-qc.json)
 *
 * Usage (nf-core DSL2):
 *   include { MOONWATER_PREFLIGHT_QC } from './subworkflows/moonwater/preflight_qc/main'
 *
 *   MOONWATER_PREFLIGHT_QC (
 *       ch_fastq_pairs,      // [ val(meta), path(r1), path(r2) ]
 *       ch_fastq_reads,      // [ val(meta), path(reads) ]
 *       ch_bam_panel,        // [ val(meta), path(bam), path(panel) ]
 *       ch_vcf_panel,        // [ val(meta), path(variants), path(panel) ]
 *       file("${projectDir}/recipes/fastq-qc-bundle.json", checkIfExists: true),
 *       file("${projectDir}/recipes/clinical-panel-vcf-qc.json", checkIfExists: true),
 *   )
 *
 * Note: Recipe JSON inputs should be passed as value channels (e.g. `file(...)`
 * or `ch_recipe.first()`) when running across multiple samples.
 *
 * Scientific validation notice (Constitution Article 2):
 * Component conformance and structural recipe compatibility do NOT constitute
 * clinical or biological validation (`scientificValidation: "not-provided"`).
 * Whole-assay Performance Qualification (PQ) belongs to the laboratory.
 */

process MOONWATER_FASTQ_PAIR_CHECK {
    tag "$meta.id"
    label 'process_single'

    container 'ghcr.io/gmanthony/moonwater:1.6.0-workflow'

    input:
    tuple val(meta), path(r1), path(r2)

    output:
    tuple val(meta), path("${prefix}.fastq-pair-check.json")        , emit: report
    tuple val(meta), path("${prefix}.fastq-pair-check.receipt.json"), emit: receipt
    path "versions.yml"                                             , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    def id_matching     = task.ext.id_matching ?: 'illumina'
    def mismatch_policy = task.ext.mismatch_policy ?: 'reject'
    prefix              = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater run moonwater.fastq-pair-check@1.0.0 \\
        --config '{"idMatching":"${id_matching}","mismatchPolicy":"${mismatch_policy}"}' \\
        --input-port "r1=${r1}" \\
        --input-port "r2=${r2}" \\
        --output "${prefix}.fastq-pair-check.json" \\
        --receipt "${prefix}.fastq-pair-check.receipt.json"

    moonwater verify-receipt "${prefix}.fastq-pair-check.receipt.json" \\
        --input-port "r1=${r1}" \\
        --input-port "r2=${r2}" \\
        --output "${prefix}.fastq-pair-check.json" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.fastq-pair-check: \$(moonwater describe moonwater.fastq-pair-check | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    echo '{}' > "${prefix}.fastq-pair-check.json"
    echo '{}' > "${prefix}.fastq-pair-check.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.fastq-pair-check: \$(moonwater describe moonwater.fastq-pair-check | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

process MOONWATER_FASTQ_QC_BUNDLE {
    tag "$meta.id"
    label 'process_low'

    container 'ghcr.io/gmanthony/moonwater:1.6.0-workflow'

    input:
    tuple val(meta), path(reads)
    path recipe_json // recipes/fastq-qc-bundle.json

    output:
    tuple val(meta), path("${prefix}.fastq-qc-bundle.json")        , emit: bundle
    tuple val(meta), path("${prefix}.fastq-qc-bundle.receipt.json"), emit: receipt
    path "versions.yml"                                            , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater check-recipe "${recipe_json}" > /dev/null

    moonwater run-recipe "${recipe_json}" \\
        --input "${reads}" \\
        --threads "${task.cpus}" \\
        --output "${prefix}.fastq-qc-bundle.json" \\
        --receipt "${prefix}.fastq-qc-bundle.receipt.json"

    moonwater verify-receipt "${prefix}.fastq-qc-bundle.receipt.json" \\
        --recipe "${recipe_json}" \\
        --input "${reads}" \\
        --output "${prefix}.fastq-qc-bundle.json" \\
        --threads "${task.cpus}" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.seq-filter: \$(moonwater describe moonwater.seq-filter | awk -F'@' 'NR==1 {print \$2}')
        moonwater.seq-stats: \$(moonwater describe moonwater.seq-stats | awk -F'@' 'NR==1 {print \$2}')
        moonwater.seq-qual: \$(moonwater describe moonwater.seq-qual | awk -F'@' 'NR==1 {print \$2}')
        moonwater.seq-kmer: \$(moonwater describe moonwater.seq-kmer | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    echo '{}' > "${prefix}.fastq-qc-bundle.json"
    echo '{}' > "${prefix}.fastq-qc-bundle.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.seq-filter: \$(moonwater describe moonwater.seq-filter | awk -F'@' 'NR==1 {print \$2}')
        moonwater.seq-stats: \$(moonwater describe moonwater.seq-stats | awk -F'@' 'NR==1 {print \$2}')
        moonwater.seq-qual: \$(moonwater describe moonwater.seq-qual | awk -F'@' 'NR==1 {print \$2}')
        moonwater.seq-kmer: \$(moonwater describe moonwater.seq-kmer | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

process MOONWATER_BAM_PANEL_QC {
    tag "$meta.id"
    label 'process_single'

    container 'ghcr.io/gmanthony/moonwater:1.6.0-workflow'

    input:
    tuple val(meta), path(bam), path(panel)

    output:
    tuple val(meta), path("${prefix}.bam-stats.json")        , emit: stats
    tuple val(meta), path("${prefix}.bam-stats.receipt.json"), emit: stats_receipt
    tuple val(meta), path("${prefix}.bam-depth.json")        , emit: depth
    tuple val(meta), path("${prefix}.bam-depth.receipt.json"), emit: depth_receipt
    path "versions.yml"                                      , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    def require_eof      = task.ext.require_bgzf_eof ? 'true' : 'false'
    def primary_only     = task.ext.primary_only == false ? 'false' : 'true'
    def count_deletions  = task.ext.count_deletions ? 'true' : 'false'
    def include_panel_qc = task.ext.include_panel_qc == false ? 'false' : 'true'
    def chrom_mismatch   = task.ext.chrom_mismatch_policy ?: 'reject'
    def min_mapq         = task.ext.min_mapq != null ? task.ext.min_mapq : 0
    def dropout_depth    = task.ext.dropout_depth != null ? task.ext.dropout_depth : 10
    def depth_thresholds = task.ext.depth_thresholds instanceof List
        ? "[${task.ext.depth_thresholds.join(',')}]"
        : (task.ext.depth_thresholds ?: '[1,10,20,30]')
    prefix               = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater run moonwater.bam-stats@1.0.0 \\
        --config '{"requireBgzfEof":${require_eof}}' \\
        --input "${bam}" \\
        --output "${prefix}.bam-stats.json" \\
        --receipt "${prefix}.bam-stats.receipt.json"

    moonwater verify-receipt "${prefix}.bam-stats.receipt.json" \\
        --input "${bam}" \\
        --output "${prefix}.bam-stats.json" > /dev/null

    moonwater run moonwater.bam-depth@1.0.0 \\
        --config '{"chromMismatchPolicy":"${chrom_mismatch}","countDeletions":${count_deletions},"depthThresholds":${depth_thresholds},"dropoutDepth":${dropout_depth},"includePanelQc":${include_panel_qc},"minMapq":${min_mapq},"primaryOnly":${primary_only},"requireBgzfEof":${require_eof}}' \\
        --input-port "alignments=${bam}" \\
        --input-port "targets=${panel}" \\
        --output "${prefix}.bam-depth.json" \\
        --receipt "${prefix}.bam-depth.receipt.json"

    moonwater verify-receipt "${prefix}.bam-depth.receipt.json" \\
        --input-port "alignments=${bam}" \\
        --input-port "targets=${panel}" \\
        --output "${prefix}.bam-depth.json" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-stats: \$(moonwater describe moonwater.bam-stats | awk -F'@' 'NR==1 {print \$2}')
        moonwater.bam-depth: \$(moonwater describe moonwater.bam-depth | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    echo '{}' > "${prefix}.bam-stats.json"
    echo '{}' > "${prefix}.bam-stats.receipt.json"
    echo '{}' > "${prefix}.bam-depth.json"
    echo '{}' > "${prefix}.bam-depth.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-stats: \$(moonwater describe moonwater.bam-stats | awk -F'@' 'NR==1 {print \$2}')
        moonwater.bam-depth: \$(moonwater describe moonwater.bam-depth | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

process MOONWATER_CLINICAL_PANEL_VCF_QC {
    tag "$meta.id"
    label 'process_low'

    container 'ghcr.io/gmanthony/moonwater:1.6.0-workflow'

    input:
    tuple val(meta), path(variants), path(panel)
    path recipe_json // recipes/clinical-panel-vcf-qc.json

    output:
    tuple val(meta), path("${prefix}.panel-vcf-qc.json")        , emit: summary
    tuple val(meta), path("${prefix}.panel-vcf-qc.receipt.json"), emit: receipt
    path "versions.yml"                                         , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater check-recipe "${recipe_json}" > /dev/null

    moonwater run-recipe "${recipe_json}" \\
        --input-port "variants=${variants}" \\
        --input-port "panel=${panel}" \\
        --threads "${task.cpus}" \\
        --output "${prefix}.panel-vcf-qc.json" \\
        --receipt "${prefix}.panel-vcf-qc.receipt.json"

    moonwater verify-receipt "${prefix}.panel-vcf-qc.receipt.json" \\
        --recipe "${recipe_json}" \\
        --input-port "variants=${variants}" \\
        --input-port "panel=${panel}" \\
        --output "${prefix}.panel-vcf-qc.json" \\
        --threads "${task.cpus}" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.vcf-filter: \$(moonwater describe moonwater.vcf-filter | awk -F'@' 'NR==1 {print \$2}')
        moonwater.bed-merge: \$(moonwater describe moonwater.bed-merge | awk -F'@' 'NR==1 {print \$2}')
        moonwater.vcf-bed-intersect: \$(moonwater describe moonwater.vcf-bed-intersect | awk -F'@' 'NR==1 {print \$2}')
        moonwater.vcf-stats: \$(moonwater describe moonwater.vcf-stats | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    echo '{}' > "${prefix}.panel-vcf-qc.json"
    echo '{}' > "${prefix}.panel-vcf-qc.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.vcf-filter: \$(moonwater describe moonwater.vcf-filter | awk -F'@' 'NR==1 {print \$2}')
        moonwater.bed-merge: \$(moonwater describe moonwater.bed-merge | awk -F'@' 'NR==1 {print \$2}')
        moonwater.vcf-bed-intersect: \$(moonwater describe moonwater.vcf-bed-intersect | awk -F'@' 'NR==1 {print \$2}')
        moonwater.vcf-stats: \$(moonwater describe moonwater.vcf-stats | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

workflow MOONWATER_PREFLIGHT_QC {
    take:
    ch_fastq_pairs      // channel: [ val(meta), path(r1), path(r2) ]
    ch_fastq_reads      // channel: [ val(meta), path(reads) ]
    ch_bam_panel        // channel: [ val(meta), path(bam), path(panel) ]
    ch_vcf_panel        // channel: [ val(meta), path(variants), path(panel) ]
    ch_fastq_qc_recipe  // value/path: recipes/fastq-qc-bundle.json
    ch_vcf_qc_recipe    // value/path: recipes/clinical-panel-vcf-qc.json

    main:
    ch_versions = Channel.empty()

    MOONWATER_FASTQ_PAIR_CHECK(ch_fastq_pairs)
    ch_versions = ch_versions.mix(MOONWATER_FASTQ_PAIR_CHECK.out.versions.first())

    MOONWATER_FASTQ_QC_BUNDLE(ch_fastq_reads, ch_fastq_qc_recipe)
    ch_versions = ch_versions.mix(MOONWATER_FASTQ_QC_BUNDLE.out.versions.first())

    MOONWATER_BAM_PANEL_QC(ch_bam_panel)
    ch_versions = ch_versions.mix(MOONWATER_BAM_PANEL_QC.out.versions.first())

    MOONWATER_CLINICAL_PANEL_VCF_QC(ch_vcf_panel, ch_vcf_qc_recipe)
    ch_versions = ch_versions.mix(MOONWATER_CLINICAL_PANEL_VCF_QC.out.versions.first())

    emit:
    fastq_pair_report  = MOONWATER_FASTQ_PAIR_CHECK.out.report
    fastq_pair_receipt = MOONWATER_FASTQ_PAIR_CHECK.out.receipt
    fastq_qc_bundle    = MOONWATER_FASTQ_QC_BUNDLE.out.bundle
    fastq_qc_receipt   = MOONWATER_FASTQ_QC_BUNDLE.out.receipt
    bam_stats          = MOONWATER_BAM_PANEL_QC.out.stats
    bam_stats_receipt  = MOONWATER_BAM_PANEL_QC.out.stats_receipt
    bam_depth          = MOONWATER_BAM_PANEL_QC.out.depth
    bam_depth_receipt  = MOONWATER_BAM_PANEL_QC.out.depth_receipt
    vcf_qc_summary     = MOONWATER_CLINICAL_PANEL_VCF_QC.out.summary
    vcf_qc_receipt     = MOONWATER_CLINICAL_PANEL_VCF_QC.out.receipt
    versions           = ch_versions
}

/*
 * Project Moonwater — Long-Read & Adaptive-Sampling BAM QC Module (Nextflow / nf-core DSL2)
 *
 * Replaces multi-container `samtools`/`bedtools` post-alignment glue downstream
 * of external Tier C basecallers/aligners (`Dorado`, `minimap2`) with a single
 * deterministic streaming pass computing exact hybrid-histogram N50/N90, yield
 * thresholds, HP/PS haplotype phasing fractions, and adaptive-sampling on-target
 * enrichment under an offline-verified ADR-0008 SHA-256 provenance receipt.
 *
 * Scientific validation notice (Constitution Article 2):
 * Component conformance does NOT constitute clinical or biological validation
 * (`scientificValidation: "not-provided"`). Whole-assay Performance
 * Qualification (PQ) belongs to the laboratory.
 */

process MOONWATER_BAM_LONGREAD_QC {
    tag "$meta.id"
    label 'process_single'

    container 'ghcr.io/gmanthony/moonwater:1.7.0-workflow'

    input:
    tuple val(meta), path(bam), path(targets)

    output:
    tuple val(meta), path("${prefix}.bam-longread-qc.json")        , emit: report
    tuple val(meta), path("${prefix}.bam-longread-qc.receipt.json"), emit: receipt
    path "versions.yml"                                            , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    def chrom_mismatch        = task.ext.chrom_mismatch_policy ?: 'reject'
    def include_secondary     = task.ext.include_secondary ? 'true' : 'false'
    def include_supplementary = task.ext.include_supplementary ? 'true' : 'false'
    def length_thresholds     = task.ext.length_thresholds instanceof List
        ? "[${task.ext.length_thresholds.join(',')}]"
        : (task.ext.length_thresholds ?: '[1000,5000,10000,20000,50000,100000]')
    def min_mapq              = task.ext.min_mapq != null ? task.ext.min_mapq : 0
    def min_target_overlap_bp = task.ext.min_target_overlap_bp != null ? task.ext.min_target_overlap_bp : 1
    def require_eof           = task.ext.require_bgzf_eof ? 'true' : 'false'
    prefix                    = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater run moonwater.bam-longread-qc@0.1.0 \\
        --config '{"chromMismatchPolicy":"${chrom_mismatch}","includeSecondary":${include_secondary},"includeSupplementary":${include_supplementary},"lengthThresholds":${length_thresholds},"minMapq":${min_mapq},"minTargetOverlapBp":${min_target_overlap_bp},"requireBgzfEof":${require_eof}}' \\
        --input-port "alignments=${bam}" \\
        --input-port "targets=${targets}" \\
        --output "${prefix}.bam-longread-qc.json" \\
        --receipt "${prefix}.bam-longread-qc.receipt.json"

    moonwater verify-receipt "${prefix}.bam-longread-qc.receipt.json" \\
        --input-port "alignments=${bam}" \\
        --input-port "targets=${targets}" \\
        --output "${prefix}.bam-longread-qc.json" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-longread-qc: \$(moonwater describe moonwater.bam-longread-qc | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    echo '{}' > "${prefix}.bam-longread-qc.json"
    echo '{}' > "${prefix}.bam-longread-qc.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-longread-qc: \$(moonwater describe moonwater.bam-longread-qc | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

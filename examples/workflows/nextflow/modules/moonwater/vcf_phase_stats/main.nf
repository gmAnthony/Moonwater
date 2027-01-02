/*
 * Project Moonwater — VCF Haplotype Phasing QC Module (Nextflow / nf-core DSL2)
 *
 * Replaces `bcftools`/custom script phasing-summary glue downstream of external
 * Tier C germline/somatic callers (`DeepVariant`, `Mutect2`) and external
 * haplotype phasers, computing exact phased heterozygous fractions, FORMAT/PS
 * phase-block spans, and N50/NG50 under an offline-verified ADR-0008 receipt.
 *
 * Scientific validation notice (Constitution Article 2):
 * Component conformance does NOT constitute clinical or biological validation
 * (`scientificValidation: "not-provided"`). Whole-assay Performance
 * Qualification (PQ) belongs to the laboratory.
 */

process MOONWATER_VCF_PHASE_STATS {
    tag "$meta.id"
    label 'process_single'

    container 'ghcr.io/gmanthony/moonwater:1.8.0-workflow'

    input:
    tuple val(meta), path(vcf)

    output:
    tuple val(meta), path("${prefix}.vcf-phase-stats.json")        , emit: summary
    tuple val(meta), path("${prefix}.vcf-phase-stats.receipt.json"), emit: receipt
    path "versions.yml"                                            , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    def allow_implicit   = task.ext.allow_implicit_chrom_block ? 'true' : 'false'
    def genome_length_bp = task.ext.genome_length_bp != null ? "${task.ext.genome_length_bp}" : 'null'
    def pass_only        = task.ext.pass_only == false ? 'false' : 'true'
    def sample_json      = task.ext.sample != null ? "\"${task.ext.sample}\"" : 'null'
    def snp_only         = task.ext.snp_only ? 'true' : 'false'
    prefix               = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater run moonwater.vcf-phase-stats@0.1.0 \\
        --config '{"allowImplicitChromBlock":${allow_implicit},"genomeLengthBp":${genome_length_bp},"passOnly":${pass_only},"sample":${sample_json},"snpOnly":${snp_only}}' \\
        --input "${vcf}" \\
        --output "${prefix}.vcf-phase-stats.json" \\
        --receipt "${prefix}.vcf-phase-stats.receipt.json"

    moonwater verify-receipt "${prefix}.vcf-phase-stats.receipt.json" \\
        --input "${vcf}" \\
        --output "${prefix}.vcf-phase-stats.json" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.vcf-phase-stats: \$(moonwater describe moonwater.vcf-phase-stats | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    echo '{}' > "${prefix}.vcf-phase-stats.json"
    echo '{}' > "${prefix}.vcf-phase-stats.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.vcf-phase-stats: \$(moonwater describe moonwater.vcf-phase-stats | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

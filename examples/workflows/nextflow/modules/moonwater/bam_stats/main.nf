process MOONWATER_BAM_STATS {
    tag "$meta.id"
    label 'process_single'

    container 'ghcr.io/gmanthony/moonwater:1.4.0-workflow'

    input:
    tuple val(meta), path(bam)

    output:
    tuple val(meta), path("${prefix}.bam-stats.json")        , emit: stats
    tuple val(meta), path("${prefix}.bam-stats.receipt.json"), emit: receipt
    path "versions.yml"                                      , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    def require_eof = task.ext.require_bgzf_eof ? 'true' : 'false'
    prefix          = task.ext.prefix ?: "${meta.id}"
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

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-stats: \$(moonwater describe moonwater.bam-stats | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    echo '{}' > "${prefix}.bam-stats.json"
    echo '{}' > "${prefix}.bam-stats.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-stats: \$(moonwater describe moonwater.bam-stats | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

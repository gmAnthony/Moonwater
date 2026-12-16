process MOONWATER_RUN_RECIPE {
    tag "$meta.id"
    label 'process_low'

    container 'ghcr.io/gmanthony/moonwater:1.2.0-workflow'

    input:
    tuple val(meta), path(variants), path(panel)
    path recipe_json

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
        moonwater.vcf-stats: \$(moonwater describe moonwater.vcf-stats | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

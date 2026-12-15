nextflow.enable.dsl = 2

include { MOONWATER_BAM_STATS  } from './modules/moonwater/bam_stats/main'
include { MOONWATER_RUN_RECIPE } from './modules/moonwater/run_recipe/main'

/*
 * Starter Nextflow DSL2 pipeline demonstrating deterministic Moonwater
 * alignment + clinical panel VCF QC with verified ADR-0008 SHA-256 receipts.
 *
 * Example:
 *   nextflow run examples/workflows/nextflow/main.nf \
 *     -profile docker \
 *     --sample_id sample01 \
 *     --bam sample01.bam \
 *     --vcf sample01.vcf \
 *     --panel panel.bed \
 *     --recipe recipes/clinical-panel-vcf-qc.json \
 *     --outdir results
 */

params.sample_id = null
params.bam       = null
params.vcf       = null
params.panel     = null
params.recipe    = "${projectDir}/../../../recipes/clinical-panel-vcf-qc.json"
params.outdir    = 'results'

workflow {
    if (!params.sample_id || !params.vcf || !params.panel) {
        error "Required parameters: --sample_id, --vcf, --panel (optional: --bam, --recipe, --outdir)"
    }

    def meta = [id: params.sample_id]

    if (params.bam) {
        ch_bam = Channel.of([meta, file(params.bam, checkIfExists: true)])
        MOONWATER_BAM_STATS(ch_bam)
    }

    ch_panel_qc = Channel.of([
        meta,
        file(params.vcf, checkIfExists: true),
        file(params.panel, checkIfExists: true),
    ])
    ch_recipe = file(params.recipe, checkIfExists: true)

    MOONWATER_RUN_RECIPE(ch_panel_qc, ch_recipe)
}

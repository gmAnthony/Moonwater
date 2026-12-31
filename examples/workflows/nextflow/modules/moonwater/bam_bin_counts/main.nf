/*
 * Project Moonwater — Fixed-Window BAM & cfDNA Fragment Binning Module (Nextflow / nf-core DSL2)
 *
 * Replaces multi-container `samtools`/`bedtools` fixed-window read/fragment
 * counting and short/long cfDNA fragment-ratio QC steps downstream of external
 * Tier C aligners (`minimap2`) with a single deterministic streaming pass and
 * offline-verified ADR-0008 SHA-256 provenance receipt.
 *
 * Supply either an annotated GC/mappability BED3+ windows file or an empty BED
 * file to trigger uniform `@SQ` contig tiling at `bin_size_bp`.
 *
 * Scientific validation notice (Constitution Article 2):
 * Component conformance does NOT constitute clinical or biological validation
 * (`scientificValidation: "not-provided"`). Whole-assay Performance
 * Qualification (PQ) belongs to the laboratory.
 */

process MOONWATER_BAM_BIN_COUNTS {
    tag "$meta.id"
    label 'process_single'

    container 'ghcr.io/gmanthony/moonwater:1.7.0-workflow'

    input:
    tuple val(meta), path(bam), path(windows)

    output:
    tuple val(meta), path("${prefix}.bam-bin-counts.tsv")         , emit: bins
    tuple val(meta), path("${prefix}.bam-bin-counts.receipt.json"), emit: receipt
    path "versions.yml"                                           , emit: versions

    when:
    task.ext.when == null || task.ext.when

    script:
    def bin_size_bp         = task.ext.bin_size_bp != null ? task.ext.bin_size_bp : 100000
    def chrom_mismatch      = task.ext.chrom_mismatch_policy ?: 'reject'
    def exclude_flags       = task.ext.exclude_flags != null ? task.ext.exclude_flags : 1796
    def long_fragment_range = task.ext.long_fragment_range instanceof List
        ? "[${task.ext.long_fragment_range.join(',')}]"
        : (task.ext.long_fragment_range ?: '[151,220]')
    def max_fragment_length = task.ext.max_fragment_length != null ? task.ext.max_fragment_length : 1000
    def min_mapq            = task.ext.min_mapq != null ? task.ext.min_mapq : 20
    def paired_end_mode     = task.ext.paired_end_mode ?: 'proper_first_in_pair'
    def require_eof         = task.ext.require_bgzf_eof ? 'true' : 'false'
    def short_fragment_range = task.ext.short_fragment_range instanceof List
        ? "[${task.ext.short_fragment_range.join(',')}]"
        : (task.ext.short_fragment_range ?: '[90,150]')
    prefix                  = task.ext.prefix ?: "${meta.id}"
    """
    set -euo pipefail

    moonwater run moonwater.bam-bin-counts@0.1.0 \\
        --config '{"binSizeBp":${bin_size_bp},"chromMismatchPolicy":"${chrom_mismatch}","excludeFlags":${exclude_flags},"longFragmentRange":${long_fragment_range},"maxFragmentLength":${max_fragment_length},"minMapq":${min_mapq},"pairedEndMode":"${paired_end_mode}","requireBgzfEof":${require_eof},"shortFragmentRange":${short_fragment_range}}' \\
        --input-port "alignments=${bam}" \\
        --input-port "windows=${windows}" \\
        --output "${prefix}.bam-bin-counts.tsv" \\
        --receipt "${prefix}.bam-bin-counts.receipt.json"

    moonwater verify-receipt "${prefix}.bam-bin-counts.receipt.json" \\
        --input-port "alignments=${bam}" \\
        --input-port "windows=${windows}" \\
        --output "${prefix}.bam-bin-counts.tsv" > /dev/null

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-bin-counts: \$(moonwater describe moonwater.bam-bin-counts | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """

    stub:
    prefix = task.ext.prefix ?: "${meta.id}"
    """
    printf 'chrom\\tstart\\tend\\tcount\\tshort_count\\tlong_count\\tshort_long_ratio\\n' > "${prefix}.bam-bin-counts.tsv"
    echo '{}' > "${prefix}.bam-bin-counts.receipt.json"

    cat <<-END_VERSIONS > versions.yml
    "${task.process}":
        moonwater.bam-bin-counts: \$(moonwater describe moonwater.bam-bin-counts | awk -F'@' 'NR==1 {print \$2}')
    END_VERSIONS
    """
}

version 1.1

# Project Moonwater — Pre-Flight QC Subworkflow (WDL 1.1)
#
# Composes four deterministic pre-flight QC gates inside the signed GHCR
# workflow OCI image (`ghcr.io/gmanthony/moonwater:1.4.0-workflow`) with
# offline ADR-0008 SHA-256 provenance receipt verification for every artifact:
#   1. FastqPairCheck      (moonwater.fastq-pair-check@1.0.0)
#   2. FastqQcBundle       (recipes/fastq-qc-bundle.json)
#   3. BamPanelQc          (moonwater.bam-stats@1.0.0 + moonwater.bam-depth@1.0.0)
#   4. ClinicalPanelVcfQc  (recipes/clinical-panel-vcf-qc.json)
#
# Scientific validation notice (Constitution Article 2):
# Component conformance and structural recipe compatibility do NOT constitute
# clinical or biological validation (`scientificValidation: "not-provided"`).
# Whole-assay Performance Qualification (PQ) belongs to the laboratory.

workflow MoonwaterPreflightQc {
  input {
    String sample_id
    File r1_fastq
    File r2_fastq
    File? qc_reads_fastq
    File bam
    File panel_bed
    File variants_vcf
    File fastq_qc_recipe_json
    File vcf_qc_recipe_json
    String id_matching = "illumina"
    String mismatch_policy = "reject"
    Boolean require_bgzf_eof = false
    Boolean primary_only = true
    Boolean count_deletions = false
    Boolean include_panel_qc = true
    String chrom_mismatch_policy = "reject"
    Int min_mapq = 0
    Int dropout_depth = 10
    String depth_thresholds_json = "[1,10,20,30]"
    Int threads = 2
    String container_image = "ghcr.io/gmanthony/moonwater:1.4.0-workflow"
  }

  File reads_for_bundle = select_first([qc_reads_fastq, r1_fastq])

  call FastqPairCheck {
    input:
      sample_id = sample_id,
      r1_fastq = r1_fastq,
      r2_fastq = r2_fastq,
      id_matching = id_matching,
      mismatch_policy = mismatch_policy,
      container_image = container_image
  }

  call FastqQcBundle {
    input:
      sample_id = sample_id,
      reads_fastq = reads_for_bundle,
      recipe_json = fastq_qc_recipe_json,
      threads = threads,
      container_image = container_image
  }

  call BamPanelQc {
    input:
      sample_id = sample_id,
      bam = bam,
      panel_bed = panel_bed,
      require_bgzf_eof = require_bgzf_eof,
      primary_only = primary_only,
      count_deletions = count_deletions,
      include_panel_qc = include_panel_qc,
      chrom_mismatch_policy = chrom_mismatch_policy,
      min_mapq = min_mapq,
      dropout_depth = dropout_depth,
      depth_thresholds_json = depth_thresholds_json,
      container_image = container_image
  }

  call ClinicalPanelVcfQc {
    input:
      sample_id = sample_id,
      variants_vcf = variants_vcf,
      panel_bed = panel_bed,
      recipe_json = vcf_qc_recipe_json,
      threads = threads,
      container_image = container_image
  }

  output {
    File fastq_pair_report_json = FastqPairCheck.report_json
    File fastq_pair_receipt_json = FastqPairCheck.receipt_json
    File fastq_qc_bundle_json = FastqQcBundle.bundle_json
    File fastq_qc_bundle_receipt_json = FastqQcBundle.receipt_json
    File bam_stats_json = BamPanelQc.stats_json
    File bam_stats_receipt_json = BamPanelQc.stats_receipt_json
    File bam_depth_json = BamPanelQc.depth_json
    File bam_depth_receipt_json = BamPanelQc.depth_receipt_json
    File vcf_qc_summary_json = ClinicalPanelVcfQc.summary_json
    File vcf_qc_receipt_json = ClinicalPanelVcfQc.receipt_json
  }
}

task FastqPairCheck {
  input {
    String sample_id
    File r1_fastq
    File r2_fastq
    String id_matching = "illumina"
    String mismatch_policy = "reject"
    String container_image = "ghcr.io/gmanthony/moonwater:1.4.0-workflow"
  }

  command <<<
    set -euo pipefail
    moonwater run moonwater.fastq-pair-check@1.0.0 \
      --config '{"idMatching":"~{id_matching}","mismatchPolicy":"~{mismatch_policy}"}' \
      --input-port "r1=~{r1_fastq}" \
      --input-port "r2=~{r2_fastq}" \
      --output "~{sample_id}.fastq-pair-check.json" \
      --receipt "~{sample_id}.fastq-pair-check.receipt.json"
    moonwater verify-receipt "~{sample_id}.fastq-pair-check.receipt.json" \
      --input-port "r1=~{r1_fastq}" \
      --input-port "r2=~{r2_fastq}" \
      --output "~{sample_id}.fastq-pair-check.json" > /dev/null
  >>>

  output {
    File report_json = "~{sample_id}.fastq-pair-check.json"
    File receipt_json = "~{sample_id}.fastq-pair-check.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "1 GiB"
  }
}

task FastqQcBundle {
  input {
    String sample_id
    File reads_fastq
    File recipe_json
    Int threads = 2
    String container_image = "ghcr.io/gmanthony/moonwater:1.4.0-workflow"
  }

  command <<<
    set -euo pipefail
    moonwater check-recipe "~{recipe_json}" > /dev/null
    moonwater run-recipe "~{recipe_json}" \
      --input "~{reads_fastq}" \
      --threads ~{threads} \
      --output "~{sample_id}.fastq-qc-bundle.json" \
      --receipt "~{sample_id}.fastq-qc-bundle.receipt.json"
    moonwater verify-receipt "~{sample_id}.fastq-qc-bundle.receipt.json" \
      --recipe "~{recipe_json}" \
      --input "~{reads_fastq}" \
      --output "~{sample_id}.fastq-qc-bundle.json" \
      --threads ~{threads} > /dev/null
  >>>

  output {
    File bundle_json = "~{sample_id}.fastq-qc-bundle.json"
    File receipt_json = "~{sample_id}.fastq-qc-bundle.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: threads
    memory: "2 GiB"
  }
}

task BamPanelQc {
  input {
    String sample_id
    File bam
    File panel_bed
    Boolean require_bgzf_eof = false
    Boolean primary_only = true
    Boolean count_deletions = false
    Boolean include_panel_qc = true
    String chrom_mismatch_policy = "reject"
    Int min_mapq = 0
    Int dropout_depth = 10
    String depth_thresholds_json = "[1,10,20,30]"
    String container_image = "ghcr.io/gmanthony/moonwater:1.4.0-workflow"
  }

  String require_eof_json = if require_bgzf_eof then "true" else "false"
  String primary_only_json = if primary_only then "true" else "false"
  String count_deletions_json = if count_deletions then "true" else "false"
  String include_panel_qc_json = if include_panel_qc then "true" else "false"

  command <<<
    set -euo pipefail
    moonwater run moonwater.bam-stats@1.0.0 \
      --config '{"requireBgzfEof":~{require_eof_json}}' \
      --input "~{bam}" \
      --output "~{sample_id}.bam-stats.json" \
      --receipt "~{sample_id}.bam-stats.receipt.json"
    moonwater verify-receipt "~{sample_id}.bam-stats.receipt.json" \
      --input "~{bam}" \
      --output "~{sample_id}.bam-stats.json" > /dev/null

    moonwater run moonwater.bam-depth@1.0.0 \
      --config '{"chromMismatchPolicy":"~{chrom_mismatch_policy}","countDeletions":~{count_deletions_json},"depthThresholds":~{depth_thresholds_json},"dropoutDepth":~{dropout_depth},"includePanelQc":~{include_panel_qc_json},"minMapq":~{min_mapq},"primaryOnly":~{primary_only_json},"requireBgzfEof":~{require_eof_json}}' \
      --input-port "alignments=~{bam}" \
      --input-port "targets=~{panel_bed}" \
      --output "~{sample_id}.bam-depth.json" \
      --receipt "~{sample_id}.bam-depth.receipt.json"
    moonwater verify-receipt "~{sample_id}.bam-depth.receipt.json" \
      --input-port "alignments=~{bam}" \
      --input-port "targets=~{panel_bed}" \
      --output "~{sample_id}.bam-depth.json" > /dev/null
  >>>

  output {
    File stats_json = "~{sample_id}.bam-stats.json"
    File stats_receipt_json = "~{sample_id}.bam-stats.receipt.json"
    File depth_json = "~{sample_id}.bam-depth.json"
    File depth_receipt_json = "~{sample_id}.bam-depth.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "2 GiB"
  }
}

task ClinicalPanelVcfQc {
  input {
    String sample_id
    File variants_vcf
    File panel_bed
    File recipe_json
    Int threads = 2
    String container_image = "ghcr.io/gmanthony/moonwater:1.4.0-workflow"
  }

  command <<<
    set -euo pipefail
    moonwater check-recipe "~{recipe_json}" > /dev/null
    moonwater run-recipe "~{recipe_json}" \
      --input-port "variants=~{variants_vcf}" \
      --input-port "panel=~{panel_bed}" \
      --threads ~{threads} \
      --output "~{sample_id}.panel-vcf-qc.json" \
      --receipt "~{sample_id}.panel-vcf-qc.receipt.json"
    moonwater verify-receipt "~{sample_id}.panel-vcf-qc.receipt.json" \
      --recipe "~{recipe_json}" \
      --input-port "variants=~{variants_vcf}" \
      --input-port "panel=~{panel_bed}" \
      --output "~{sample_id}.panel-vcf-qc.json" \
      --threads ~{threads} > /dev/null
  >>>

  output {
    File summary_json = "~{sample_id}.panel-vcf-qc.json"
    File receipt_json = "~{sample_id}.panel-vcf-qc.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: threads
    memory: "2 GiB"
  }
}

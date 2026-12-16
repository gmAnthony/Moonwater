version 1.1

# Project Moonwater — Starter WDL 1.1 Workflow (Cromwell / MiniWDL / Terra)
#
# Runs deterministic Moonwater alignment summary (`moonwater.bam-stats@1.0.0`)
# and clinical panel VCF QC DAG (`recipes/clinical-panel-vcf-qc.json`) inside
# the signed GHCR workflow OCI image, emitting and verifying ADR-0008 SHA-256
# provenance receipts.

workflow MoonwaterPanelQc {
  input {
    String sample_id
    File bam
    File variants_vcf
    File panel_bed
    File recipe_json
    Boolean require_bgzf_eof = false
    Int threads = 2
    String moonwater_docker = "ghcr.io/gmanthony/moonwater:1.2.0-workflow"
  }

  call MoonwaterBamStats {
    input:
      sample_id = sample_id,
      bam = bam,
      require_bgzf_eof = require_bgzf_eof,
      docker_image = moonwater_docker
  }

  call MoonwaterRunPanelRecipe {
    input:
      sample_id = sample_id,
      variants_vcf = variants_vcf,
      panel_bed = panel_bed,
      recipe_json = recipe_json,
      threads = threads,
      docker_image = moonwater_docker
  }

  output {
    File bam_stats_json = MoonwaterBamStats.stats_json
    File bam_stats_receipt = MoonwaterBamStats.receipt_json
    File panel_vcf_qc_json = MoonwaterRunPanelRecipe.summary_json
    File panel_vcf_qc_receipt = MoonwaterRunPanelRecipe.receipt_json
  }
}

task MoonwaterBamStats {
  input {
    String sample_id
    File bam
    Boolean require_bgzf_eof = false
    String docker_image = "ghcr.io/gmanthony/moonwater:1.2.0-workflow"
  }

  String require_eof_json = if require_bgzf_eof then "true" else "false"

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
  >>>

  output {
    File stats_json = "~{sample_id}.bam-stats.json"
    File receipt_json = "~{sample_id}.bam-stats.receipt.json"
  }

  runtime {
    docker: docker_image
    cpu: 1
    memory: "1 GiB"
  }
}

task MoonwaterRunPanelRecipe {
  input {
    String sample_id
    File variants_vcf
    File panel_bed
    File recipe_json
    Int threads = 2
    String docker_image = "ghcr.io/gmanthony/moonwater:1.2.0-workflow"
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
    docker: docker_image
    cpu: threads
    memory: "2 GiB"
  }
}

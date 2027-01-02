version 1.0

# Project Moonwater — Long-Read & Oncology Glue Subworkflow (WDL 1.0)
#
# Composes six deterministic Moonwater Goal 5/6 tasks inside the signed GHCR
# workflow OCI image (`ghcr.io/gmanthony/moonwater:1.8.0-workflow`) to replace
# multi-container `samtools`/`bcftools`/`bedtools` glue steps bracketing
# external Tier C basecallers, aligners, and empirical callers (`Dorado`,
# `minimap2`, `DeepVariant`, `Mutect2`), emitting and offline-verifying
# ADR-0008 SHA-256 provenance receipts for every artifact:
#   1. BamLongreadQc       (moonwater.bam-longread-qc@0.1.0)
#   2. BamBinCounts        (moonwater.bam-bin-counts@0.1.0)
#   3. VcfPhaseStats       (moonwater.vcf-phase-stats@0.1.0)
#   4. BamModPileup        (moonwater.bam-mod-pileup@1.0.0)
#   5. ModPileupToFeatures (moonwater.mod-pileup-to-features@0.1.0)
#   6. LinearInfer         (moonwater.linear-infer@0.1.0, BYOW)
#
# Zero shipped clinical weights & scientific validation notice (Constitution Article 2):
# Moonwater ships ZERO clinical or diagnostic model weights. Users supply their
# own frozen `.safetensors` weights (BYOW). Component conformance and workflow
# receipt verification do NOT constitute clinical or biological validation
# (`scientificValidation: "not-provided"`). Whole-assay Performance
# Qualification (PQ) belongs to the laboratory.

workflow MoonwaterLongreadOncologyGlue {
  input {
    String sample_id
    File longread_bam
    File targets_bed
    File? cfdna_bam
    File windows_bed
    File phased_vcf
    File? mod_bam
    File manifest_bed
    File byow_model_safetensors

    # Optional scientific configuration overrides
    Boolean require_bgzf_eof = false
    String chrom_mismatch_policy = "reject"
    Int longread_min_mapq = 0
    Int longread_min_target_overlap_bp = 1
    String longread_length_thresholds_json = "[1000,5000,10000,20000,50000,100000]"
    Int bin_size_bp = 100000
    Int bin_min_mapq = 20
    String bin_paired_end_mode = "proper_first_in_pair"
    String bin_short_fragment_range_json = "[90,150]"
    String bin_long_fragment_range_json = "[151,220]"
    Boolean phase_allow_implicit_chrom_block = false
    Int? phase_genome_length_bp
    Boolean phase_pass_only = true
    String? phase_sample
    Boolean phase_snp_only = false
    String mod_base = "C"
    String mod_codes_json = "[\"m\"]"
    String feature_aggregation = "weighted_beta"
    String feature_missing_policy = "mask_and_emit_na"
    String linear_infer_mode = "linear"
    String linear_infer_activation = "softmax"
    String linear_infer_weight_tensor = "weight"
    String? linear_infer_bias_tensor = "bias"
    String linear_infer_feature_names_json = "null"
    String linear_infer_class_labels_json = "null"
    Boolean linear_infer_renormalize_missing = true
    Int? linear_infer_min_observed_features
    String? linear_infer_min_top_probability
    String linear_infer_temperature = "1.0"

    String container_image = "ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  }

  File resolved_cfdna_bam = select_first([cfdna_bam, longread_bam])
  File resolved_mod_bam = select_first([mod_bam, longread_bam])

  call BamLongreadQc {
    input:
      sample_id = sample_id,
      bam = longread_bam,
      targets_bed = targets_bed,
      chrom_mismatch_policy = chrom_mismatch_policy,
      length_thresholds_json = longread_length_thresholds_json,
      min_mapq = longread_min_mapq,
      min_target_overlap_bp = longread_min_target_overlap_bp,
      require_bgzf_eof = require_bgzf_eof,
      container_image = container_image
  }

  call BamBinCounts {
    input:
      sample_id = sample_id,
      bam = resolved_cfdna_bam,
      windows_bed = windows_bed,
      bin_size_bp = bin_size_bp,
      chrom_mismatch_policy = chrom_mismatch_policy,
      min_mapq = bin_min_mapq,
      paired_end_mode = bin_paired_end_mode,
      short_fragment_range_json = bin_short_fragment_range_json,
      long_fragment_range_json = bin_long_fragment_range_json,
      require_bgzf_eof = require_bgzf_eof,
      container_image = container_image
  }

  call VcfPhaseStats {
    input:
      sample_id = sample_id,
      vcf = phased_vcf,
      allow_implicit_chrom_block = phase_allow_implicit_chrom_block,
      genome_length_bp = phase_genome_length_bp,
      pass_only = phase_pass_only,
      sample_name = phase_sample,
      snp_only = phase_snp_only,
      container_image = container_image
  }

  call BamModPileup {
    input:
      sample_id = sample_id,
      bam = resolved_mod_bam,
      base = mod_base,
      mod_codes_json = mod_codes_json,
      require_bgzf_eof = require_bgzf_eof,
      container_image = container_image
  }

  call ModPileupToFeatures {
    input:
      sample_id = sample_id,
      manifest_bed = manifest_bed,
      pileup_bed = BamModPileup.pileup_bed,
      aggregation = feature_aggregation,
      chrom_mismatch_policy = chrom_mismatch_policy,
      missing_policy = feature_missing_policy,
      container_image = container_image
  }

  call LinearInfer {
    input:
      sample_id = sample_id,
      model_safetensors = byow_model_safetensors,
      features_tsv = ModPileupToFeatures.features_tsv,
      mode = linear_infer_mode,
      activation = linear_infer_activation,
      weight_tensor = linear_infer_weight_tensor,
      bias_tensor = linear_infer_bias_tensor,
      feature_names_json = linear_infer_feature_names_json,
      class_labels_json = linear_infer_class_labels_json,
      renormalize_missing = linear_infer_renormalize_missing,
      min_observed_features = linear_infer_min_observed_features,
      min_top_probability = linear_infer_min_top_probability,
      temperature = linear_infer_temperature,
      container_image = container_image
  }

  output {
    File longread_qc_json = BamLongreadQc.report_json
    File longread_qc_receipt_json = BamLongreadQc.receipt_json
    File bam_bin_counts_tsv = BamBinCounts.bins_tsv
    File bam_bin_counts_receipt_json = BamBinCounts.receipt_json
    File vcf_phase_stats_json = VcfPhaseStats.summary_json
    File vcf_phase_stats_receipt_json = VcfPhaseStats.receipt_json
    File mod_pileup_bed = BamModPileup.pileup_bed
    File mod_pileup_receipt_json = BamModPileup.receipt_json
    File mod_features_tsv = ModPileupToFeatures.features_tsv
    File mod_features_receipt_json = ModPileupToFeatures.receipt_json
    File linear_infer_predictions_json = LinearInfer.predictions_json
    File linear_infer_receipt_json = LinearInfer.receipt_json
  }
}

task BamLongreadQc {
  input {
    String sample_id
    File bam
    File targets_bed
    String chrom_mismatch_policy = "reject"
    Boolean include_secondary = false
    Boolean include_supplementary = false
    String length_thresholds_json = "[1000,5000,10000,20000,50000,100000]"
    Int min_mapq = 0
    Int min_target_overlap_bp = 1
    Boolean require_bgzf_eof = false
    String container_image = "ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  }

  String include_secondary_json = if include_secondary then "true" else "false"
  String include_supplementary_json = if include_supplementary then "true" else "false"
  String require_eof_json = if require_bgzf_eof then "true" else "false"

  command <<<
    set -euo pipefail
    moonwater run moonwater.bam-longread-qc@0.1.0 \
      --config '{"chromMismatchPolicy":"~{chrom_mismatch_policy}","includeSecondary":~{include_secondary_json},"includeSupplementary":~{include_supplementary_json},"lengthThresholds":~{length_thresholds_json},"minMapq":~{min_mapq},"minTargetOverlapBp":~{min_target_overlap_bp},"requireBgzfEof":~{require_eof_json}}' \
      --input-port "alignments=~{bam}" \
      --input-port "targets=~{targets_bed}" \
      --output "~{sample_id}.bam-longread-qc.json" \
      --receipt "~{sample_id}.bam-longread-qc.receipt.json"
    moonwater verify-receipt "~{sample_id}.bam-longread-qc.receipt.json" \
      --input-port "alignments=~{bam}" \
      --input-port "targets=~{targets_bed}" \
      --output "~{sample_id}.bam-longread-qc.json" > /dev/null
  >>>

  output {
    File report_json = "~{sample_id}.bam-longread-qc.json"
    File receipt_json = "~{sample_id}.bam-longread-qc.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "2 GiB"
  }
}

task BamBinCounts {
  input {
    String sample_id
    File bam
    File windows_bed
    Int bin_size_bp = 100000
    String chrom_mismatch_policy = "reject"
    Int exclude_flags = 1796
    String long_fragment_range_json = "[151,220]"
    Int max_fragment_length = 1000
    Int min_mapq = 20
    String paired_end_mode = "proper_first_in_pair"
    Boolean require_bgzf_eof = false
    String short_fragment_range_json = "[90,150]"
    String container_image = "ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  }

  String require_eof_json = if require_bgzf_eof then "true" else "false"

  command <<<
    set -euo pipefail
    moonwater run moonwater.bam-bin-counts@0.1.0 \
      --config '{"binSizeBp":~{bin_size_bp},"chromMismatchPolicy":"~{chrom_mismatch_policy}","excludeFlags":~{exclude_flags},"longFragmentRange":~{long_fragment_range_json},"maxFragmentLength":~{max_fragment_length},"minMapq":~{min_mapq},"pairedEndMode":"~{paired_end_mode}","requireBgzfEof":~{require_eof_json},"shortFragmentRange":~{short_fragment_range_json}}' \
      --input-port "alignments=~{bam}" \
      --input-port "windows=~{windows_bed}" \
      --output "~{sample_id}.bam-bin-counts.tsv" \
      --receipt "~{sample_id}.bam-bin-counts.receipt.json"
    moonwater verify-receipt "~{sample_id}.bam-bin-counts.receipt.json" \
      --input-port "alignments=~{bam}" \
      --input-port "windows=~{windows_bed}" \
      --output "~{sample_id}.bam-bin-counts.tsv" > /dev/null
  >>>

  output {
    File bins_tsv = "~{sample_id}.bam-bin-counts.tsv"
    File receipt_json = "~{sample_id}.bam-bin-counts.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "2 GiB"
  }
}

task VcfPhaseStats {
  input {
    String sample_id
    File vcf
    Boolean allow_implicit_chrom_block = false
    Int? genome_length_bp
    Boolean pass_only = true
    String? sample_name
    Boolean snp_only = false
    String container_image = "ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  }

  String allow_implicit_json = if allow_implicit_chrom_block then "true" else "false"
  String genome_length_json = if defined(genome_length_bp) then "~{select_first([genome_length_bp, 0])}" else "null"
  String pass_only_json = if pass_only then "true" else "false"
  String sample_name_json = if defined(sample_name) then "\"~{select_first([sample_name, ""])}\"" else "null"
  String snp_only_json = if snp_only then "true" else "false"

  command <<<
    set -euo pipefail
    moonwater run moonwater.vcf-phase-stats@0.1.0 \
      --config '{"allowImplicitChromBlock":~{allow_implicit_json},"genomeLengthBp":~{genome_length_json},"passOnly":~{pass_only_json},"sample":~{sample_name_json},"snpOnly":~{snp_only_json}}' \
      --input "~{vcf}" \
      --output "~{sample_id}.vcf-phase-stats.json" \
      --receipt "~{sample_id}.vcf-phase-stats.receipt.json"
    moonwater verify-receipt "~{sample_id}.vcf-phase-stats.receipt.json" \
      --input "~{vcf}" \
      --output "~{sample_id}.vcf-phase-stats.json" > /dev/null
  >>>

  output {
    File summary_json = "~{sample_id}.vcf-phase-stats.json"
    File receipt_json = "~{sample_id}.vcf-phase-stats.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "1 GiB"
  }
}

task BamModPileup {
  input {
    String sample_id
    File bam
    String base = "C"
    String mod_codes_json = "[\"m\"]"
    Int min_mapq = 0
    Int min_mod_prob_byte = 128
    Int max_unmod_prob_byte = 127
    Int min_valid_cov = 1
    Boolean primary_only = true
    Boolean require_bgzf_eof = false
    String container_image = "ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  }

  String primary_only_json = if primary_only then "true" else "false"
  String require_eof_json = if require_bgzf_eof then "true" else "false"

  command <<<
    set -euo pipefail
    moonwater run moonwater.bam-mod-pileup@1.0.0 \
      --config '{"base":"~{base}","maxUnmodProbByte":~{max_unmod_prob_byte},"minMapq":~{min_mapq},"minModProbByte":~{min_mod_prob_byte},"minValidCov":~{min_valid_cov},"modCodes":~{mod_codes_json},"primaryOnly":~{primary_only_json},"requireBgzfEof":~{require_eof_json}}' \
      --input "~{bam}" \
      --output "~{sample_id}.mod-pileup.bed" \
      --receipt "~{sample_id}.mod-pileup.receipt.json"
    moonwater verify-receipt "~{sample_id}.mod-pileup.receipt.json" \
      --input "~{bam}" \
      --output "~{sample_id}.mod-pileup.bed" > /dev/null
  >>>

  output {
    File pileup_bed = "~{sample_id}.mod-pileup.bed"
    File receipt_json = "~{sample_id}.mod-pileup.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "2 GiB"
  }
}

task ModPileupToFeatures {
  input {
    String sample_id
    File manifest_bed
    File pileup_bed
    String aggregation = "weighted_beta"
    String chrom_mismatch_policy = "reject"
    Int min_valid_coverage = 1
    String missing_policy = "mask_and_emit_na"
    String output_format = "tsv"
    String container_image = "ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  }

  command <<<
    set -euo pipefail
    moonwater run moonwater.mod-pileup-to-features@0.1.0 \
      --config '{"aggregation":"~{aggregation}","chromMismatchPolicy":"~{chrom_mismatch_policy}","minValidCoverage":~{min_valid_coverage},"missingPolicy":"~{missing_policy}","outputFormat":"~{output_format}","sampleId":"~{sample_id}"}' \
      --input-port "manifest=~{manifest_bed}" \
      --input-port "pileup=~{pileup_bed}" \
      --output "~{sample_id}.mod-features.tsv" \
      --receipt "~{sample_id}.mod-features.receipt.json"
    moonwater verify-receipt "~{sample_id}.mod-features.receipt.json" \
      --input-port "manifest=~{manifest_bed}" \
      --input-port "pileup=~{pileup_bed}" \
      --output "~{sample_id}.mod-features.tsv" > /dev/null
  >>>

  output {
    File features_tsv = "~{sample_id}.mod-features.tsv"
    File receipt_json = "~{sample_id}.mod-features.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "1 GiB"
  }
}

task LinearInfer {
  input {
    String sample_id
    File model_safetensors
    File features_tsv
    String mode = "linear"
    String activation = "softmax"
    String weight_tensor = "weight"
    String? bias_tensor = "bias"
    String feature_names_json = "null"
    String class_labels_json = "null"
    Boolean renormalize_missing = true
    Int? min_observed_features
    String? min_top_probability
    String temperature = "1.0"
    String container_image = "ghcr.io/gmanthony/moonwater:1.8.0-workflow"
  }

  String bias_tensor_json = if defined(bias_tensor) then "\"~{select_first([bias_tensor, ""])}\"" else "null"
  String renormalize_json = if renormalize_missing then "true" else "false"
  String min_obs_features_json = if defined(min_observed_features) then "~{select_first([min_observed_features, 0])}" else "null"
  String min_top_prob_json = if defined(min_top_probability) then "\"~{select_first([min_top_probability, ""])}\"" else "null"

  command <<<
    set -euo pipefail
    moonwater run moonwater.linear-infer@0.1.0 \
      --config '{"activation":"~{activation}","biasTensor":~{bias_tensor_json},"classLabels":~{class_labels_json},"featureNames":~{feature_names_json},"format":"feature_tsv","minObservedFeatures":~{min_obs_features_json},"minTopProbability":~{min_top_prob_json},"mode":"~{mode}","renormalizeMissing":~{renormalize_json},"sampleId":"~{sample_id}","temperature":"~{temperature}","weightTensor":"~{weight_tensor}"}' \
      --input-port "model=~{model_safetensors}" \
      --input-port "features=~{features_tsv}" \
      --output "~{sample_id}.linear-infer.json" \
      --receipt "~{sample_id}.linear-infer.receipt.json"
    moonwater verify-receipt "~{sample_id}.linear-infer.receipt.json" \
      --input-port "model=~{model_safetensors}" \
      --input-port "features=~{features_tsv}" \
      --output "~{sample_id}.linear-infer.json" > /dev/null
  >>>

  output {
    File predictions_json = "~{sample_id}.linear-infer.json"
    File receipt_json = "~{sample_id}.linear-infer.receipt.json"
  }

  runtime {
    docker: container_image
    cpu: 1
    memory: "1 GiB"
  }
}

/-
  Project Moonwater — Axiom Audit Module
  Imports all formal proof libraries and prints the exact axioms used by every
  headline theorem. Checked by `scripts/ci/check-formal.sh` to enforce zero
  `sorryAx` and zero custom axioms.
  License: MIT OR Apache-2.0
-/
import Moonwater

-- IntervalAlgebra (`bed-merge`, `bed-complement`, `bed-slop`, `bed-intersect`, `vcf-bed-intersect`, `bed-stats`, `bed-windows`, `gff-to-bed`, `bed-map`, `bed-nuc`, `bed-liftover`, `bed-sample`)
#print axioms Moonwater.IntervalAlgebra.mergeSorted_canonical
#print axioms Moonwater.IntervalAlgebra.mem_mergeSorted
#print axioms Moonwater.IntervalAlgebra.mergeSorted_idempotent
#print axioms Moonwater.IntervalAlgebra.complementSorted_canonical
#print axioms Moonwater.IntervalAlgebra.mem_complementSorted
#print axioms Moonwater.IntervalAlgebra.slopInterval_bounds
#print axioms Moonwater.IntervalAlgebra.slopInterval_contains
#print axioms Moonwater.IntervalAlgebra.mem_intervalIntersect
#print axioms Moonwater.IntervalAlgebra.intervalIntersect_comm
#print axioms Moonwater.IntervalAlgebra.intervalIntersect_idem
#print axioms Moonwater.IntervalAlgebra.totalLen_mergeSorted_le
#print axioms Moonwater.IntervalAlgebra.totalLen_mergeSorted_canonical
#print axioms Moonwater.IntervalAlgebra.mem_tileWindows
#print axioms Moonwater.IntervalAlgebra.tileWindows_nonOverlapping
#print axioms Moonwater.IntervalAlgebra.gff_bed_bijection
#print axioms Moonwater.IntervalAlgebra.bedMap_sum_append
#print axioms Moonwater.IntervalAlgebra.bedMap_agg_bounds
#print axioms Moonwater.IntervalAlgebra.bedNuc_base_conservation
#print axioms Moonwater.IntervalAlgebra.liftover_revCoord_involutive
#print axioms Moonwater.IntervalAlgebra.liftover_minMatch_mono
#print axioms Moonwater.IntervalAlgebra.bedSample_reservoir_invariants
#print axioms Moonwater.IntervalAlgebra.subtractSorted_canonical
#print axioms Moonwater.IntervalAlgebra.mem_subtractSorted
#print axioms Moonwater.IntervalAlgebra.subtract_minOverlap_mono

-- VcfNormalize (`vcf-normalize`, Tan, Abecasis & Kang 2015 Algorithm 1)
#print axioms Moonwater.VcfNormalize.normalize_preserves_ref
#print axioms Moonwater.VcfNormalize.normalize_preserves_haplotype
#print axioms Moonwater.VcfNormalize.normalize_parsimonious

-- ParallelMonoid (`seq-stats`, `seq-qual`, `vcf-stats`, `bam-stats`, `bam-depth`, `gff-stats`, `seq-kmer`, `bam-allele-counts`, `bam-umi-stats`, `bam-chimeric`, `bam-mod-pileup`)
#print axioms Moonwater.ParallelMonoid.combine_empty_left
#print axioms Moonwater.ParallelMonoid.combine_empty_right
#print axioms Moonwater.ParallelMonoid.combine_assoc
#print axioms Moonwater.ParallelMonoid.combine_comm
#print axioms Moonwater.ParallelMonoid.reduceSerial_append
#print axioms Moonwater.ParallelMonoid.reduceChunked_eq_reduceSerial
#print axioms Moonwater.ParallelMonoid.reduceChunkedGen_eq_reduceSerialGen
#print axioms Moonwater.ParallelMonoid.natMap_chunked_eq_serial
#print axioms Moonwater.ParallelMonoid.countVec_chunked_eq_serial
#print axioms Moonwater.ParallelMonoid.gffStats_chunked_eq_serial
#print axioms Moonwater.ParallelMonoid.pairCountMap_chunked_eq_serial

-- RecipeDag (ADR-0011 multi-port DAG & ADR-0016 wave-decomposed stage-cut streaming plan)
#print axioms Moonwater.RecipeDag.topoOrder_edges_forward
#print axioms Moonwater.RecipeDag.stagedEval_all_inputs_ready
#print axioms Moonwater.RecipeDag.stagedEval_completes_all
#print axioms Moonwater.RecipeDag.tree_has_no_fanin
#print axioms Moonwater.RecipeDag.wavePlan_stageCut_ready
#print axioms Moonwater.RecipeDag.wavePlan_stream_no_fanin
#print axioms Moonwater.RecipeDag.wavePlan_no_cross_wave_cycle
#print axioms Moonwater.RecipeDag.wavePlan_completes_all

-- ModPileupMonoid (`mod-pileup-merge`, ADR-0018 intraoperative batch accumulation)
#print axioms Moonwater.ModPileupMonoid.merge_empty_left
#print axioms Moonwater.ModPileupMonoid.merge_empty_right
#print axioms Moonwater.ModPileupMonoid.merge_assoc
#print axioms Moonwater.ModPileupMonoid.merge_comm
#print axioms Moonwater.ModPileupMonoid.merge_validCov_add
#print axioms Moonwater.ModPileupMonoid.mergeBatches_append
#print axioms Moonwater.ModPileupMonoid.mergeChunked_eq_mergeBatches

-- GenomicIndex (`moonwater-bamio::index` / `bam-index` / `bam-cat` / `fasta-index` / `tabix-index` / `vcf-concat`, ADR-0017, ADR-0026, ADR-0033)
#print axioms Moonwater.GenomicIndex.virtualOffset_roundtrip
#print axioms Moonwater.GenomicIndex.virtualOffset_order_lex
#print axioms Moonwater.GenomicIndex.levelOffset_disjoint
#print axioms Moonwater.GenomicIndex.reg2bin_covers_interval
#print axioms Moonwater.GenomicIndex.reg2bins_overlap_sound
#print axioms Moonwater.GenomicIndex.linearIndex_window_covers
#print axioms Moonwater.GenomicIndex.bamCat_records_assoc
#print axioms Moonwater.GenomicIndex.faiOffset_strict_mono
#print axioms Moonwater.GenomicIndex.tabix_vcf_symbolic_end_valid
#print axioms Moonwater.GenomicIndex.vcfConcat_monotonic_boundary

-- ParallelBgzf (`bgzf-compress` / `gzip-decompress` / `bamio` `--threads`, ADR-0017 Pillar 4)
#print axioms Moonwater.ParallelBgzf.splitBlocks_concat
#print axioms Moonwater.ParallelBgzf.compressParallel_eq_compressSerial
#print axioms Moonwater.ParallelBgzf.bgzfFrame_deterministic
#print axioms Moonwater.ParallelBgzf.bgzfBlocks_roundtrip
#print axioms Moonwater.ParallelBgzf.decompress_compress_roundtrip

-- SequenceTransforms (`seq-revcomp`, `seq-filter`, `vcf-filter`, `chrom-rename`, `seq-trim`, `seq-detect`, `fastq-pair-check`, `redact`)
#print axioms Moonwater.SequenceTransforms.complementBase_involutive
#print axioms Moonwater.SequenceTransforms.revcomp_length
#print axioms Moonwater.SequenceTransforms.revcomp_involutive
#print axioms Moonwater.SequenceTransforms.filter_append
#print axioms Moonwater.SequenceTransforms.filter_idempotent
#print axioms Moonwater.SequenceTransforms.rename_preserves_length
#print axioms Moonwater.SequenceTransforms.rename_bijective_roundtrip
#print axioms Moonwater.SequenceTransforms.seqTrim_mott_bounds
#print axioms Moonwater.SequenceTransforms.seqDetect_classify_exclusive
#print axioms Moonwater.SequenceTransforms.fastqPairCheck_iff_eq
#print axioms Moonwater.SequenceTransforms.redact_mask_length_and_idempotent

-- CodecAndMetrics (`vcf-concordance`, `allele-concordance`, `vcf-to-bcf`, `bcf-to-vcf`, `mlp-infer`, `vcf-query`, `bam-time-slice`, `bam-longread-qc`, `vcf-phase-stats`, `mod-pileup-to-features`, `bam-bin-counts`, `linear-infer`)
#print axioms Moonwater.CodecAndMetrics.vcfConcordance_f1_bounds
#print axioms Moonwater.CodecAndMetrics.alleleConcordance_loh_partition
#print axioms Moonwater.CodecAndMetrics.alleleConcordance_symm
#print axioms Moonwater.CodecAndMetrics.vcf_bcf_stream_roundtrip
#print axioms Moonwater.CodecAndMetrics.bcf_vcf_stream_roundtrip
#print axioms Moonwater.CodecAndMetrics.mlp_relu_nonneg
#print axioms Moonwater.CodecAndMetrics.mlp_affine_length
#print axioms Moonwater.CodecAndMetrics.mlp_reluLayer_nonneg
#print axioms Moonwater.CodecAndMetrics.mlp_argmax_shift_invariant
#print axioms Moonwater.CodecAndMetrics.vcfQuery_long_row_count
#print axioms Moonwater.CodecAndMetrics.vcfQuery_wide_column_count
#print axioms Moonwater.CodecAndMetrics.timeSlice_window_idempotent
#print axioms Moonwater.CodecAndMetrics.timeSlice_elapsed_shift_equiv
#print axioms Moonwater.CodecAndMetrics.timeSlice_adjacent_partition
#print axioms Moonwater.CodecAndMetrics.longreadQc_n50_n90_order
#print axioms Moonwater.CodecAndMetrics.longreadQc_adaptive_partition
#print axioms Moonwater.CodecAndMetrics.vcfPhaseStats_ng50_le_n50
#print axioms Moonwater.CodecAndMetrics.vcfPhaseStats_blockSpan_nonneg_and_mono
#print axioms Moonwater.CodecAndMetrics.modPileupToFeatures_weighted_assoc
#print axioms Moonwater.CodecAndMetrics.modPileupToFeatures_observed_mono
#print axioms Moonwater.CodecAndMetrics.bamBinCounts_midpoint_in_bounds
#print axioms Moonwater.CodecAndMetrics.bamBinCounts_short_long_disjoint_bound
#print axioms Moonwater.CodecAndMetrics.linearInfer_masked_dot_zero_unobserved
#print axioms Moonwater.CodecAndMetrics.linearInfer_abstention_mono

-- ExternalSortMerge (`bam-merge`, `bam-sort`, ADR-0038 §3.4)
#print axioms Moonwater.ExternalSortMerge.isSorted_iff_Sorted
#print axioms Moonwater.ExternalSortMerge.bamCoord_unplaced_after
#print axioms Moonwater.ExternalSortMerge.mergeTwo_perm
#print axioms Moonwater.ExternalSortMerge.mergeTwo_sorted
#print axioms Moonwater.ExternalSortMerge.mergeTwo_assoc
#print axioms Moonwater.ExternalSortMerge.kwayMerge_sorted
#print axioms Moonwater.ExternalSortMerge.kwayMerge_perm
#print axioms Moonwater.ExternalSortMerge.kwayMerge_stable
#print axioms Moonwater.ExternalSortMerge.multiPassMerge_eq_kwayMerge
#print axioms Moonwater.ExternalSortMerge.externalSort_correct
#print axioms Moonwater.ExternalSortMerge.externalSort_spill_fanin_eq

-- TreeInference (`tree-infer`, ADR-0039 §3.5)
#print axioms Moonwater.TreeInference.splitOp_boundary_eq
#print axioms Moonwater.TreeInference.topo_traverse_reaches_leaf
#print axioms Moonwater.TreeInference.traverseFuel_sufficient_eq
#print axioms Moonwater.TreeInference.missing_feature_routes_default
#print axioms Moonwater.TreeInference.traverseTree_unreferenced_feature_invariant
#print axioms Moonwater.TreeInference.ensemble_eval_terminates_in_bounds
#print axioms Moonwater.TreeInference.ensemble_unreferenced_feature_invariant
#print axioms Moonwater.TreeInference.abstention_monotone
#print axioms Moonwater.TreeInference.abstention_all_missing_triggers





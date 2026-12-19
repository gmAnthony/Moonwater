/-
  Project Moonwater — Axiom Audit Module
  Imports all formal proof libraries and prints the exact axioms used by every
  headline theorem. Checked by `scripts/ci/check-formal.sh` to enforce zero
  `sorryAx` and zero custom axioms.
  License: MIT OR Apache-2.0
-/
import Moonwater

-- IntervalAlgebra (`bed-merge`, `bed-complement`, `bed-slop`)
#print axioms Moonwater.IntervalAlgebra.mergeSorted_canonical
#print axioms Moonwater.IntervalAlgebra.mem_mergeSorted
#print axioms Moonwater.IntervalAlgebra.mergeSorted_idempotent
#print axioms Moonwater.IntervalAlgebra.complementSorted_canonical
#print axioms Moonwater.IntervalAlgebra.mem_complementSorted
#print axioms Moonwater.IntervalAlgebra.slopInterval_bounds
#print axioms Moonwater.IntervalAlgebra.slopInterval_contains

-- VcfNormalize (`vcf-normalize`, Tan, Abecasis & Kang 2015 Algorithm 1)
#print axioms Moonwater.VcfNormalize.normalize_preserves_ref
#print axioms Moonwater.VcfNormalize.normalize_preserves_haplotype
#print axioms Moonwater.VcfNormalize.normalize_parsimonious

-- ParallelMonoid (`seq-stats`, ADR-0006 `--threads` determinism)
#print axioms Moonwater.ParallelMonoid.combine_empty_left
#print axioms Moonwater.ParallelMonoid.combine_empty_right
#print axioms Moonwater.ParallelMonoid.combine_assoc
#print axioms Moonwater.ParallelMonoid.combine_comm
#print axioms Moonwater.ParallelMonoid.reduceSerial_append
#print axioms Moonwater.ParallelMonoid.reduceChunked_eq_reduceSerial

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

-- GenomicIndex (`moonwater-bamio::index` / `moonwater slice`, ADR-0017 Pillar 5)
#print axioms Moonwater.GenomicIndex.virtualOffset_roundtrip
#print axioms Moonwater.GenomicIndex.virtualOffset_order_lex
#print axioms Moonwater.GenomicIndex.levelOffset_disjoint
#print axioms Moonwater.GenomicIndex.reg2bin_covers_interval
#print axioms Moonwater.GenomicIndex.reg2bins_overlap_sound

-- ParallelBgzf (`bgzf-compress` / `bamio` `--threads`, ADR-0017 Pillar 4)
#print axioms Moonwater.ParallelBgzf.splitBlocks_concat
#print axioms Moonwater.ParallelBgzf.compressParallel_eq_compressSerial
#print axioms Moonwater.ParallelBgzf.bgzfFrame_deterministic
#print axioms Moonwater.ParallelBgzf.bgzfBlocks_roundtrip


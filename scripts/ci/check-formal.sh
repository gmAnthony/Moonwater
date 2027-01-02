#!/usr/bin/env bash
set -euo pipefail

# Project Moonwater — Lean 4 Formal Verification Gate
# Builds the zero-dependency Lean 4 specification proof library (`formal/lean/`),
# audits `#print axioms` for every headline theorem, and rejects any `sorry`,
# `admit`, `partial`, `sorryAx`, or custom `axiom` declarations.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LEAN_DIR="$ROOT_DIR/formal/lean"

if ! command -v lake >/dev/null 2>&1; then
  if [[ -x "${HOME}/.elan/bin/lake" ]]; then
    export PATH="${HOME}/.elan/bin:${PATH}"
  else
    echo "error: 'lake' not found in PATH or \$HOME/.elan/bin" >&2
    exit 1
  fi
fi

echo "==> Checking Lean toolchain"
(cd "$LEAN_DIR" && lean --version && lake --version)

echo "==> Auditing proof sources for forbidden tokens (sorry, admit, partial, axiom)"
PROOF_FILES=(
  "$LEAN_DIR/Moonwater.lean"
  "$LEAN_DIR/Moonwater/IntervalAlgebra.lean"
  "$LEAN_DIR/Moonwater/VcfNormalize.lean"
  "$LEAN_DIR/Moonwater/ParallelMonoid.lean"
  "$LEAN_DIR/Moonwater/RecipeDag.lean"
  "$LEAN_DIR/Moonwater/ModPileupMonoid.lean"
  "$LEAN_DIR/Moonwater/GenomicIndex.lean"
  "$LEAN_DIR/Moonwater/ParallelBgzf.lean"
  "$LEAN_DIR/Moonwater/SequenceTransforms.lean"
  "$LEAN_DIR/Moonwater/CodecAndMetrics.lean"
  "$LEAN_DIR/Moonwater/ExternalSortMerge.lean"
  "$LEAN_DIR/Moonwater/TreeInference.lean"
)

if grep -nE '\b(sorry|admit|partial)\b|^[[:space:]]*(private[[:space:]]+|protected[[:space:]]+)?axiom[[:space:]]' "${PROOF_FILES[@]}"; then
  echo "error: forbidden proof escape hatch (sorry/admit/partial/axiom) found in formal/lean/" >&2
  exit 1
fi

echo "==> Building Moonwater Lean 4 proof library (zero external dependencies)"
BUILD_LOG="$(mktemp)"
AXIOM_LOG="$(mktemp)"
trap 'rm -f "$BUILD_LOG" "$AXIOM_LOG"' EXIT

(cd "$LEAN_DIR" && lake build) 2>&1 | tee "$BUILD_LOG"

if grep -qE '^warning:' "$BUILD_LOG"; then
  echo "error: Lean build emitted compiler warnings" >&2
  exit 1
fi

echo "==> Auditing theorem axioms via Moonwater/VerifyAxioms.lean"
(cd "$LEAN_DIR" && lake env lean Moonwater/VerifyAxioms.lean) 2>&1 | tee "$AXIOM_LOG"

if grep -qE '^warning:|^error:' "$AXIOM_LOG"; then
  echo "error: VerifyAxioms.lean emitted warnings or errors" >&2
  exit 1
fi

if grep -q 'sorryAx' "$AXIOM_LOG"; then
  echo "error: sorryAx detected in theorem axioms!" >&2
  exit 1
fi

# Verify every theorem uses strictly Lean 4's standard foundational axioms only
# (propext, Classical.choice, Quot.sound) and zero custom axioms.
python3 - "$AXIOM_LOG" <<'PY'
import re
import sys

log_path = sys.argv[1]
allowed_axioms = {"propext", "Classical.choice", "Quot.sound"}
required_theorems = [
    "Moonwater.IntervalAlgebra.mergeSorted_canonical",
    "Moonwater.IntervalAlgebra.mem_mergeSorted",
    "Moonwater.IntervalAlgebra.mergeSorted_idempotent",
    "Moonwater.IntervalAlgebra.complementSorted_canonical",
    "Moonwater.IntervalAlgebra.mem_complementSorted",
    "Moonwater.IntervalAlgebra.slopInterval_bounds",
    "Moonwater.IntervalAlgebra.slopInterval_contains",
    "Moonwater.IntervalAlgebra.mem_intervalIntersect",
    "Moonwater.IntervalAlgebra.intervalIntersect_comm",
    "Moonwater.IntervalAlgebra.intervalIntersect_idem",
    "Moonwater.IntervalAlgebra.totalLen_mergeSorted_le",
    "Moonwater.IntervalAlgebra.totalLen_mergeSorted_canonical",
    "Moonwater.IntervalAlgebra.mem_tileWindows",
    "Moonwater.IntervalAlgebra.tileWindows_nonOverlapping",
    "Moonwater.IntervalAlgebra.gff_bed_bijection",
    "Moonwater.IntervalAlgebra.bedMap_sum_append",
    "Moonwater.IntervalAlgebra.bedMap_agg_bounds",
    "Moonwater.IntervalAlgebra.bedNuc_base_conservation",
    "Moonwater.IntervalAlgebra.liftover_revCoord_involutive",
    "Moonwater.IntervalAlgebra.liftover_minMatch_mono",
    "Moonwater.IntervalAlgebra.bedSample_reservoir_invariants",
    "Moonwater.IntervalAlgebra.subtractSorted_canonical",
    "Moonwater.IntervalAlgebra.mem_subtractSorted",
    "Moonwater.IntervalAlgebra.subtract_minOverlap_mono",
    "Moonwater.VcfNormalize.normalize_preserves_ref",
    "Moonwater.VcfNormalize.normalize_preserves_haplotype",
    "Moonwater.VcfNormalize.normalize_parsimonious",
    "Moonwater.ParallelMonoid.combine_empty_left",
    "Moonwater.ParallelMonoid.combine_empty_right",
    "Moonwater.ParallelMonoid.combine_assoc",
    "Moonwater.ParallelMonoid.combine_comm",
    "Moonwater.ParallelMonoid.reduceSerial_append",
    "Moonwater.ParallelMonoid.reduceChunked_eq_reduceSerial",
    "Moonwater.ParallelMonoid.reduceChunkedGen_eq_reduceSerialGen",
    "Moonwater.ParallelMonoid.natMap_chunked_eq_serial",
    "Moonwater.ParallelMonoid.countVec_chunked_eq_serial",
    "Moonwater.ParallelMonoid.gffStats_chunked_eq_serial",
    "Moonwater.ParallelMonoid.pairCountMap_chunked_eq_serial",
    "Moonwater.RecipeDag.topoOrder_edges_forward",
    "Moonwater.RecipeDag.stagedEval_all_inputs_ready",
    "Moonwater.RecipeDag.stagedEval_completes_all",
    "Moonwater.RecipeDag.tree_has_no_fanin",
    "Moonwater.RecipeDag.wavePlan_stageCut_ready",
    "Moonwater.RecipeDag.wavePlan_stream_no_fanin",
    "Moonwater.RecipeDag.wavePlan_no_cross_wave_cycle",
    "Moonwater.RecipeDag.wavePlan_completes_all",
    "Moonwater.ModPileupMonoid.merge_empty_left",
    "Moonwater.ModPileupMonoid.merge_empty_right",
    "Moonwater.ModPileupMonoid.merge_assoc",
    "Moonwater.ModPileupMonoid.merge_comm",
    "Moonwater.ModPileupMonoid.merge_validCov_add",
    "Moonwater.ModPileupMonoid.mergeBatches_append",
    "Moonwater.ModPileupMonoid.mergeChunked_eq_mergeBatches",
    "Moonwater.GenomicIndex.virtualOffset_roundtrip",
    "Moonwater.GenomicIndex.virtualOffset_order_lex",
    "Moonwater.GenomicIndex.levelOffset_disjoint",
    "Moonwater.GenomicIndex.reg2bin_covers_interval",
    "Moonwater.GenomicIndex.reg2bins_overlap_sound",
    "Moonwater.GenomicIndex.linearIndex_window_covers",
    "Moonwater.GenomicIndex.bamCat_records_assoc",
    "Moonwater.GenomicIndex.faiOffset_strict_mono",
    "Moonwater.GenomicIndex.tabix_vcf_symbolic_end_valid",
    "Moonwater.GenomicIndex.vcfConcat_monotonic_boundary",
    "Moonwater.ParallelBgzf.splitBlocks_concat",
    "Moonwater.ParallelBgzf.compressParallel_eq_compressSerial",
    "Moonwater.ParallelBgzf.bgzfFrame_deterministic",
    "Moonwater.ParallelBgzf.bgzfBlocks_roundtrip",
    "Moonwater.ParallelBgzf.decompress_compress_roundtrip",
    "Moonwater.SequenceTransforms.complementBase_involutive",
    "Moonwater.SequenceTransforms.revcomp_length",
    "Moonwater.SequenceTransforms.revcomp_involutive",
    "Moonwater.SequenceTransforms.filter_append",
    "Moonwater.SequenceTransforms.filter_idempotent",
    "Moonwater.SequenceTransforms.rename_preserves_length",
    "Moonwater.SequenceTransforms.rename_bijective_roundtrip",
    "Moonwater.SequenceTransforms.seqTrim_mott_bounds",
    "Moonwater.SequenceTransforms.seqDetect_classify_exclusive",
    "Moonwater.SequenceTransforms.fastqPairCheck_iff_eq",
    "Moonwater.SequenceTransforms.redact_mask_length_and_idempotent",
    "Moonwater.CodecAndMetrics.vcfConcordance_f1_bounds",
    "Moonwater.CodecAndMetrics.alleleConcordance_loh_partition",
    "Moonwater.CodecAndMetrics.alleleConcordance_symm",
    "Moonwater.CodecAndMetrics.vcf_bcf_stream_roundtrip",
    "Moonwater.CodecAndMetrics.bcf_vcf_stream_roundtrip",
    "Moonwater.CodecAndMetrics.mlp_relu_nonneg",
    "Moonwater.CodecAndMetrics.mlp_affine_length",
    "Moonwater.CodecAndMetrics.mlp_reluLayer_nonneg",
    "Moonwater.CodecAndMetrics.mlp_argmax_shift_invariant",
    "Moonwater.CodecAndMetrics.vcfQuery_long_row_count",
    "Moonwater.CodecAndMetrics.vcfQuery_wide_column_count",
    "Moonwater.CodecAndMetrics.timeSlice_window_idempotent",
    "Moonwater.CodecAndMetrics.timeSlice_elapsed_shift_equiv",
    "Moonwater.CodecAndMetrics.timeSlice_adjacent_partition",
    "Moonwater.CodecAndMetrics.longreadQc_n50_n90_order",
    "Moonwater.CodecAndMetrics.longreadQc_adaptive_partition",
    "Moonwater.CodecAndMetrics.vcfPhaseStats_ng50_le_n50",
    "Moonwater.CodecAndMetrics.vcfPhaseStats_blockSpan_nonneg_and_mono",
    "Moonwater.CodecAndMetrics.modPileupToFeatures_weighted_assoc",
    "Moonwater.CodecAndMetrics.modPileupToFeatures_observed_mono",
    "Moonwater.CodecAndMetrics.bamBinCounts_midpoint_in_bounds",
    "Moonwater.CodecAndMetrics.bamBinCounts_short_long_disjoint_bound",
    "Moonwater.CodecAndMetrics.linearInfer_masked_dot_zero_unobserved",
    "Moonwater.CodecAndMetrics.linearInfer_abstention_mono",
    "Moonwater.ExternalSortMerge.isSorted_iff_Sorted",
    "Moonwater.ExternalSortMerge.bamCoord_unplaced_after",
    "Moonwater.ExternalSortMerge.mergeTwo_perm",
    "Moonwater.ExternalSortMerge.mergeTwo_sorted",
    "Moonwater.ExternalSortMerge.mergeTwo_assoc",
    "Moonwater.ExternalSortMerge.kwayMerge_sorted",
    "Moonwater.ExternalSortMerge.kwayMerge_perm",
    "Moonwater.ExternalSortMerge.kwayMerge_stable",
    "Moonwater.ExternalSortMerge.multiPassMerge_eq_kwayMerge",
    "Moonwater.ExternalSortMerge.externalSort_correct",
    "Moonwater.ExternalSortMerge.externalSort_spill_fanin_eq",
    "Moonwater.TreeInference.splitOp_boundary_eq",
    "Moonwater.TreeInference.topo_traverse_reaches_leaf",
    "Moonwater.TreeInference.traverseFuel_sufficient_eq",
    "Moonwater.TreeInference.missing_feature_routes_default",
    "Moonwater.TreeInference.traverseTree_unreferenced_feature_invariant",
    "Moonwater.TreeInference.ensemble_eval_terminates_in_bounds",
    "Moonwater.TreeInference.ensemble_unreferenced_feature_invariant",
    "Moonwater.TreeInference.abstention_monotone",
    "Moonwater.TreeInference.abstention_all_missing_triggers",
]

with open(log_path, "r", encoding="utf-8") as fh:
    lines = [line.strip() for line in fh if line.strip()]

found = {}
dep_re = re.compile(r"^'([^']+)' depends on axioms: \[([^\]]*)\]$")
none_re = re.compile(r"^'([^']+)' does not depend on any axioms$")

for line in lines:
    m_dep = dep_re.match(line)
    m_none = none_re.match(line)
    if m_dep:
        thm = m_dep.group(1)
        axioms = [a.strip() for a in m_dep.group(2).split(",") if a.strip()]
        bad = [a for a in axioms if a not in allowed_axioms]
        if bad:
            sys.exit(f"error: theorem '{thm}' depends on disallowed axiom(s): {bad}")
        found[thm] = axioms
    elif m_none:
        found[m_none.group(1)] = []
    else:
        sys.exit(f"error: unexpected output from VerifyAxioms.lean: {line}")

missing = [t for t in required_theorems if t not in found]
if missing:
    sys.exit(f"error: missing expected theorem axiom reports: {missing}")

print("")
print(f"PASS: {len(found)} theorems machine-checked by Lean 4 kernel with zero sorryAx and zero custom axioms:")
for thm in required_theorems:
    ax = ", ".join(found[thm]) if found[thm] else "none"
    print(f"  [OK] {thm}  (axioms: [{ax}])")
PY

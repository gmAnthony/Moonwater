/-
  Project Moonwater — Formal Specification Proofs: Frozen Decision-Tree Ensemble Inference
  Corresponds to:
    - `docs/decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md` (ADR-0039 §3.5)
    - `moonwater.tree-infer@0.1.0`
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove topological traversal termination and bounds safety,
  exact `<=` / `<` split boundary and `default_left` missing-value routing,
  decision-path determinism and unreferenced-feature invariance across whole
  ensembles, and abstention monotonicity across all five configured safety gates
  (`minObservedFeatures`, `minObservedFraction`, `maxMissingSplitsFraction`,
  `minTopProbability`, `minTopMargin`). They do not by themselves verify Rust
  `.safetensors` parsing, IEEE-754 floating-point transcendental links, or
  clinical validity.
-/

namespace Moonwater.TreeInference

/-! ### Flat Structure-of-Arrays Tree Representation & Topological Well-Formedness -/

/-- Explicit split comparison operator (ADR-0039 §3.3 & §4 #2):
    - `le`: `x ≤ threshold` (`scikit-learn` / `LightGBM` convention)
    - `lt`: `x < threshold` (`XGBoost` convention) -/
inductive SplitOp where
  | le
  | lt
deriving DecidableEq, Repr

/-- Evaluates an axis-aligned split predicate on an observed scalar feature `x`. -/
def evalSplitOp : SplitOp → Int → Int → Bool
  | .le, x, thresh => decide (x ≤ thresh)
  | .lt, x, thresh => decide (x < thresh)

/-- Exact boundary semantics at `x = threshold` (ADR-0039 §3.3 & §4 #2):
    `le` routes left (`true`), whereas `lt` routes right (`false`). -/
theorem splitOp_boundary_eq (thresh : Int) :
    evalSplitOp .le thresh thresh = true ∧ evalSplitOp .lt thresh thresh = false := by
  simp [evalSplitOp]

/-- Compact flat-array tree node corresponding to the SoA tensors in ADR-0039 §3.2:
    `leaf` (`feature_indices[u] == -1`) or internal `split` node. -/
inductive TreeNode where
  | leaf (value : Int)
  | split (featureIdx : Nat) (threshold : Int) (op : SplitOp)
      (defaultLeft : Bool) (left : Nat) (right : Nat)
deriving DecidableEq, Repr

/-- Feature map with explicit missingness mask: `some x` denotes an observed
    feature value, `none` denotes an unobserved / `NA` feature. -/
abbrev FeatureMap := Nat → Option Int

/-- Load-time strict topological acyclicity and bounds invariant (ADR-0039 §3.2):
    for every internal node `u < nodes.size`, both children strictly exceed `u`
    and lie strictly within `nodes.size`. -/
def TopoWellFormed (nodes : Array TreeNode) : Prop :=
  ∀ (u : Nat) (hu : u < nodes.size),
    match nodes[u] with
    | .leaf _ => True
    | .split _ _ _ _ l r => u < l ∧ l < nodes.size ∧ u < r ∧ r < nodes.size

/-- Result of traversing a single decision tree to a leaf. -/
structure TraverseResult where
  leafIndex : Nat
  leafValue : Int
  steps : Nat
  missingSplits : Nat
deriving DecidableEq, Repr

/-- Fuel-bounded iterative tree traversal matching `moonwater.tree-infer`'s
    non-recursive loop over flat node arrays. -/
def traverseFuel (nodes : Array TreeNode) (feats : FeatureMap) :
    Nat → Nat → Nat → Nat → Option TraverseResult
  | 0, _, _, _ => none
  | fuel + 1, u, steps, missing =>
    if hu : u < nodes.size then
      match nodes[u] with
      | .leaf v => some ⟨u, v, steps, missing⟩
      | .split f thresh op defLeft l r =>
        let (next, isMiss) :=
          match feats f with
          | some x => (if evalSplitOp op x thresh then l else r, false)
          | none => (if defLeft then l else r, true)
        traverseFuel nodes feats fuel next (steps + 1) (missing + if isMiss then 1 else 0)
    else
      none

/-- Canonical single-tree traversal from `root` bounded by `nodes.size` iterations. -/
def traverseTree (nodes : Array TreeNode) (feats : FeatureMap) (root : Nat) :
    Option TraverseResult :=
  traverseFuel nodes feats nodes.size root 0 0

/-! ### Topological Traversal Termination, Bounds Safety & Fuel Invariance -/

private theorem traverseFuel_terminates_aux (nodes : Array TreeNode) (feats : FeatureMap)
    (hTopo : TopoWellFormed nodes) :
    ∀ (fuel u steps missing : Nat),
      u < nodes.size →
      nodes.size - u ≤ fuel →
      ∃ res,
        traverseFuel nodes feats fuel u steps missing = some res ∧
        ∃ hLeaf : res.leafIndex < nodes.size,
          nodes[res.leafIndex] = TreeNode.leaf res.leafValue ∧
          steps ≤ res.steps ∧
          missing ≤ res.missingSplits ∧
          res.steps - steps < nodes.size - u ∧
          res.missingSplits - missing ≤ res.steps - steps
  | 0, u, _, _, hu, hFuel => by omega
  | fuel + 1, u, steps, missing, hu, hFuel => by
    unfold traverseFuel
    simp only [hu, dite_true]
    have hNode := hTopo u hu
    cases hEq : nodes[u] with
    | leaf v =>
      refine ⟨⟨u, v, steps, missing⟩, rfl, hu, hEq, Nat.le_refl _, Nat.le_refl _, ?_, ?_⟩
      · dsimp only; omega
      · dsimp only; omega
    | split f thresh op defLeft l r =>
      rw [hEq] at hNode
      rcases hNode with ⟨hul, hl, hur, hr⟩
      dsimp only
      have hSub : ∀ (next : Nat) (d : Nat),
          u < next → next < nodes.size → d ≤ 1 →
          ∃ res,
            traverseFuel nodes feats fuel next (steps + 1) (missing + d) = some res ∧
            ∃ hLeaf : res.leafIndex < nodes.size,
              nodes[res.leafIndex] = TreeNode.leaf res.leafValue ∧
              steps ≤ res.steps ∧
              missing ≤ res.missingSplits ∧
              res.steps - steps < nodes.size - u ∧
              res.missingSplits - missing ≤ res.steps - steps := by
        intro next d hun hn hd
        have ih := traverseFuel_terminates_aux nodes feats hTopo fuel next
          (steps + 1) (missing + d) hn (by omega)
        rcases ih with ⟨res, hTrav, hLeaf, hLeafEq, hStepsGe, hMissGe, hStepsLt, hMissLe⟩
        exact ⟨res, hTrav, hLeaf, hLeafEq, by omega, by omega, by omega, by omega⟩
      cases hFeat : feats f with
      | some x =>
        dsimp only
        cases hCmp : evalSplitOp op x thresh with
        | true =>
          simp only [ite_true, Bool.false_eq_true, ite_false]
          exact hSub l 0 hul hl (by omega)
        | false =>
          simp only [Bool.false_eq_true, ite_false]
          exact hSub r 0 hur hr (by omega)
      | none =>
        dsimp only
        cases defLeft with
        | true =>
          simp only [ite_true]
          exact hSub l 1 hul hl (by omega)
        | false =>
          simp only [Bool.false_eq_true, ite_false, ite_true]
          exact hSub r 1 hur hr (by omega)

/-- Topological traversal termination & bounds safety (ADR-0039 §3.5):
    every topologically well-formed node array starting from any valid root
    `root < nodes.size` reaches an in-bounds leaf in strictly fewer than
    `nodes.size` split steps, with `missingSplits ≤ steps`. -/
theorem topo_traverse_reaches_leaf (nodes : Array TreeNode) (feats : FeatureMap)
    (hTopo : TopoWellFormed nodes) (root : Nat) (hRoot : root < nodes.size) :
    ∃ res,
      traverseTree nodes feats root = some res ∧
      ∃ hLeaf : res.leafIndex < nodes.size,
        nodes[res.leafIndex] = TreeNode.leaf res.leafValue ∧
        res.steps < nodes.size ∧
        res.missingSplits ≤ res.steps := by
  have h := traverseFuel_terminates_aux nodes feats hTopo nodes.size root 0 0 hRoot (by omega)
  rcases h with ⟨res, hTrav, hLeaf, hLeafEq, _, _, hStepsLt, hMissLe⟩
  refine ⟨res, hTrav, hLeaf, hLeafEq, ?_, ?_⟩
  · omega
  · omega

/-- Fuel / `maxTreeDepth` cap invariance: once `fuel ≥ nodes.size - u`, increasing
    the iteration budget never changes the traversal outcome. -/
theorem traverseFuel_sufficient_eq (nodes : Array TreeNode) (feats : FeatureMap)
    (hTopo : TopoWellFormed nodes) :
    ∀ (fuel₁ fuel₂ u steps missing : Nat),
      u < nodes.size →
      nodes.size - u ≤ fuel₁ →
      nodes.size - u ≤ fuel₂ →
      traverseFuel nodes feats fuel₁ u steps missing =
        traverseFuel nodes feats fuel₂ u steps missing
  | 0, _, u, _, _, hu, h1, _ => by omega
  | _, 0, u, _, _, hu, _, h2 => by omega
  | fuel₁ + 1, fuel₂ + 1, u, steps, missing, hu, h1, h2 => by
    unfold traverseFuel
    simp only [hu, dite_true]
    have hNode := hTopo u hu
    cases hEq : nodes[u] with
    | leaf v => rfl
    | split f thresh op defLeft l r =>
      rw [hEq] at hNode
      rcases hNode with ⟨hul, hl, hur, hr⟩
      dsimp only
      cases hFeat : feats f with
      | some x =>
        dsimp only
        cases hCmp : evalSplitOp op x thresh with
        | true =>
          simp only [ite_true, Bool.false_eq_true, ite_false, Nat.add_zero]
          exact traverseFuel_sufficient_eq nodes feats hTopo fuel₁ fuel₂ l
            (steps + 1) missing hl (by omega) (by omega)
        | false =>
          simp only [Bool.false_eq_true, ite_false, Nat.add_zero]
          exact traverseFuel_sufficient_eq nodes feats hTopo fuel₁ fuel₂ r
            (steps + 1) missing hr (by omega) (by omega)
      | none =>
        dsimp only
        cases defLeft with
        | true =>
          simp only [ite_true]
          exact traverseFuel_sufficient_eq nodes feats hTopo fuel₁ fuel₂ l
            (steps + 1) (missing + 1) hl (by omega) (by omega)
        | false =>
          simp only [Bool.false_eq_true, ite_false, ite_true]
          exact traverseFuel_sufficient_eq nodes feats hTopo fuel₁ fuel₂ r
            (steps + 1) (missing + 1) hr (by omega) (by omega)

/-- Missing-value (`NA`) default routing semantics (ADR-0039 §3.3): when an
    internal split node's feature is unobserved (`none`), traversal routes
    deterministically to `left` if `defaultLeft = true` else `right` and
    increments both `steps` and `missingSplits` by 1. -/
theorem missing_feature_routes_default (nodes : Array TreeNode) (feats : FeatureMap)
    (fuel u steps missing f : Nat) (thresh : Int) (op : SplitOp)
    (defLeft : Bool) (l r : Nat) (hu : u < nodes.size)
    (hNode : nodes[u] = TreeNode.split f thresh op defLeft l r)
    (hMiss : feats f = none) :
    traverseFuel nodes feats (fuel + 1) u steps missing =
      traverseFuel nodes feats fuel (if defLeft then l else r) (steps + 1) (missing + 1) := by
  rw [traverseFuel]
  simp only [hu, dite_true, hNode, hMiss, ite_true]

/-! ### Decision-Path Determinism & Unreferenced-Feature Invariance -/

/-- Predicate holding iff feature index `f` is queried by at least one internal
    split node in `nodes`. -/
def ReferencesFeature (nodes : Array TreeNode) (f : Nat) : Prop :=
  ∃ (u : Nat) (hu : u < nodes.size) (thresh : Int) (op : SplitOp)
    (defLeft : Bool) (l r : Nat),
    nodes[u] = TreeNode.split f thresh op defLeft l r

private theorem traverseFuel_unreferenced_invariant (nodes : Array TreeNode)
    (feats₁ feats₂ : FeatureMap)
    (hAgree : ∀ f, ReferencesFeature nodes f → feats₁ f = feats₂ f) :
    ∀ (fuel u steps missing : Nat),
      traverseFuel nodes feats₁ fuel u steps missing =
        traverseFuel nodes feats₂ fuel u steps missing
  | 0, _, _, _ => rfl
  | fuel + 1, u, steps, missing => by
    unfold traverseFuel
    split
    · rename_i hu
      cases hEq : nodes[u] with
      | leaf v => rfl
      | split f thresh op defLeft l r =>
        dsimp only
        have hRef : ReferencesFeature nodes f := ⟨u, hu, thresh, op, defLeft, l, r, hEq⟩
        have hFeatEq : feats₁ f = feats₂ f := hAgree f hRef
        rw [hFeatEq]
        exact traverseFuel_unreferenced_invariant nodes feats₁ feats₂ hAgree fuel _ _ _
    · rfl

/-- Single-tree unreferenced-feature invariance (ADR-0039 §3.5): modifying any
    feature not referenced by any split node in `nodes` leaves the leaf index,
    leaf value, split count, and missing-split count identically unchanged. -/
theorem traverseTree_unreferenced_feature_invariant (nodes : Array TreeNode)
    (feats₁ feats₂ : FeatureMap) (root : Nat)
    (hAgree : ∀ f, ReferencesFeature nodes f → feats₁ f = feats₂ f) :
    traverseTree nodes feats₁ root = traverseTree nodes feats₂ root :=
  traverseFuel_unreferenced_invariant nodes feats₁ feats₂ hAgree nodes.size root 0 0

/-- Single tree metadata inside an ensemble (ADR-0039 §3.2). -/
structure TreeSpec where
  root : Nat
  classIdx : Nat
  weight : Int
deriving DecidableEq, Repr

/-- Flat decision-tree ensemble (ADR-0039 §3.2). -/
structure TreeEnsemble where
  nodes : Array TreeNode
  trees : List TreeSpec
  baseScores : Nat → Int

/-- Deterministic output of evaluating a `TreeEnsemble` in ascending tree order. -/
structure EnsembleOutput where
  scores : Nat → Int
  leafIndices : List Nat
  totalSplits : Nat
  missingSplits : Nat

/-- Evaluates a list of trees in fixed ascending order starting from accumulator
    state `(scores, leafRev, totalSplits, missingSplits)`. -/
def evalTreesLoop (nodes : Array TreeNode) (feats : FeatureMap) :
    List TreeSpec → (Nat → Int) → List Nat → Nat → Nat → Option EnsembleOutput
  | [], scores, leavesRev, totSplits, missSplits =>
    some ⟨scores, leavesRev.reverse, totSplits, missSplits⟩
  | t :: rest, scores, leavesRev, totSplits, missSplits =>
    match traverseTree nodes feats t.root with
    | none => none
    | some res =>
      let scores' : Nat → Int := fun c =>
        if c = t.classIdx then scores c + t.weight * res.leafValue else scores c
      evalTreesLoop nodes feats rest scores'
        (res.leafIndex :: leavesRev)
        (totSplits + res.steps)
        (missSplits + res.missingSplits)

/-- Pure deterministic ensemble evaluation (`moonwater.tree-infer`, ADR-0039 §3.3). -/
def evalEnsemble (ens : TreeEnsemble) (feats : FeatureMap) : Option EnsembleOutput :=
  evalTreesLoop ens.nodes feats ens.trees ens.baseScores [] 0 0

private theorem evalTreesLoop_terminates (nodes : Array TreeNode) (feats : FeatureMap)
    (hTopo : TopoWellFormed nodes) :
    ∀ (trees : List TreeSpec) (scores : Nat → Int) (leavesRev : List Nat)
      (totSplits missSplits : Nat),
      (∀ t ∈ trees, t.root < nodes.size) →
      (∀ idx ∈ leavesRev, ∃ hIdx : idx < nodes.size, ∃ v, nodes[idx] = TreeNode.leaf v) →
      missSplits ≤ totSplits →
      ∃ out,
        evalTreesLoop nodes feats trees scores leavesRev totSplits missSplits = some out ∧
        out.leafIndices.length = leavesRev.length + trees.length ∧
        (∀ idx ∈ out.leafIndices, ∃ hIdx : idx < nodes.size, ∃ v, nodes[idx] = TreeNode.leaf v) ∧
        out.totalSplits ≤ totSplits + trees.length * nodes.size ∧
        out.missingSplits ≤ out.totalSplits
  | [], scores, leavesRev, totSplits, missSplits, _, hLeaves, hMissLe => by
    refine ⟨⟨scores, leavesRev.reverse, totSplits, missSplits⟩, rfl, ?_, ?_, ?_, hMissLe⟩
    · simp
    · intro idx hIdx
      exact hLeaves idx (List.mem_reverse.mp hIdx)
    · simp
  | t :: rest, scores, leavesRev, totSplits, missSplits, hRoots, hLeaves, hMissLe => by
    have hRoot : t.root < nodes.size := hRoots t (List.Mem.head rest)
    have hTrav := topo_traverse_reaches_leaf nodes feats hTopo t.root hRoot
    rcases hTrav with ⟨res, hResEq, hLeafBound, hLeafNode, hStepsLt, hResMissLe⟩
    unfold evalTreesLoop
    rw [hResEq]
    have hRestRoots : ∀ t' ∈ rest, t'.root < nodes.size :=
      fun t' ht' => hRoots t' (List.Mem.tail t ht')
    have hLeaves' :
        ∀ idx ∈ res.leafIndex :: leavesRev,
          ∃ hIdx : idx < nodes.size, ∃ v, nodes[idx] = TreeNode.leaf v := by
      intro idx hIdx
      rcases List.mem_cons.mp hIdx with rfl | hMem
      · exact ⟨hLeafBound, res.leafValue, hLeafNode⟩
      · exact hLeaves idx hMem
    have hMissLe' : missSplits + res.missingSplits ≤ totSplits + res.steps := by omega
    have ih := evalTreesLoop_terminates nodes feats hTopo rest
      (fun c => if c = t.classIdx then scores c + t.weight * res.leafValue else scores c)
      (res.leafIndex :: leavesRev)
      (totSplits + res.steps)
      (missSplits + res.missingSplits)
      hRestRoots hLeaves' hMissLe'
    rcases ih with ⟨out, hOutEq, hLen, hOutLeaves, hOutSplits, hOutMiss⟩
    refine ⟨out, hOutEq, ?_, hOutLeaves, ?_, hOutMiss⟩
    · simp only [List.length_cons] at hLen ⊢; omega
    · simp only [List.length_cons, Nat.add_mul, Nat.one_mul] at hOutSplits ⊢; omega

/-- Whole-ensemble termination & bounds safety (ADR-0039 §3.5): every valid
    topologically ordered ensemble terminates with in-bounds leaf indices for
    every tree, `totalSplits ≤ n_trees * n_nodes`, and `missingSplits ≤ totalSplits`. -/
theorem ensemble_eval_terminates_in_bounds (ens : TreeEnsemble) (feats : FeatureMap)
    (hTopo : TopoWellFormed ens.nodes)
    (hRoots : ∀ t ∈ ens.trees, t.root < ens.nodes.size) :
    ∃ out,
      evalEnsemble ens feats = some out ∧
      out.leafIndices.length = ens.trees.length ∧
      (∀ idx ∈ out.leafIndices,
        ∃ hIdx : idx < ens.nodes.size, ∃ v, ens.nodes[idx] = TreeNode.leaf v) ∧
      out.totalSplits ≤ ens.trees.length * ens.nodes.size ∧
      out.missingSplits ≤ out.totalSplits := by
  have h := evalTreesLoop_terminates ens.nodes feats hTopo ens.trees ens.baseScores [] 0 0
    hRoots (by intro idx h; cases h) (Nat.le_refl 0)
  rcases h with ⟨out, hOutEq, hLen, hLeaves, hSplits, hMiss⟩
  refine ⟨out, hOutEq, ?_, hLeaves, ?_, hMiss⟩
  · simpa using hLen
  · simpa using hSplits

private theorem evalTreesLoop_unreferenced_invariant (nodes : Array TreeNode)
    (feats₁ feats₂ : FeatureMap)
    (hAgree : ∀ f, ReferencesFeature nodes f → feats₁ f = feats₂ f) :
    ∀ (trees : List TreeSpec) (scores : Nat → Int) (leavesRev : List Nat)
      (totSplits missSplits : Nat),
      evalTreesLoop nodes feats₁ trees scores leavesRev totSplits missSplits =
        evalTreesLoop nodes feats₂ trees scores leavesRev totSplits missSplits
  | [], _, _, _, _ => rfl
  | t :: rest, scores, leavesRev, totSplits, missSplits => by
    unfold evalTreesLoop
    rw [traverseTree_unreferenced_feature_invariant nodes feats₁ feats₂ t.root hAgree]
    cases traverseTree nodes feats₂ t.root with
    | none => rfl
    | some res =>
      exact evalTreesLoop_unreferenced_invariant nodes feats₁ feats₂ hAgree rest _ _ _ _

/-- Whole-ensemble unreferenced-feature invariance & decision-path determinism
    (ADR-0039 §3.5): modifying any feature outside the set of referenced split
    features produces the exact same leaf indices, per-class scores, total
    splits, and missing splits. -/
theorem ensemble_unreferenced_feature_invariant (ens : TreeEnsemble)
    (feats₁ feats₂ : FeatureMap)
    (hAgree : ∀ f, ReferencesFeature ens.nodes f → feats₁ f = feats₂ f) :
    evalEnsemble ens feats₁ = evalEnsemble ens feats₂ :=
  evalTreesLoop_unreferenced_invariant ens.nodes feats₁ feats₂ hAgree
    ens.trees ens.baseScores [] 0 0

/-! ### Abstention Monotonicity Across All Five Gates (ADR-0039 §3.4 & §3.5) -/

/-- Exact non-negative rational `num / den` (`den > 0`), modeling fractional
    abstention thresholds and probabilities without floating-point rounding drift. -/
structure NonnegRat where
  num : Nat
  den : Nat
  den_pos : 0 < den
deriving DecidableEq, Repr

/-- Exact order `a ≤ b` on `NonnegRat`: `a.num * b.den ≤ b.num * a.den`. -/
def NonnegRat.le (a b : NonnegRat) : Prop :=
  a.num * b.den ≤ b.num * a.den

/-- Exact strict comparison `a < b` on `NonnegRat`. -/
def NonnegRat.ltBool (a b : NonnegRat) : Bool :=
  decide (a.num * b.den < b.num * a.den)

private theorem frac_lt_mono (a b : Nat) (t₁ t₂ : NonnegRat)
    (hTight : NonnegRat.le t₁ t₂)
    (hLt : a * t₁.den < t₁.num * b) :
    a * t₂.den < t₂.num * b := by
  have h1 : a * t₁.den * t₂.den < t₁.num * b * t₂.den :=
    Nat.mul_lt_mul_of_pos_right hLt t₂.den_pos
  have h2 : t₁.num * t₂.den * b ≤ t₂.num * t₁.den * b :=
    Nat.mul_le_mul_right b hTight
  have hL : a * t₁.den * t₂.den = (a * t₂.den) * t₁.den := by
    rw [Nat.mul_assoc, Nat.mul_comm t₁.den t₂.den, ← Nat.mul_assoc]
  have hM : t₁.num * b * t₂.den = t₁.num * t₂.den * b := by
    rw [Nat.mul_assoc, Nat.mul_comm b t₂.den, ← Nat.mul_assoc]
  have hR : t₂.num * t₁.den * b = (t₂.num * b) * t₁.den := by
    rw [Nat.mul_assoc, Nat.mul_comm t₁.den b, ← Nat.mul_assoc]
  rw [hL, hM] at h1
  rw [hR] at h2
  exact Nat.lt_of_mul_lt_mul_right (Nat.lt_of_lt_of_le h1 h2)

private theorem frac_gt_mono (a b : Nat) (t₁ t₂ : NonnegRat)
    (hTight : NonnegRat.le t₂ t₁)
    (hGt : t₁.num * b < a * t₁.den) :
    t₂.num * b < a * t₂.den := by
  have h1 : t₁.num * b * t₂.den < a * t₁.den * t₂.den :=
    Nat.mul_lt_mul_of_pos_right hGt t₂.den_pos
  have h2 : t₂.num * t₁.den * b ≤ t₁.num * t₂.den * b :=
    Nat.mul_le_mul_right b hTight
  have hL : t₂.num * t₁.den * b = (t₂.num * b) * t₁.den := by
    rw [Nat.mul_assoc, Nat.mul_comm t₁.den b, ← Nat.mul_assoc]
  have hM : t₁.num * b * t₂.den = t₁.num * t₂.den * b := by
    rw [Nat.mul_assoc, Nat.mul_comm b t₂.den, ← Nat.mul_assoc]
  have hR : a * t₁.den * t₂.den = (a * t₂.den) * t₁.den := by
    rw [Nat.mul_assoc, Nat.mul_comm t₁.den t₂.den, ← Nat.mul_assoc]
  rw [hL] at h2
  rw [hM, hR] at h1
  exact Nat.lt_of_mul_lt_mul_right (Nat.lt_of_le_of_lt h2 h1)

private theorem rat_lt_mono (x t₁ t₂ : NonnegRat) (hTight : NonnegRat.le t₁ t₂)
    (hLt : x.ltBool t₁ = true) : x.ltBool t₂ = true := by
  simp only [NonnegRat.ltBool, decide_eq_true_eq] at hLt ⊢
  exact frac_lt_mono x.num x.den t₁ t₂ hTight hLt

/-- All five optional abstention thresholds in `moonwater.tree-infer` (ADR-0039 §3.4). -/
structure AbstentionConfig where
  minObservedFeatures : Option Nat
  minObservedFraction : Option NonnegRat
  maxMissingSplitsFraction : Option NonnegRat
  minTopProbability : Option NonnegRat
  minTopMargin : Option NonnegRat
deriving DecidableEq, Repr

/-- Per-sample summary metrics evaluated against the five abstention gates. -/
structure InferenceMetrics where
  observedFeatures : Nat
  totalModelFeatures : Nat
  missingSplitsTraversed : Nat
  totalSplitsTraversed : Nat
  topProbability : Option NonnegRat
  topMargin : Option NonnegRat
deriving DecidableEq, Repr

/-- Gate 1: `"insufficient_observed_features"` (`observedFeatures < minObservedFeatures`). -/
def gateMinObservedFeatures (cfg : Option Nat) (m : InferenceMetrics) : Bool :=
  match cfg with
  | none => false
  | some minObs => decide (m.observedFeatures < minObs)

/-- Gate 2: `"low_observed_fraction"` (`observedFeatures / totalModelFeatures < minObservedFraction`). -/
def gateMinObservedFraction (cfg : Option NonnegRat) (m : InferenceMetrics) : Bool :=
  match cfg with
  | none => false
  | some minFrac =>
    decide (0 < m.totalModelFeatures) &&
      decide (m.observedFeatures * minFrac.den < minFrac.num * m.totalModelFeatures)

/-- Gate 3: `"excessive_missing_splits"` (`totalSplits > 0 ∧ missingSplits / totalSplits > maxMissingSplitsFraction`). -/
def gateMaxMissingSplitsFraction (cfg : Option NonnegRat) (m : InferenceMetrics) : Bool :=
  match cfg with
  | none => false
  | some maxFrac =>
    decide (0 < m.totalSplitsTraversed) &&
      decide (maxFrac.num * m.totalSplitsTraversed < m.missingSplitsTraversed * maxFrac.den)

/-- Gate 4: `"low_top_probability"` (`topProbability < minTopProbability` in classification mode). -/
def gateMinTopProbability (cfg : Option NonnegRat) (m : InferenceMetrics) : Bool :=
  match cfg, m.topProbability with
  | some minProb, some topP => topP.ltBool minProb
  | _, _ => false

/-- Gate 5: `"low_top_margin"` (`topMargin < minTopMargin` in classification mode). -/
def gateMinTopMargin (cfg : Option NonnegRat) (m : InferenceMetrics) : Bool :=
  match cfg, m.topMargin with
  | some minMarg, some topM => topM.ltBool minMarg
  | _, _ => false

/-- Combined non-error abstention predicate (`abstain = true` iff any configured gate triggers). -/
def shouldAbstain (cfg : AbstentionConfig) (m : InferenceMetrics) : Bool :=
  gateMinObservedFeatures cfg.minObservedFeatures m ||
  gateMinObservedFraction cfg.minObservedFraction m ||
  gateMaxMissingSplitsFraction cfg.maxMissingSplitsFraction m ||
  gateMinTopProbability cfg.minTopProbability m ||
  gateMinTopMargin cfg.minTopMargin m

/-- Tightening relation for an optional lower-bound `Nat` gate (`none` is loosest,
    larger minimum is tighter). -/
def OptNatLowerTighter : Option Nat → Option Nat → Prop
  | none, _ => True
  | some _, none => False
  | some a, some b => a ≤ b

/-- Tightening relation for an optional lower-bound `NonnegRat` gate (`none` is
    loosest, larger minimum is tighter). -/
def OptRatLowerTighter : Option NonnegRat → Option NonnegRat → Prop
  | none, _ => True
  | some _, none => False
  | some a, some b => NonnegRat.le a b

/-- Tightening relation for an optional upper-bound `NonnegRat` gate (`none` is
    loosest, smaller maximum is tighter). -/
def OptRatUpperTighter : Option NonnegRat → Option NonnegRat → Prop
  | none, _ => True
  | some _, none => False
  | some a, some b => NonnegRat.le b a

/-- `strict` is at least as strict as `loose` across all five abstention thresholds. -/
structure ConfigTighter (loose strict : AbstentionConfig) : Prop where
  minObservedFeatures_tighter :
    OptNatLowerTighter loose.minObservedFeatures strict.minObservedFeatures
  minObservedFraction_tighter :
    OptRatLowerTighter loose.minObservedFraction strict.minObservedFraction
  maxMissingSplitsFraction_tighter :
    OptRatUpperTighter loose.maxMissingSplitsFraction strict.maxMissingSplitsFraction
  minTopProbability_tighter :
    OptRatLowerTighter loose.minTopProbability strict.minTopProbability
  minTopMargin_tighter :
    OptRatLowerTighter loose.minTopMargin strict.minTopMargin

private theorem gate1_mono (a b : Option Nat) (m : InferenceMetrics)
    (hTight : OptNatLowerTighter a b) (hTrig : gateMinObservedFeatures a m = true) :
    gateMinObservedFeatures b m = true := by
  cases a with
  | none => simp [gateMinObservedFeatures] at hTrig
  | some x =>
    cases b with
    | none => exact False.elim hTight
    | some y =>
      simp only [gateMinObservedFeatures, decide_eq_true_eq] at hTrig ⊢
      exact Nat.lt_of_lt_of_le hTrig hTight

private theorem gate2_mono (a b : Option NonnegRat) (m : InferenceMetrics)
    (hTight : OptRatLowerTighter a b) (hTrig : gateMinObservedFraction a m = true) :
    gateMinObservedFraction b m = true := by
  cases a with
  | none => simp [gateMinObservedFraction] at hTrig
  | some x =>
    cases b with
    | none => exact False.elim hTight
    | some y =>
      simp only [gateMinObservedFraction, Bool.and_eq_true, decide_eq_true_eq] at hTrig ⊢
      exact ⟨hTrig.1, frac_lt_mono m.observedFeatures m.totalModelFeatures x y hTight hTrig.2⟩

private theorem gate3_mono (a b : Option NonnegRat) (m : InferenceMetrics)
    (hTight : OptRatUpperTighter a b) (hTrig : gateMaxMissingSplitsFraction a m = true) :
    gateMaxMissingSplitsFraction b m = true := by
  cases a with
  | none => simp [gateMaxMissingSplitsFraction] at hTrig
  | some x =>
    cases b with
    | none => exact False.elim hTight
    | some y =>
      simp only [gateMaxMissingSplitsFraction, Bool.and_eq_true, decide_eq_true_eq] at hTrig ⊢
      exact ⟨hTrig.1, frac_gt_mono m.missingSplitsTraversed m.totalSplitsTraversed x y hTight hTrig.2⟩

private theorem gate4_mono (a b : Option NonnegRat) (m : InferenceMetrics)
    (hTight : OptRatLowerTighter a b) (hTrig : gateMinTopProbability a m = true) :
    gateMinTopProbability b m = true := by
  cases a with
  | none => simp [gateMinTopProbability] at hTrig
  | some x =>
    cases b with
    | none => exact False.elim hTight
    | some y =>
      cases hP : m.topProbability with
      | none => simp [gateMinTopProbability, hP] at hTrig
      | some p =>
        simp only [gateMinTopProbability, hP] at hTrig ⊢
        exact rat_lt_mono p x y hTight hTrig

private theorem gate5_mono (a b : Option NonnegRat) (m : InferenceMetrics)
    (hTight : OptRatLowerTighter a b) (hTrig : gateMinTopMargin a m = true) :
    gateMinTopMargin b m = true := by
  cases a with
  | none => simp [gateMinTopMargin] at hTrig
  | some x =>
    cases b with
    | none => exact False.elim hTight
    | some y =>
      cases hM : m.topMargin with
      | none => simp [gateMinTopMargin, hM] at hTrig
      | some mg =>
        simp only [gateMinTopMargin, hM] at hTrig ⊢
        exact rat_lt_mono mg x y hTight hTrig

/-- Abstention monotonicity across all five configured thresholds (ADR-0039 §3.5):
    tightening any combination of `minObservedFeatures`, `minObservedFraction`,
    `maxMissingSplitsFraction`, `minTopProbability`, and `minTopMargin` preserves
    `shouldAbstain = true`. A stricter safety gate can never silently convert an
    abstention into a class call. -/
theorem abstention_monotone (loose strict : AbstentionConfig) (m : InferenceMetrics)
    (hTight : ConfigTighter loose strict)
    (hAbstain : shouldAbstain loose m = true) :
    shouldAbstain strict m = true := by
  simp only [shouldAbstain, Bool.or_eq_true] at hAbstain ⊢
  rcases hAbstain with (((h1 | h2) | h3) | h4) | h5
  · exact Or.inl (Or.inl (Or.inl (Or.inl (gate1_mono _ _ m hTight.minObservedFeatures_tighter h1))))
  · exact Or.inl (Or.inl (Or.inl (Or.inr (gate2_mono _ _ m hTight.minObservedFraction_tighter h2))))
  · exact Or.inl (Or.inl (Or.inr (gate3_mono _ _ m hTight.maxMissingSplitsFraction_tighter h3)))
  · exact Or.inl (Or.inr (gate4_mono _ _ m hTight.minTopProbability_tighter h4))
  · exact Or.inr (gate5_mono _ _ m hTight.minTopMargin_tighter h5)

/-- All-missing / zero-coverage null-control guarantee (ADR-0039 §3.5):
    when zero features are observed (`observedFeatures = 0`) on a non-empty model
    (`0 < totalModelFeatures`) with any positive `minObservedFraction` (`0 < t.num`),
    `shouldAbstain` is guaranteed `true`. -/
theorem abstention_all_missing_triggers (cfg : AbstentionConfig) (m : InferenceMetrics)
    (t : NonnegRat)
    (hCfg : cfg.minObservedFraction = some t)
    (hPosT : 0 < t.num)
    (hZeroObs : m.observedFeatures = 0)
    (hPosFeat : 0 < m.totalModelFeatures) :
    shouldAbstain cfg m = true := by
  simp only [shouldAbstain, Bool.or_eq_true]
  refine Or.inl (Or.inl (Or.inl (Or.inr ?_)))
  simp only [gateMinObservedFraction, hCfg, hZeroObs, Nat.zero_mul,
    Bool.and_eq_true, decide_eq_true_eq]
  exact ⟨hPosFeat, Nat.mul_pos hPosT hPosFeat⟩

end Moonwater.TreeInference

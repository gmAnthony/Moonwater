/-
  Project Moonwater — Formal Specification Proofs: Multi-Port Recipe DAG Execution
  Corresponds to:
    - `docs/decisions/0011-multi-port-recipes-and-dag-execution.md` (ADR-0011)
    - `docs/decisions/0009-single-pass-fanout-recipes.md` (ADR-0009)
    - `crates/cli/src/registry.rs` (`check_recipe`, staged topological DAG evaluator)
    - `web/src/workbench/recipeRunner.ts` (`resolveRecipePipeline`, `runRecipePipeline`)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove that for ANY finite acyclic recipe DAG (including
  reconverging diamonds and multi-root fan-in joins) ordered topologically,
  staged topological execution has every upstream input ready prior to step
  dispatch (zero wait-cycles -> deadlock freedom) and completes every step in
  exact step count `order.length` (total termination). They also formalize the
  `in-degree <= 1` tree precondition distinguishing ADR-0009 streaming trees
  from ADR-0011 staged DAGs.
-/

namespace Moonwater.RecipeDag

/-- Step identifier in a recipe graph. -/
abbrev StepId := Nat

/-- Named input port identifier on a step. -/
abbrev PortId := Nat

/-- Directed dataflow edge from step `src` into port `dstPort` of step `dst`. -/
structure Edge where
  src : StepId
  dst : StepId
  dstPort : PortId
deriving DecidableEq, Repr

/-- External recipe-level input binding supplying port `dstPort` of step `dst`. -/
structure ExternalInput where
  inputId : Nat
  dst : StepId
  dstPort : PortId
deriving DecidableEq, Repr

/-- 0-based index of the first occurrence of `x` in `xs`, if present. -/
def indexOf (x : StepId) : List StepId → Option Nat
  | [] => none
  | y :: ys =>
    if y == x then
      some 0
    else
      match indexOf x ys with
      | none => none
      | some idx => some (idx + 1)

/-- Inductively defined duplicate-free step list. -/
inductive NoDup : List StepId → Prop where
  | nil : NoDup []
  | cons {x : StepId} {xs : List StepId} : x ∉ xs → NoDup xs → NoDup (x :: xs)

/-- A step list `order` is a valid topological ordering for `edges` if it has no
    duplicate steps and every prefix of `order` is closed under incoming edges:
    whenever `order = pref ++ s :: suff`, every edge targeting `s` originates in
    the already-preceding prefix `pref`. -/
structure IsTopologicalOrder (edges : List Edge) (order : List StepId) : Prop where
  nodup : NoDup order
  prefixClosed :
    ∀ (pref suff : List StepId) (s : StepId),
      order = pref ++ s :: suff →
      ∀ e ∈ edges, e.dst = s → e.src ∈ pref

/-- All upstream dependencies of step `s` are already in the `completed` set. -/
def AllUpstreamReady (edges : List Edge) (completed : List StepId) (s : StepId) : Prop :=
  ∀ e ∈ edges, e.dst = s → e.src ∈ completed

/-- State of staged topological DAG evaluation (ADR-0011). -/
structure EvalState where
  completed : List StepId
  stepsExecuted : Nat
deriving DecidableEq, Repr

/-- Execute remaining steps in topological order one by one, recording each
    completed step output buffer into `completed`. -/
def stagedEvalFrom (init : EvalState) : List StepId → EvalState
  | [] => init
  | s :: rest =>
    stagedEvalFrom
      { completed := init.completed ++ [s], stepsExecuted := init.stepsExecuted + 1 }
      rest

/-- Run staged topological DAG evaluation from the empty completed set. -/
def stagedEval (order : List StepId) : EvalState :=
  stagedEvalFrom { completed := [], stepsExecuted := 0 } order

/-- Recursive invariant stating that every step dispatched during `stagedEvalFrom`
    finds all of its upstream edge sources already present in `completed`. -/
def AllStepsReadyDuring (edges : List Edge) (completed : List StepId) : List StepId → Prop
  | [] => True
  | s :: rest =>
    AllUpstreamReady edges completed s ∧
      AllStepsReadyDuring edges (completed ++ [s]) rest

/-- Number of incoming edges targeting step `v`. -/
def inDegree (edges : List Edge) (v : StepId) : Nat :=
  (edges.filter (fun e => e.dst == v)).length

/-! ### Helper Lemmas -/

private theorem indexOf_lt_length {x : StepId} {xs : List StepId} {i : Nat}
    (h : indexOf x xs = some i) : i < xs.length := by
  induction xs generalizing i with
  | nil => simp [indexOf] at h
  | cons y ys ih =>
    simp only [indexOf] at h
    by_cases hyx : y == x
    · simp only [hyx, ↓reduceIte, Option.some.injEq] at h
      subst h
      simp
    · simp only [hyx, Bool.false_eq_true, ↓reduceIte] at h
      cases hidx : indexOf x ys with
      | none => simp [hidx] at h
      | some k =>
        simp only [hidx, Option.some.injEq] at h
        subst h
        have hk := ih hidx
        simp only [List.length_cons]
        omega

private theorem mem_iff_exists_indexOf {x : StepId} {xs : List StepId} :
    x ∈ xs ↔ ∃ i, indexOf x xs = some i := by
  induction xs with
  | nil =>
    simp [indexOf]
  | cons y ys ih =>
    constructor
    · intro hmem
      by_cases hxy : y = x
      · subst hxy
        exact ⟨0, by simp [indexOf]⟩
      · have hyx_bool : (y == x) = false := beq_false_of_ne hxy
        have hmem_ys : x ∈ ys := by
          cases hmem with
          | head => exact absurd rfl hxy
          | tail _ ht => exact ht
        obtain ⟨k, hk⟩ := ih.mp hmem_ys
        exact ⟨k + 1, by simp [indexOf, hyx_bool, hk]⟩
    · rintro ⟨i, hi⟩
      simp only [indexOf] at hi
      by_cases hyx : y == x
      · have hyeq : y = x := eq_of_beq hyx
        subst hyeq
        exact List.Mem.head ys
      · simp only [hyx, Bool.false_eq_true, ↓reduceIte] at hi
        cases hidx : indexOf x ys with
        | none => simp [hidx] at hi
        | some k =>
          exact List.Mem.tail y (ih.mpr ⟨k, hidx⟩)

private theorem indexOf_append_left {x : StepId} {xs ys : List StepId} {i : Nat}
    (h : indexOf x xs = some i) : indexOf x (xs ++ ys) = some i := by
  induction xs generalizing i with
  | nil => simp [indexOf] at h
  | cons z zs ih =>
    simp only [List.cons_append, indexOf]
    simp only [indexOf] at h
    by_cases hzx : z == x
    · simp only [hzx, ↓reduceIte] at h ⊢
      exact h
    · simp only [hzx, Bool.false_eq_true, ↓reduceIte] at h ⊢
      cases hidx : indexOf x zs with
      | none => simp [hidx] at h
      | some k =>
        simp only [hidx, Option.some.injEq] at h
        rw [ih hidx]
        simp [h]

private theorem indexOf_append_right {x : StepId} {xs ys : List StepId}
    (hnot : x ∉ xs) :
    indexOf x (xs ++ ys) = (indexOf x ys).map (· + xs.length) := by
  induction xs with
  | nil =>
    simp
  | cons z zs ih =>
    have hzx : z ≠ x := fun heq => hnot (heq ▸ List.Mem.head zs)
    have hnot_zs : x ∉ zs := fun hmem => hnot (List.Mem.tail z hmem)
    have hzx_bool : (z == x) = false := beq_false_of_ne hzx
    simp only [List.cons_append, indexOf, hzx_bool, Bool.false_eq_true, ↓reduceIte, ih hnot_zs]
    cases indexOf x ys with
    | none => rfl
    | some k =>
      simp only [Option.map_some, List.length_cons, Option.some.injEq]
      omega

private theorem mem_split_unique {x : StepId} {xs : List StepId} (h : x ∈ xs) :
    ∃ pref suff, xs = pref ++ x :: suff := by
  induction xs with
  | nil => cases h
  | cons y ys ih =>
    cases h with
    | head => exact ⟨[], ys, rfl⟩
    | tail _ ht =>
      obtain ⟨pref, suff, hsplit⟩ := ih ht
      exact ⟨y :: pref, suff, by simp [hsplit]⟩

private theorem not_mem_prefix_of_nodup {x : StepId} {pref suff : List StepId}
    (hnodup : NoDup (pref ++ x :: suff)) : x ∉ pref := by
  induction pref with
  | nil => simp
  | cons y ys ih =>
    simp only [List.cons_append] at hnodup
    cases hnodup with
    | cons hnot hrest =>
      intro hmem
      cases hmem with
      | head =>
        exact hnot (List.mem_append_right ys (List.Mem.head suff))
      | tail _ ht =>
        exact ih hrest ht

private theorem stagedEvalFrom_spec (init : EvalState) (rest : List StepId) :
    stagedEvalFrom init rest =
      { completed := init.completed ++ rest,
        stepsExecuted := init.stepsExecuted + rest.length } := by
  induction rest generalizing init with
  | nil =>
    simp [stagedEvalFrom]
  | cons s tl ih =>
    simp only [stagedEvalFrom, List.length_cons]
    rw [ih]
    simp only [List.append_assoc, List.singleton_append, EvalState.mk.injEq, true_and]
    omega

private theorem allStepsReadyDuring_suffix (edges : List Edge) (order : List StepId)
    (htopo : IsTopologicalOrder edges order) :
    ∀ pref rest, order = pref ++ rest → AllStepsReadyDuring edges pref rest := by
  intro pref rest
  induction rest generalizing pref with
  | nil =>
    intro _
    trivial
  | cons s suff ih =>
    intro hsplit
    refine ⟨?_, ?_⟩
    · intro e he hdst
      exact htopo.prefixClosed pref suff s hsplit e he hdst
    · apply ih (pref ++ [s])
      simpa [List.append_assoc] using hsplit

private theorem eq_of_mem_length_le_one {α : Type} {xs : List α} {a b : α}
    (hlen : xs.length ≤ 1) (ha : a ∈ xs) (hb : b ∈ xs) : a = b := by
  cases xs with
  | nil => cases ha
  | cons x rest =>
    cases rest with
    | nil =>
      cases ha with
      | head =>
        cases hb with
        | head => rfl
        | tail _ hb' => cases hb'
      | tail _ ha' => cases ha'
    | cons y tl =>
      simp only [List.length_cons] at hlen
      omega

/-! ### Headline Theorems (Audited in `VerifyAxioms.lean`) -/

/-- Forward-edge theorem: in any valid topological ordering `order`, every edge
    `(src, dst)` whose target is in `order` satisfies `indexOf src < indexOf dst`. -/
theorem topoOrder_edges_forward {edges : List Edge} {order : List StepId}
    (htopo : IsTopologicalOrder edges order)
    {e : Edge} (he : e ∈ edges) (hdst : e.dst ∈ order) :
    ∃ i j, indexOf e.src order = some i ∧ indexOf e.dst order = some j ∧ i < j := by
  obtain ⟨pref, suff, hsplit⟩ := mem_split_unique hdst
  have hsrc_pref : e.src ∈ pref := htopo.prefixClosed pref suff e.dst hsplit e he rfl
  obtain ⟨i, hi⟩ := mem_iff_exists_indexOf.mp hsrc_pref
  have hi_lt : i < pref.length := indexOf_lt_length hi
  have hnodup_split : NoDup (pref ++ e.dst :: suff) := hsplit ▸ htopo.nodup
  have hdst_not_pref : e.dst ∉ pref := not_mem_prefix_of_nodup hnodup_split
  have hsrc_idx : indexOf e.src order = some i := by
    rw [hsplit]
    exact indexOf_append_left hi
  have hdst_idx : indexOf e.dst order = some pref.length := by
    rw [hsplit, indexOf_append_right hdst_not_pref]
    simp [indexOf]
  exact ⟨i, pref.length, hsrc_idx, hdst_idx, hi_lt⟩

/-- Deadlock-freedom theorem (ADR-0011): walking any topologically ordered DAG
    step-by-step via `stagedEval`, every step `s` finds all of its upstream edge
    sources already present in `completed` at the moment `s` is dispatched.
    Consequently, staged execution never blocks waiting on an unexecuted step
    (zero wait-cycles on all finite acyclic DAGs, including diamonds and fan-in joins). -/
theorem stagedEval_all_inputs_ready {edges : List Edge} {order : List StepId}
    (htopo : IsTopologicalOrder edges order) :
    AllStepsReadyDuring edges [] order :=
  allStepsReadyDuring_suffix edges order htopo [] order rfl

/-- Total-termination theorem (ADR-0011): staged topological evaluation completes
    every step in `order` in exactly `order.length` dispatch steps. -/
theorem stagedEval_completes_all (order : List StepId) :
    (stagedEval order).completed = order ∧
    (stagedEval order).stepsExecuted = order.length := by
  unfold stagedEval
  rw [stagedEvalFrom_spec]
  simp

/-- Tree precondition theorem (connecting ADR-0009 and ADR-0011): if a step `v`
    has `inDegree edges v <= 1`, then no two distinct edges in `edges` can target `v`.
    Thus ADR-0009's `in-degree <= 1` tree check strictly rules out multi-edge fan-in. -/
theorem tree_has_no_fanin {edges : List Edge} {v : StepId}
    (hdeg : inDegree edges v ≤ 1)
    {e₁ e₂ : Edge} (h₁ : e₁ ∈ edges) (h₂ : e₂ ∈ edges)
    (hd₁ : e₁.dst = v) (hd₂ : e₂.dst = v) :
    e₁ = e₂ := by
  have hmem₁ : e₁ ∈ edges.filter (fun e => e.dst == v) :=
    List.mem_filter.mpr ⟨h₁, beq_iff_eq.mpr hd₁⟩
  have hmem₂ : e₂ ∈ edges.filter (fun e => e.dst == v) :=
    List.mem_filter.mpr ⟨h₂, beq_iff_eq.mpr hd₂⟩
  exact eq_of_mem_length_le_one hdeg hmem₁ hmem₂

/-! ### ADR-0016 Wave-Decomposed Stage-Cut Streaming Plan -/

/-- Classification of a recipe DAG data-flow edge under ADR-0016.
    - `stageCut`: crosses a wave boundary; producer finishes and materializes
      output before consumer's wave begins (used for pipeline breakers,
      multi-port index/model inputs, and fan-in joins).
    - `streamEdge`: stays within a single wave as a lockstep or bounded-channel
      streaming pipe / single-writer fan-out tree branch. -/
inductive EdgeKind where
  | stageCut
  | streamEdge
  deriving Repr, DecidableEq

/-- Boolean predicate identifying streaming edges without requiring `LawfulBEq`. -/
def EdgeKind.isStreamEdge : EdgeKind → Bool
  | .stageCut => false
  | .streamEdge => true

/-- A recipe DAG edge annotated with its ADR-0016 transfer mode. -/
structure ClassifiedEdge where
  src : StepId
  dst : StepId
  kind : EdgeKind
  deriving Repr, DecidableEq

/-- Directed reachability along classified recipe DAG edges. -/
inductive EdgePath (edges : List ClassifiedEdge) : StepId → StepId → Prop where
  | refl (u : StepId) : EdgePath edges u u
  | step {u w : StepId} (e : ClassifiedEdge) (he : e ∈ edges) (hsrc : e.src = u)
      (rest : EdgePath edges e.dst w) : EdgePath edges u w

/-- Wave-decomposed execution plan for a recipe DAG (ADR-0016). -/
structure WavePlan where
  steps : List StepId
  numWaves : Nat
  waveOf : StepId → Nat
  edges : List ClassifiedEdge

/-- State produced by sequential wave execution. -/
structure WaveEvalState where
  completed : List StepId
  wavesExecuted : Nat
  deriving Repr, BEq

/-- Steps assigned to wave `w`, preserving `plan.steps` order. -/
def stepsInWave (plan : WavePlan) (w : Nat) : List StepId :=
  plan.steps.filter (fun s => plan.waveOf s == w)

/-- Execute waves `0 ..< k` sequentially on `plan`. -/
def evalWavesUpTo (plan : WavePlan) : Nat → WaveEvalState
  | 0 => { completed := [], wavesExecuted := 0 }
  | k + 1 =>
    let prev := evalWavesUpTo plan k
    { completed := prev.completed ++ stepsInWave plan k
      wavesExecuted := prev.wavesExecuted + 1 }

/-- Execute all `plan.numWaves` waves of a `WavePlan`. -/
def evalWaves (plan : WavePlan) : WaveEvalState :=
  evalWavesUpTo plan plan.numWaves

/-- Well-formedness invariants for an ADR-0016 wave-decomposed recipe plan:
    1. Every step is assigned a wave strictly below `numWaves`.
    2. Every edge connects steps in `plan.steps`.
    3. Every `stageCut` edge crosses strictly forward to a later wave.
    4. Every `streamEdge` connects steps inside the same wave.
    5. Every step has at most one incoming `streamEdge` (no streaming fan-in). -/
structure ValidWavePlan (plan : WavePlan) : Prop where
  waveBound : ∀ s ∈ plan.steps, plan.waveOf s < plan.numWaves
  edgesClosed : ∀ e ∈ plan.edges, e.src ∈ plan.steps ∧ e.dst ∈ plan.steps
  stageCutForward : ∀ e ∈ plan.edges, e.kind = .stageCut → plan.waveOf e.src < plan.waveOf e.dst
  streamSameWave : ∀ e ∈ plan.edges, e.kind = .streamEdge → plan.waveOf e.src = plan.waveOf e.dst
  streamNoFanin : ∀ v, (plan.edges.filter (fun e => e.kind.isStreamEdge && (e.dst == v))).length ≤ 1

private theorem mem_eq_of_length_le_one {α : Type} {xs : List α}
    (hlen : xs.length ≤ 1) {a b : α} (ha : a ∈ xs) (hb : b ∈ xs) : a = b := by
  cases xs with
  | nil => cases ha
  | cons x rest =>
    cases rest with
    | nil =>
      simp at ha hb
      exact ha.trans hb.symm
    | cons _ _ =>
      simp at hlen

private theorem mem_evalWavesUpTo_of_lt (plan : WavePlan) {w : Nat} {s : StepId}
    (hs : s ∈ plan.steps) (hlt : plan.waveOf s < w) :
    s ∈ (evalWavesUpTo plan w).completed := by
  induction w with
  | zero => exact absurd hlt (Nat.not_lt_zero _)
  | succ k ih =>
    change s ∈ (evalWavesUpTo plan k).completed ++ stepsInWave plan k
    rw [List.mem_append]
    by_cases heq : plan.waveOf s = k
    · right
      exact List.mem_filter.mpr ⟨hs, beq_iff_eq.mpr heq⟩
    · left
      exact ih (Nat.lt_of_le_of_ne (Nat.le_of_lt_succ hlt) heq)

private theorem evalWavesUpTo_count (plan : WavePlan) (k : Nat) :
    (evalWavesUpTo plan k).wavesExecuted = k := by
  induction k with
  | zero => rfl
  | succ _ ih => simp [evalWavesUpTo, ih]

private theorem edgePath_wave_mono (plan : WavePlan) (h : ValidWavePlan plan)
    {u v : StepId} (hp : EdgePath plan.edges u v) :
    plan.waveOf u ≤ plan.waveOf v := by
  induction hp with
  | refl _ => exact Nat.le_refl _
  | step e he hsrc _ ih =>
    have hedges : plan.waveOf e.src ≤ plan.waveOf e.dst := by
      cases hk : e.kind with
      | stageCut => exact Nat.le_of_lt (h.stageCutForward e he hk)
      | streamEdge => exact Nat.le_of_eq (h.streamSameWave e he hk)
    rw [← hsrc]
    exact Nat.le_trans hedges ih

/-- Stage-cut readiness theorem (ADR-0016): before wave `w` starts, every upstream
    `stageCut` producer feeding a step in wave `w` is already completed. -/
theorem wavePlan_stageCut_ready (plan : WavePlan) (h : ValidWavePlan plan)
    {w : Nat} {e : ClassifiedEdge}
    (he : e ∈ plan.edges) (hk : e.kind = .stageCut) (hdst : plan.waveOf e.dst = w) :
    e.src ∈ (evalWavesUpTo plan w).completed := by
  have hsrc := (h.edgesClosed e he).1
  have hlt := h.stageCutForward e he hk
  rw [hdst] at hlt
  exact mem_evalWavesUpTo_of_lt plan hsrc hlt

/-- Intra-wave streaming no-fan-in theorem (ADR-0016): no step in a valid wave
    plan can receive two distinct incoming `streamEdge` channels. -/
theorem wavePlan_stream_no_fanin (plan : WavePlan) (h : ValidWavePlan plan)
    {v : StepId} {e₁ e₂ : ClassifiedEdge}
    (h₁ : e₁ ∈ plan.edges) (h₂ : e₂ ∈ plan.edges)
    (hk₁ : e₁.kind = .streamEdge) (hk₂ : e₂.kind = .streamEdge)
    (hd₁ : e₁.dst = v) (hd₂ : e₂.dst = v) :
    e₁ = e₂ := by
  have hb₁ : e₁.kind.isStreamEdge = true := by rw [hk₁]; rfl
  have hb₂ : e₂.kind.isStreamEdge = true := by rw [hk₂]; rfl
  have hmem₁ : e₁ ∈ plan.edges.filter (fun e => e.kind.isStreamEdge && (e.dst == v)) :=
    List.mem_filter.mpr ⟨h₁, Bool.and_eq_true_iff.mpr ⟨hb₁, beq_iff_eq.mpr hd₁⟩⟩
  have hmem₂ : e₂ ∈ plan.edges.filter (fun e => e.kind.isStreamEdge && (e.dst == v)) :=
    List.mem_filter.mpr ⟨h₂, Bool.and_eq_true_iff.mpr ⟨hb₂, beq_iff_eq.mpr hd₂⟩⟩
  exact mem_eq_of_length_le_one (h.streamNoFanin v) hmem₁ hmem₂

/-- Cross-wave acyclicity theorem (ADR-0016): no path in `plan.edges` can return
    from the consumer back to the producer of any `stageCut` edge. -/
theorem wavePlan_no_cross_wave_cycle (plan : WavePlan) (h : ValidWavePlan plan)
    {e : ClassifiedEdge} (he : e ∈ plan.edges) (hk : e.kind = .stageCut) :
    ¬ EdgePath plan.edges e.dst e.src := by
  intro hback
  have hle := edgePath_wave_mono plan h hback
  have hlt := h.stageCutForward e he hk
  exact Nat.not_le_of_gt hlt hle

/-- Wave-plan total-completion theorem (ADR-0016): evaluating all `numWaves`
    waves completes every step in `plan.steps` in `plan.numWaves` wave dispatches. -/
theorem wavePlan_completes_all (plan : WavePlan) (h : ValidWavePlan plan) :
    (∀ s ∈ plan.steps, s ∈ (evalWaves plan).completed) ∧
    (evalWaves plan).wavesExecuted = plan.numWaves :=
  ⟨fun s hs => mem_evalWavesUpTo_of_lt plan hs (h.waveBound s hs),
   evalWavesUpTo_count plan plan.numWaves⟩

end Moonwater.RecipeDag

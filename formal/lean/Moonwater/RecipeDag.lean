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

end Moonwater.RecipeDag

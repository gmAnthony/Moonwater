/-
  Project Moonwater — Formal Specification Proofs: Deterministic External Sort & k-Way Merge
  Corresponds to:
    - `docs/decisions/0038-goal-5-wave-c-bam-merge-and-bounded-spill-bam-sort.md` (ADR-0038 §3.4)
    - `moonwater.bam-merge@0.1.0` and `moonwater.bam-sort@0.1.0`
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove sortedness, multiset conservation (`List.Perm`),
  tie-breaking stability, multi-pass fan-in equivalence, external merge-sort
  correctness, and exact spill-budget / fan-in / run-sorter invariance for the
  mathematical specification of `bam-merge` and `bam-sort`. They do not by
  themselves verify Rust I/O, BGZF framing, or clinical validity.
-/

namespace Moonwater.ExternalSortMerge

/-! ### Total Preorder & SAMv1 Coordinate Key Ordering -/

/-- Decidable total preorder modeling BAM coordinate (`(ref_id_rank, pos)`) and
    queryname (`natural` or `lexicographical`) comparison keys. -/
structure TotalPreorder (α : Type) where
  le : α → α → Bool
  refl : ∀ x, le x x = true
  trans : ∀ x y z, le x y = true → le y z = true → le x z = true
  total : ∀ x y, le x y = true ∨ le y x = true

/-- Key-equivalence predicate: `x` and `k` share the same sort key under `ord`. -/
def equivKey {α : Type} (ord : TotalPreorder α) (k x : α) : Bool :=
  ord.le x k && ord.le k x

/-- Global non-decreasing order under a total preorder `ord`. -/
def Sorted {α : Type} (ord : TotalPreorder α) (xs : List α) : Prop :=
  xs.Pairwise (fun a b => ord.le a b = true)

/-- Streaming adjacent-pair monotonicity check (`prev_key <= curr_key`) enforced
    fail-closed on every input shard by `moonwater.bam-merge`. -/
def isSorted {α : Type} (ord : TotalPreorder α) : List α → Bool
  | [] => true
  | [_] => true
  | x :: y :: rest => ord.le x y && isSorted ord (y :: rest)

private theorem le_false_imp_rev {α : Type} (ord : TotalPreorder α) {x y : α}
    (h : ord.le x y = false) : ord.le y x = true := by
  rcases ord.total x y with hxy | hyx
  · rw [hxy] at h; cases h
  · exact hyx

private theorem le_false_trans {α : Type} (ord : TotalPreorder α) {x y z : α}
    (hxy : ord.le x y = false) (hyz : ord.le y z = false) : ord.le x z = false := by
  cases hxz : ord.le x z with
  | false => rfl
  | true =>
    have hzy : ord.le z y = true := le_false_imp_rev ord hyz
    have hxy' : ord.le x y = true := ord.trans x z y hxz hzy
    rw [hxy'] at hxy
    cases hxy

private theorem equivKey_refl {α : Type} (ord : TotalPreorder α) (x : α) :
    equivKey ord x x = true := by
  simp [equivKey, ord.refl]

private theorem equivKey_symm {α : Type} (ord : TotalPreorder α) {x y : α}
    (h : equivKey ord x y = true) : equivKey ord y x = true := by
  simp only [equivKey, Bool.and_eq_true] at h ⊢
  exact ⟨h.2, h.1⟩

private theorem equivKey_trans {α : Type} (ord : TotalPreorder α) {x y z : α}
    (hxy : equivKey ord x y = true) (hyz : equivKey ord y z = true) :
    equivKey ord x z = true := by
  simp only [equivKey, Bool.and_eq_true] at hxy hyz ⊢
  exact ⟨ord.trans z y x hyz.1 hxy.1, ord.trans x y z hxy.2 hyz.2⟩

/-- Exact equivalence between the streaming adjacent-pair check `isSorted` and
    global pairwise `Sorted` under any total preorder. -/
theorem isSorted_iff_Sorted {α : Type} (ord : TotalPreorder α) :
    ∀ (xs : List α), isSorted ord xs = true ↔ Sorted ord xs
  | [] => by simp [isSorted, Sorted]
  | [x] => by simp [isSorted, Sorted]
  | x :: y :: rest => by
    simp only [isSorted, Bool.and_eq_true, Sorted, List.pairwise_cons]
    constructor
    · intro ⟨hxy, hrest⟩
      have hpw : Sorted ord (y :: rest) := (isSorted_iff_Sorted ord (y :: rest)).mp hrest
      have ⟨hyAll, hrestPw⟩ := List.pairwise_cons.mp hpw
      refine ⟨?_, hyAll, hrestPw⟩
      intro z hz
      cases hz with
      | head => exact hxy
      | tail _ hmem => exact ord.trans x y z hxy (hyAll z hmem)
    · intro ⟨hxAll, hyAll, hrestPw⟩
      refine ⟨hxAll y (List.Mem.head rest), ?_⟩
      exact (isSorted_iff_Sorted ord (y :: rest)).mpr (List.pairwise_cons.mpr ⟨hyAll, hrestPw⟩)

/-- SAMv1 §1.3 coordinate sort key: `refId = none` encodes unplaced unmapped
    records (`ref_id == -1`), placed strictly after all `some tid` records. -/
structure BamCoordKey where
  refId : Option Nat
  pos : Int
deriving DecidableEq, Repr

/-- SAMv1 §1.3 coordinate comparator. -/
def bamCoordLe (a b : BamCoordKey) : Bool :=
  match a.refId, b.refId with
  | some ra, some rb => decide (ra < rb ∨ (ra = rb ∧ a.pos ≤ b.pos))
  | some _, none => true
  | none, some _ => false
  | none, none => decide (a.pos ≤ b.pos)

/-- SAMv1 §1.3 coordinate key ordering is a valid `TotalPreorder`. -/
def bamCoordOrder : TotalPreorder BamCoordKey where
  le := bamCoordLe
  refl := fun a => by
    cases a with
    | mk r p =>
      cases r <;> simp [bamCoordLe]
  trans := fun a b c hab hbc => by
    cases a with | mk ra pa =>
    cases b with | mk rb pb =>
    cases c with | mk rc pc =>
    cases ra <;> cases rb <;> cases rc <;>
      simp only [bamCoordLe, decide_eq_true_eq] at hab hbc ⊢
    · omega
    · cases hbc
    · cases hab
    · cases hab
    · trivial
    · omega
  total := fun a b => by
    cases a with | mk ra pa =>
    cases b with | mk rb pb =>
    cases ra <;> cases rb <;> simp only [bamCoordLe, decide_eq_true_eq]
    · omega
    · exact Or.inr trivial
    · exact Or.inl trivial
    · omega

/-- Unplaced unmapped BAM records (`refId = none`, i.e. `ref_id == -1`) always
    sort strictly after all mapped/placed records (`refId = some tid`). -/
theorem bamCoord_unplaced_after (tid : Nat) (p1 p2 : Int) :
    bamCoordOrder.le ⟨some tid, p1⟩ ⟨none, p2⟩ = true ∧
      bamCoordOrder.le ⟨none, p2⟩ ⟨some tid, p1⟩ = false := by
  exact ⟨rfl, rfl⟩

/-! ### Stable Two-Way Merge -/

/-- Stable left-biased two-way merge: when `le x y = true` (including equal sort
    keys), the left shard element `x` is emitted first, matching `bam-merge`'s
    `(sort_key, shard_index, in_shard_ordinal)` tie-breaker. -/
def mergeTwo {α : Type} (le : α → α → Bool) : List α → List α → List α
  | [], ys => ys
  | xs, [] => xs
  | x :: xs, y :: ys =>
    if le x y then
      x :: mergeTwo le xs (y :: ys)
    else
      y :: mergeTwo le (x :: xs) ys

private theorem mergeTwo_nil_left {α : Type} (le : α → α → Bool) (ys : List α) :
    mergeTwo le [] ys = ys := by
  simp [mergeTwo]

private theorem mergeTwo_nil_right {α : Type} (le : α → α → Bool) (xs : List α) :
    mergeTwo le xs [] = xs := by
  cases xs <;> simp [mergeTwo]

/-- Multiset / permutation conservation for two-way merge: zero dropped or
    duplicated records. -/
theorem mergeTwo_perm {α : Type} (le : α → α → Bool) :
    ∀ (xs ys : List α), List.Perm (mergeTwo le xs ys) (xs ++ ys)
  | [], ys => by simp [mergeTwo]
  | x :: xs, [] => by simp [mergeTwo]
  | x :: xs, y :: ys => by
    unfold mergeTwo
    split
    · exact List.Perm.cons x (mergeTwo_perm le xs (y :: ys))
    · have ih := mergeTwo_perm le (x :: xs) ys
      exact (List.Perm.cons y ih).trans List.perm_middle.symm
termination_by xs ys => xs.length + ys.length

/-- Sortedness preservation for two-way merge under any `TotalPreorder`. -/
theorem mergeTwo_sorted {α : Type} (ord : TotalPreorder α) :
    ∀ (xs ys : List α), Sorted ord xs → Sorted ord ys → Sorted ord (mergeTwo ord.le xs ys)
  | [], ys, _, hys => by simpa [mergeTwo] using hys
  | x :: xs, [], hxs, _ => by simpa [mergeTwo] using hxs
  | x :: xs, y :: ys, hxs, hys => by
    have ⟨hxAll, hxs'⟩ := List.pairwise_cons.mp hxs
    have ⟨hyAll, hys'⟩ := List.pairwise_cons.mp hys
    unfold mergeTwo
    cases hxy : ord.le x y with
    | true =>
      simp only [ite_true]
      refine List.pairwise_cons.mpr ⟨?_, mergeTwo_sorted ord xs (y :: ys) hxs' hys⟩
      intro z hz
      have hmem : z ∈ xs ++ (y :: ys) := (mergeTwo_perm ord.le xs (y :: ys)).mem_iff.mp hz
      rcases List.mem_append.mp hmem with hzx | hzy
      · exact hxAll z hzx
      · cases hzy with
        | head => exact hxy
        | tail _ hzy' => exact ord.trans x y z hxy (hyAll z hzy')
    | false =>
      simp only [Bool.false_eq_true, ite_false]
      have hyx : ord.le y x = true := le_false_imp_rev ord hxy
      refine List.pairwise_cons.mpr ⟨?_, mergeTwo_sorted ord (x :: xs) ys hxs hys'⟩
      intro z hz
      have hmem : z ∈ (x :: xs) ++ ys := (mergeTwo_perm ord.le (x :: xs) ys).mem_iff.mp hz
      rcases List.mem_append.mp hmem with hzx | hzy
      · cases hzx with
        | head => exact hyx
        | tail _ hzx' => exact ord.trans y x z hyx (hxAll z hzx')
      · exact hyAll z hzy
termination_by xs ys => xs.length + ys.length

/-- Strict associativity of stable two-way merge under any `TotalPreorder`. -/
theorem mergeTwo_assoc {α : Type} (ord : TotalPreorder α) :
    ∀ (xs ys zs : List α),
      mergeTwo ord.le (mergeTwo ord.le xs ys) zs =
      mergeTwo ord.le xs (mergeTwo ord.le ys zs)
  | [], ys, zs => by simp [mergeTwo]
  | x :: xs, [], zs => by simp [mergeTwo]
  | x :: xs, y :: ys, [] => by simp [mergeTwo_nil_right]
  | x :: xs, y :: ys, z :: zs => by
    cases hxy : ord.le x y with
    | true =>
      cases hyz : ord.le y z with
      | true =>
        have hxz : ord.le x z = true := ord.trans x y z hxy hyz
        simp only [mergeTwo, hxy, hyz, hxz, ite_true]
        have ih := mergeTwo_assoc ord xs (y :: ys) (z :: zs)
        simp only [mergeTwo, hyz, ite_true] at ih
        exact congrArg (x :: ·) ih
      | false =>
        cases hxz : ord.le x z with
        | true =>
          simp only [mergeTwo, hxy, hyz, hxz, ite_true, Bool.false_eq_true, ite_false]
          have ih := mergeTwo_assoc ord xs (y :: ys) (z :: zs)
          simp only [mergeTwo, hyz, Bool.false_eq_true, ite_false] at ih
          exact congrArg (x :: ·) ih
        | false =>
          simp only [mergeTwo, hxy, hyz, hxz, ite_true, Bool.false_eq_true, ite_false]
          have ih := mergeTwo_assoc ord (x :: xs) (y :: ys) zs
          simp only [mergeTwo, hxy, ite_true] at ih
          exact congrArg (z :: ·) ih
    | false =>
      cases hyz : ord.le y z with
      | true =>
        simp only [mergeTwo, hxy, hyz, ite_true, Bool.false_eq_true, ite_false]
        exact congrArg (y :: ·) (mergeTwo_assoc ord (x :: xs) ys (z :: zs))
      | false =>
        have hxz : ord.le x z = false := le_false_trans ord hxy hyz
        simp only [mergeTwo, hxy, hyz, hxz, Bool.false_eq_true, ite_false]
        have ih := mergeTwo_assoc ord (x :: xs) (y :: ys) zs
        simp only [mergeTwo, hxy, Bool.false_eq_true, ite_false] at ih
        exact congrArg (z :: ·) ih
termination_by xs ys zs => xs.length + ys.length + zs.length

/-- Stability of two-way merge on sorted inputs: within every key-equivalence
    class, elements from `xs` precede elements from `ys` in their exact relative order. -/
private theorem mergeTwo_stable {α : Type} (ord : TotalPreorder α) (k : α) :
    ∀ (xs ys : List α), Sorted ord xs → Sorted ord ys →
      (mergeTwo ord.le xs ys).filter (equivKey ord k) =
        xs.filter (equivKey ord k) ++ ys.filter (equivKey ord k)
  | [], ys, _, _ => by simp [mergeTwo]
  | x :: xs, [], _, _ => by simp [mergeTwo]
  | x :: xs, y :: ys, hxs, hys => by
    have ⟨hxAll, hxs'⟩ := List.pairwise_cons.mp hxs
    have ⟨_, hys'⟩ := List.pairwise_cons.mp hys
    unfold mergeTwo
    cases hxy : ord.le x y with
    | true =>
      simp only [ite_true]
      have ih := mergeTwo_stable ord k xs (y :: ys) hxs' hys
      cases hkx : equivKey ord k x <;> simp [List.filter_cons, hkx, ih]
    | false =>
      simp only [Bool.false_eq_true, ite_false]
      have ih := mergeTwo_stable ord k (x :: xs) ys hxs hys'
      cases hky : equivKey ord k y with
      | false =>
        simp [List.filter_cons, hky, ih]
      | true =>
        -- No element of `x :: xs` can be key-equivalent to `y`, because `x ≤ z`
        -- for all `z ∈ x :: xs` and `ord.le x y = false`.
        have hNoLeft : (x :: xs).filter (equivKey ord k) = [] := by
          rw [List.filter_eq_nil_iff]
          intro z hz
          intro hkz
          have hxz : ord.le x z = true := by
            cases hz with
            | head => exact ord.refl x
            | tail _ hmem => exact hxAll z hmem
          have hzy : ord.le z y = true := by
            have heq := equivKey_trans ord (equivKey_symm ord hkz) hky
            simp only [equivKey, Bool.and_eq_true] at heq
            exact heq.2
          have hxy' : ord.le x y = true := ord.trans x z y hxz hzy
          rw [hxy'] at hxy
          cases hxy
        simp [hky, ih, hNoLeft]
termination_by xs ys => xs.length + ys.length

/-! ### k-Way Merge & Contiguous Multi-Pass Fan-In Merge -/

/-- Deterministic k-way merge of an ordered list of sorted shards (`moonwater.bam-merge`). -/
def kwayMerge {α : Type} (ord : TotalPreorder α) (shards : List (List α)) : List α :=
  shards.foldl (mergeTwo ord.le) []

private theorem foldl_mergeTwo_shift {α : Type} (ord : TotalPreorder α)
    (shards : List (List α)) (init : List α) :
    shards.foldl (mergeTwo ord.le) init = mergeTwo ord.le init (kwayMerge ord shards) := by
  induction shards generalizing init with
  | nil => simp [kwayMerge, mergeTwo_nil_right]
  | cons s rest ih =>
    simp only [List.foldl_cons, kwayMerge]
    rw [ih (mergeTwo ord.le init s)]
    rw [ih (mergeTwo ord.le [] s)]
    rw [mergeTwo_nil_left, mergeTwo_assoc]

private theorem kwayMerge_append {α : Type} (ord : TotalPreorder α)
    (s1 s2 : List (List α)) :
    kwayMerge ord (s1 ++ s2) = mergeTwo ord.le (kwayMerge ord s1) (kwayMerge ord s2) := by
  unfold kwayMerge
  rw [List.foldl_append]
  exact foldl_mergeTwo_shift ord s2 _

private theorem kwayMerge_cons {α : Type} (ord : TotalPreorder α)
    (s : List α) (rest : List (List α)) :
    kwayMerge ord (s :: rest) = mergeTwo ord.le s (kwayMerge ord rest) := by
  have h := kwayMerge_append ord [s] rest
  simpa [kwayMerge, mergeTwo_nil_left] using h

private theorem kwayMerge_flatten {α : Type} (ord : TotalPreorder α)
    (groups : List (List (List α))) :
    kwayMerge ord (groups.map (kwayMerge ord)) = kwayMerge ord groups.flatten := by
  induction groups with
  | nil => rfl
  | cons g rest ih =>
    simp only [List.map_cons, List.flatten_cons, kwayMerge_cons, kwayMerge_append, ih]

/-- k-Way merge sortedness (ADR-0038 §3.4): given `K` individually sorted shards
    under any total preorder `ord`, `kwayMerge` outputs a globally sorted list. -/
theorem kwayMerge_sorted {α : Type} (ord : TotalPreorder α) (shards : List (List α))
    (hSorted : ∀ s ∈ shards, Sorted ord s) :
    Sorted ord (kwayMerge ord shards) := by
  induction shards with
  | nil => simp [kwayMerge, Sorted]
  | cons s rest ih =>
    rw [kwayMerge_cons]
    refine mergeTwo_sorted ord s (kwayMerge ord rest)
      (hSorted s (List.Mem.head rest))
      (ih (fun t ht => hSorted t (List.Mem.tail s ht)))

/-- k-Way merge multiset conservation (ADR-0038 §3.4): every alignment record
    across all input shards appears with exact preserved multiplicity. -/
theorem kwayMerge_perm {α : Type} (ord : TotalPreorder α) (shards : List (List α)) :
    List.Perm (kwayMerge ord shards) shards.flatten := by
  induction shards with
  | nil => simp [kwayMerge]
  | cons s rest ih =>
    rw [kwayMerge_cons, List.flatten_cons]
    exact (mergeTwo_perm ord.le s (kwayMerge ord rest)).trans (List.Perm.append_left s ih)

/-- k-Way merge stability (ADR-0038 §3.1): equal-key ties break deterministically
    in `(shard_index, in_shard_ordinal)` order. -/
theorem kwayMerge_stable {α : Type} (ord : TotalPreorder α) (shards : List (List α))
    (hSorted : ∀ s ∈ shards, Sorted ord s) (k : α) :
    (kwayMerge ord shards).filter (equivKey ord k) =
      shards.flatten.filter (equivKey ord k) := by
  induction shards with
  | nil => simp [kwayMerge]
  | cons s rest ih =>
    have hs : Sorted ord s := hSorted s (List.Mem.head rest)
    have hrest : ∀ t ∈ rest, Sorted ord t := fun t ht => hSorted t (List.Mem.tail s ht)
    rw [kwayMerge_cons, List.flatten_cons, List.filter_append]
    rw [mergeTwo_stable ord k s (kwayMerge ord rest) hs (kwayMerge_sorted ord rest hrest)]
    rw [ih hrest]

/-- Splits a list into contiguous groups of at most `n` elements (`n > 0`). -/
def chunkList {β : Type} (n : Nat) (hn : 0 < n) : List β → List (List β)
  | [] => []
  | x :: xs =>
    (x :: xs).take n :: chunkList n hn ((x :: xs).drop n)
termination_by xs => xs.length
decreasing_by
  simp only [List.length_drop, List.length_cons]
  omega

private theorem chunkList_flatten {β : Type} (n : Nat) (hn : 0 < n) :
    ∀ (xs : List β), (chunkList n hn xs).flatten = xs
  | [] => by simp [chunkList]
  | x :: xs => by
    unfold chunkList
    rw [List.flatten_cons, chunkList_flatten n hn ((x :: xs).drop n), List.take_append_drop]
termination_by xs => xs.length
decreasing_by
  simp only [List.length_drop, List.length_cons]
  omega

private theorem chunkList_length_le {β : Type} (n : Nat) (hn : 0 < n) :
    ∀ (xs : List β), (chunkList n hn xs).length ≤ xs.length
  | [] => by simp [chunkList]
  | x :: xs => by
    unfold chunkList
    simp only [List.length_cons]
    have ih := chunkList_length_le n hn ((x :: xs).drop n)
    simp only [List.length_drop, List.length_cons] at ih
    omega
termination_by xs => xs.length
decreasing_by
  simp only [List.length_drop, List.length_cons]
  omega

private theorem chunkList_length_lt {β : Type} (n : Nat) (h2 : 2 ≤ n)
    (xs : List β) (hxs : 2 ≤ xs.length) :
    (chunkList n (by omega) xs).length < xs.length := by
  cases xs with
  | nil => simp at hxs
  | cons x rest =>
    unfold chunkList
    simp only [List.length_cons] at hxs ⊢
    have ih := chunkList_length_le n (by omega) ((x :: rest).drop n)
    simp only [List.length_drop, List.length_cons] at ih
    omega

/-- Contiguous-group multi-pass merge tree with fan-in bound `fanIn ≥ 2`
    (`maxMergeFanIn` in ADR-0038 §3.1 and §3.2). -/
def multiPassMerge {α : Type} (ord : TotalPreorder α) (fanIn : Nat) (hFan : 2 ≤ fanIn)
    (shards : List (List α)) : List α :=
  if h : shards.length ≤ fanIn then
    kwayMerge ord shards
  else
    let groups := chunkList fanIn (by omega) shards
    multiPassMerge ord fanIn hFan (groups.map (kwayMerge ord))
termination_by shards.length
decreasing_by
  simp only [List.length_map]
  exact chunkList_length_lt fanIn hFan shards (by omega)

/-- Multi-pass fan-in equivalence (ADR-0038 §3.1): grouping shards into contiguous
    fan-in passes `F ≥ 2` yields a list propositionally equal to single-pass `kwayMerge`. -/
theorem multiPassMerge_eq_kwayMerge {α : Type} (ord : TotalPreorder α)
    (fanIn : Nat) (hFan : 2 ≤ fanIn) (shards : List (List α)) :
    multiPassMerge ord fanIn hFan shards = kwayMerge ord shards := by
  unfold multiPassMerge
  split
  · rfl
  · rename_i h
    rw [multiPassMerge_eq_kwayMerge ord fanIn hFan]
    rw [kwayMerge_flatten, chunkList_flatten]
termination_by shards.length
decreasing_by
  simp only [List.length_map]
  exact chunkList_length_lt fanIn hFan shards (by omega)

/-! ### External Merge-Sort Correctness & Spill-Budget / Fan-In Invariance -/

/-- Specification of any stable in-run sorting algorithm (single-threaded or
    parallel `NT` merge-sort). -/
def IsStableSort {α : Type} (ord : TotalPreorder α) (sorter : List α → List α) : Prop :=
  ∀ xs, Sorted ord (sorter xs) ∧
    ∀ k, (sorter xs).filter (equivKey ord k) = xs.filter (equivKey ord k)

/-- Canonical reference stable sort defined by merging singleton runs. -/
def stableSort {α : Type} (ord : TotalPreorder α) (xs : List α) : List α :=
  kwayMerge ord (xs.map (fun x => [x]))

private theorem map_singleton_flatten {α : Type} (xs : List α) :
    (xs.map (fun x => [x])).flatten = xs := by
  induction xs with
  | nil => rfl
  | cons x rest ih => simp [ih]

private theorem stableSort_isStableSort {α : Type} (ord : TotalPreorder α) :
    IsStableSort ord (stableSort ord) := by
  intro xs
  have hSingleSorted : ∀ s ∈ xs.map (fun x => [x]), Sorted ord s := by
    intro s hs
    rcases List.mem_map.mp hs with ⟨x, _, rfl⟩
    simp [Sorted]
  refine ⟨kwayMerge_sorted ord _ hSingleSorted, fun k => ?_⟩
  unfold stableSort
  rw [kwayMerge_stable ord _ hSingleSorted k, map_singleton_flatten]

private theorem stableSort_perm {α : Type} (ord : TotalPreorder α) (xs : List α) :
    List.Perm (stableSort ord xs) xs := by
  simpa [stableSort, map_singleton_flatten] using kwayMerge_perm ord (xs.map (fun x => [x]))

/-- Uniqueness of stably sorted output: two `Sorted` lists that preserve the exact
    order of every key-equivalence class are propositionally equal. -/
private theorem sorted_eq_of_filter_equivKey {α : Type} (ord : TotalPreorder α) :
    ∀ (a b : List α), Sorted ord a → Sorted ord b →
      (∀ k, a.filter (equivKey ord k) = b.filter (equivKey ord k)) → a = b
  | [], [], _, _, _ => rfl
  | [], y :: bs, _, _, hEq => by
    have h := hEq y
    simp [equivKey_refl] at h
  | x :: as, [], _, _, hEq => by
    have h := hEq x
    simp [equivKey_refl] at h
  | x :: as, y :: bs, ha, hb, hEq => by
    have ⟨hxAll, has⟩ := List.pairwise_cons.mp ha
    have ⟨hyAll, hbs⟩ := List.pairwise_cons.mp hb
    have hxInB : x ∈ y :: bs := by
      have h := hEq x
      have hxMem : x ∈ (x :: as).filter (equivKey ord x) := by
        simp [equivKey_refl]
      rw [h] at hxMem
      exact (List.mem_filter.mp hxMem).1
    have hyInA : y ∈ x :: as := by
      have h := hEq y
      have hyMem : y ∈ (y :: bs).filter (equivKey ord y) := by
        simp [equivKey_refl]
      rw [← h] at hyMem
      exact (List.mem_filter.mp hyMem).1
    have hyx : ord.le y x = true := by
      rcases List.mem_cons.mp hxInB with rfl | hmem
      · exact ord.refl x
      · exact hyAll x hmem
    have hxy : ord.le x y = true := by
      rcases List.mem_cons.mp hyInA with rfl | hmem
      · exact ord.refl y
      · exact hxAll y hmem
    have hEqXY : equivKey ord x y = true := by
      simp [equivKey, hyx, hxy]
    have hAtX := hEq x
    simp only [List.filter_cons, equivKey_refl, hEqXY, ite_true, List.cons.injEq] at hAtX
    rcases hAtX with ⟨rfl, hTailX⟩
    congr 1
    apply sorted_eq_of_filter_equivKey ord as bs has hbs
    intro k
    cases hkx : equivKey ord k x with
    | true =>
      have hPredEq : ∀ z, equivKey ord k z = equivKey ord x z := by
        intro z
        cases hxz : equivKey ord x z with
        | true => exact equivKey_trans ord hkx hxz
        | false =>
          cases hkz : equivKey ord k z with
          | false => rfl
          | true =>
            have hxz' := equivKey_trans ord (equivKey_symm ord hkx) hkz
            rw [hxz'] at hxz
            cases hxz
      have hA : as.filter (equivKey ord k) = as.filter (equivKey ord x) := by
        congr 1; funext z; exact hPredEq z
      have hB : bs.filter (equivKey ord k) = bs.filter (equivKey ord x) := by
        congr 1; funext z; exact hPredEq z
      rw [hA, hB, hTailX]
    | false =>
      have hk := hEq k
      simp only [List.filter_cons, hkx, Bool.false_eq_true, ite_false] at hk
      exact hk

/-- External merge-sort (`moonwater.bam-sort`): given an arbitrary contiguous
    partition `runs` of the input stream (determined by `maxMemoryBytes`), stably
    sort each run with `runSort` and merge all runs via contiguous multi-pass merge
    with fan-in `fanIn ≥ 2` (`maxMergeFanIn`). -/
def externalSort {α : Type} (ord : TotalPreorder α) (runSort : List α → List α)
    (fanIn : Nat) (hFan : 2 ≤ fanIn) (runs : List (List α)) : List α :=
  multiPassMerge ord fanIn hFan (runs.map runSort)

private theorem runs_map_flatten_filter {α : Type} (ord : TotalPreorder α)
    (runSort : List α → List α) (hStable : IsStableSort ord runSort)
    (runs : List (List α)) (k : α) :
    (runs.map runSort).flatten.filter (equivKey ord k) =
      runs.flatten.filter (equivKey ord k) := by
  induction runs with
  | nil => rfl
  | cons r rest ih =>
    simp only [List.map_cons, List.flatten_cons, List.filter_append]
    rw [(hStable r).2 k, ih]

private theorem externalSort_eq_stableSort {α : Type} (ord : TotalPreorder α)
    (runSort : List α → List α) (hStable : IsStableSort ord runSort)
    (fanIn : Nat) (hFan : 2 ≤ fanIn) (runs : List (List α)) :
    externalSort ord runSort fanIn hFan runs = stableSort ord runs.flatten := by
  unfold externalSort
  rw [multiPassMerge_eq_kwayMerge]
  have hRunsSorted : ∀ s ∈ runs.map runSort, Sorted ord s := by
    intro s hs
    rcases List.mem_map.mp hs with ⟨r, _, rfl⟩
    exact (hStable r).1
  apply sorted_eq_of_filter_equivKey ord
  · exact kwayMerge_sorted ord _ hRunsSorted
  · exact (stableSort_isStableSort ord runs.flatten).1
  · intro k
    rw [kwayMerge_stable ord _ hRunsSorted k,
      runs_map_flatten_filter ord runSort hStable runs k,
      (stableSort_isStableSort ord runs.flatten).2 k]

/-- External merge-sort correctness (ADR-0038 §3.4): partitioning any input into
    arbitrary contiguous runs, stably sorting each run, and multi-pass merging
    produces a globally sorted, stable permutation (`List.Perm`) of the input. -/
theorem externalSort_correct {α : Type} (ord : TotalPreorder α)
    (runSort : List α → List α) (hStable : IsStableSort ord runSort)
    (fanIn : Nat) (hFan : 2 ≤ fanIn) (runs : List (List α)) :
    Sorted ord (externalSort ord runSort fanIn hFan runs) ∧
      List.Perm (externalSort ord runSort fanIn hFan runs) runs.flatten ∧
      ∀ k, (externalSort ord runSort fanIn hFan runs).filter (equivKey ord k) =
        runs.flatten.filter (equivKey ord k) := by
  rw [externalSort_eq_stableSort ord runSort hStable fanIn hFan runs]
  exact ⟨(stableSort_isStableSort ord runs.flatten).1,
    stableSort_perm ord runs.flatten,
    (stableSort_isStableSort ord runs.flatten).2⟩

/-- Spill-budget, fan-in, and `1T == NT` invariance theorem (ADR-0038 §3.2 & §3.4):
    for ANY two arbitrary contiguous run partitions `runs₁, runs₂` of the same input
    stream (`runs₁.flatten = runs₂.flatten`, modeling different `maxMemoryBytes`),
    ANY two stable in-run sorters `runSort₁, runSort₂` (modeling `1T` vs `NT` run
    sorting), and ANY two merge fan-ins `fanIn₁, fanIn₂ ≥ 2` (modeling different
    `maxMergeFanIn`), the emitted record sequences are propositionally equal. -/
theorem externalSort_spill_fanin_eq {α : Type} (ord : TotalPreorder α)
    (runSort₁ runSort₂ : List α → List α)
    (hStable₁ : IsStableSort ord runSort₁) (hStable₂ : IsStableSort ord runSort₂)
    (fanIn₁ fanIn₂ : Nat) (hFan₁ : 2 ≤ fanIn₁) (hFan₂ : 2 ≤ fanIn₂)
    (runs₁ runs₂ : List (List α)) (hSameInput : runs₁.flatten = runs₂.flatten) :
    externalSort ord runSort₁ fanIn₁ hFan₁ runs₁ =
      externalSort ord runSort₂ fanIn₂ hFan₂ runs₂ := by
  rw [externalSort_eq_stableSort ord runSort₁ hStable₁ fanIn₁ hFan₁ runs₁,
    externalSort_eq_stableSort ord runSort₂ hStable₂ fanIn₂ hFan₂ runs₂,
    hSameInput]

end Moonwater.ExternalSortMerge

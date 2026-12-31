/-
  Project Moonwater — Formal Specification Proofs: Half-Open Interval Algebra
  Corresponds to contracts:
    - `specs/tools/bed-merge-v1.md` (`crates/bed-merge/src/lib.rs`)
    - `specs/tools/bed-complement-v1.md` (`crates/bed-complement/src/lib.rs`)
    - `specs/tools/bed-slop-v1.md` (`crates/bed-slop/src/lib.rs`)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove mathematical properties of the formal sweep-line
  and clamping specifications across all inputs; they do not by themselves
  verify Rust parser/I/O equivalence or clinical/biological validity.
-/

namespace Moonwater.IntervalAlgebra

/-- A non-empty half-open 0-based genomic interval `[start, end_)`. -/
structure Interval where
  start : Nat
  end_ : Nat
  valid : start < end_
deriving DecidableEq, Repr

/-- Exact half-open point membership: `x ∈ [iv.start, iv.end_)`. -/
def Interval.mem (x : Nat) (iv : Interval) : Prop :=
  iv.start ≤ x ∧ x < iv.end_

/-- Point membership in the union of a list of half-open intervals. -/
def memList (x : Nat) (xs : List Interval) : Prop :=
  ∃ iv ∈ xs, iv.mem x

/-- Non-decreasing `start` coordinates. -/
def SortedStart : List Interval → Prop
  | [] => True
  | [_] => True
  | a :: b :: rest => a.start ≤ b.start ∧ SortedStart (b :: rest)

/-- Canonical BED3 interval list: strictly sorted, pairwise disjoint, and
    non-book-ended (`a.end_ < b.start` for every adjacent pair). -/
def Canonical : List Interval → Prop
  | [] => True
  | [_] => True
  | a :: b :: rest => a.end_ < b.start ∧ Canonical (b :: rest)

theorem SortedStart.tail {a : Interval} {xs : List Interval} (h : SortedStart (a :: xs)) :
    SortedStart xs := by
  cases xs with
  | nil => trivial
  | cons b rest => exact h.2

theorem SortedStart.head_le :
    ∀ {a : Interval} {xs : List Interval}, SortedStart (a :: xs) → ∀ iv ∈ xs, a.start ≤ iv.start
  | _, [], _, _, hmem => by cases hmem
  | a, b :: rest, h, iv, hmem => by
    rcases h with ⟨hab, hrest⟩
    cases List.mem_cons.mp hmem with
    | inl heq => subst heq; exact hab
    | inr htail =>
      have hbi := SortedStart.head_le hrest iv htail
      exact Nat.le_trans hab hbi

theorem Canonical.tail {a : Interval} {xs : List Interval} (h : Canonical (a :: xs)) :
    Canonical xs := by
  cases xs with
  | nil => trivial
  | cons b rest => exact h.2

theorem Canonical.head_lt :
    ∀ {a : Interval} {xs : List Interval}, Canonical (a :: xs) → ∀ iv ∈ xs, a.end_ < iv.start
  | _, [], _, _, hmem => by cases hmem
  | a, b :: rest, h, iv, hmem => by
    rcases h with ⟨hab, hrest⟩
    cases List.mem_cons.mp hmem with
    | inl heq => subst heq; exact hab
    | inr htail =>
      have hbi := Canonical.head_lt hrest iv htail
      have hb : b.start < b.end_ := b.valid
      omega

theorem Canonical.toSortedStart : ∀ {xs : List Interval}, Canonical xs → SortedStart xs
  | [] => fun _ => trivial
  | [_] => fun _ => trivial
  | a :: b :: rest => fun ⟨hab, hrest⟩ =>
    ⟨by have := a.valid; omega, Canonical.toSortedStart hrest⟩

/-! ### Sweep-line Merge (`bed-merge`, distance = 0) -/

/-- Sweep-line merge step carrying the current active interval `cur`, matching
    `crates/bed-merge/src/lib.rs` (distance = 0) and `merge_sorted_in_place` in
    `crates/bed-complement/src/lib.rs`. -/
def mergeStep (cur : Interval) : List Interval → List Interval
  | [] => [cur]
  | next :: rest =>
    if next.start ≤ cur.end_ then
      let merged : Interval :=
        { start := cur.start
          end_ := max cur.end_ next.end_
          valid := Nat.lt_of_lt_of_le cur.valid (Nat.le_max_left _ _) }
      mergeStep merged rest
    else
      cur :: mergeStep next rest

/-- Exact sweep-line merge of start-sorted half-open intervals. -/
def mergeSorted : List Interval → List Interval
  | [] => []
  | a :: rest => mergeStep a rest

private theorem mergeStep_canonical_and_head :
    ∀ (rest : List Interval) (cur : Interval),
      (∀ iv ∈ rest, cur.start ≤ iv.start) →
      SortedStart rest →
      Canonical (mergeStep cur rest) ∧
        ∃ h t, mergeStep cur rest = h :: t ∧ h.start = cur.start
  | [], cur, _, _ =>
    ⟨trivial, cur, [], rfl, rfl⟩
  | next :: rest, cur, hle, hsorted => by
    unfold mergeStep
    split
    · rename_i htouch
      let merged : Interval :=
        { start := cur.start
          end_ := max cur.end_ next.end_
          valid := Nat.lt_of_lt_of_le cur.valid (Nat.le_max_left _ _) }
      have hle' : ∀ iv ∈ rest, merged.start ≤ iv.start := fun iv hiv => by
        exact hle iv (List.mem_cons_of_mem next hiv)
      exact mergeStep_canonical_and_head rest merged hle' hsorted.tail
    · rename_i hsep
      have hleNext : ∀ iv ∈ rest, next.start ≤ iv.start := SortedStart.head_le hsorted
      obtain ⟨hcanRest, h, t, heq, hstart⟩ :=
        mergeStep_canonical_and_head rest next hleNext hsorted.tail
      refine ⟨?_, cur, mergeStep next rest, rfl, rfl⟩
      rw [heq]
      refine ⟨?_, ?_⟩
      · rw [hstart]; omega
      · rw [← heq]; exact hcanRest

/-- `mergeSorted` always produces a canonical (strictly sorted, disjoint,
    non-book-ended) interval list from any start-sorted input. -/
theorem mergeSorted_canonical {xs : List Interval} (h : SortedStart xs) :
    Canonical (mergeSorted xs) := by
  cases xs with
  | nil => trivial
  | cons a rest =>
    exact (mergeStep_canonical_and_head rest a (SortedStart.head_le h) h.tail).1

private theorem mem_mergeStep (x : Nat) :
    ∀ (rest : List Interval) (cur : Interval),
      (∀ iv ∈ rest, cur.start ≤ iv.start) →
      SortedStart rest →
      (memList x (mergeStep cur rest) ↔ cur.mem x ∨ memList x rest)
  | [], cur, _, _ => by
    simp [mergeStep, memList]
  | next :: rest, cur, hle, hsorted => by
    unfold mergeStep
    split
    · rename_i htouch
      let merged : Interval :=
        { start := cur.start
          end_ := max cur.end_ next.end_
          valid := Nat.lt_of_lt_of_le cur.valid (Nat.le_max_left _ _) }
      have hle' : ∀ iv ∈ rest, merged.start ≤ iv.start := fun iv hiv =>
        hle iv (List.mem_cons_of_mem next hiv)
      have hcur_le_next : cur.start ≤ next.start := hle next (List.mem_cons_self ..)
      have ih := mem_mergeStep x rest merged hle' hsorted.tail
      rw [ih]
      have hmerged_mem : merged.mem x ↔ cur.mem x ∨ next.mem x := by
        simp only [Interval.mem, merged]
        constructor
        · intro ⟨hs, he⟩
          by_cases hx : x < cur.end_
          · exact Or.inl ⟨hs, hx⟩
          · refine Or.inr ⟨by omega, ?_⟩
            have hmax : cur.end_ < next.end_ ∨ next.end_ ≤ cur.end_ := by omega
            omega
        · intro hdisj
          cases hdisj with
          | inl hc => exact ⟨hc.1, Nat.lt_of_lt_of_le hc.2 (Nat.le_max_left _ _)⟩
          | inr hn => exact ⟨Nat.le_trans hcur_le_next hn.1, Nat.lt_of_lt_of_le hn.2 (Nat.le_max_right _ _)⟩
      simp only [memList, List.mem_cons]
      constructor
      · intro h0
        cases h0 with
        | inl hm =>
          cases hmerged_mem.mp hm with
          | inl hc => exact Or.inl hc
          | inr hn => exact Or.inr ⟨next, Or.inl rfl, hn⟩
        | inr hr =>
          rcases hr with ⟨iv, hiv, hmx⟩
          exact Or.inr ⟨iv, Or.inr hiv, hmx⟩
      · intro h0
        cases h0 with
        | inl hc => exact Or.inl (hmerged_mem.mpr (Or.inl hc))
        | inr hr =>
          rcases hr with ⟨iv, hiv, hmx⟩
          cases hiv with
          | inl heq => subst heq; exact Or.inl (hmerged_mem.mpr (Or.inr hmx))
          | inr htail => exact Or.inr ⟨iv, htail, hmx⟩
    · rename_i hsep
      have hleNext : ∀ iv ∈ rest, next.start ≤ iv.start := SortedStart.head_le hsorted
      have ih := mem_mergeStep x rest next hleNext hsorted.tail
      simp only [memList, List.mem_cons] at ih ⊢
      constructor
      · rintro ⟨iv, rfl | htail, hmx⟩
        · exact Or.inl hmx
        · cases ih.mp ⟨iv, htail, hmx⟩ with
          | inl hn => exact Or.inr ⟨next, Or.inl rfl, hn⟩
          | inr hr =>
            rcases hr with ⟨j, hj, hmj⟩
            exact Or.inr ⟨j, Or.inr hj, hmj⟩
      · intro h0
        cases h0 with
        | inl hc => exact ⟨cur, Or.inl rfl, hc⟩
        | inr hr =>
          rcases hr with ⟨iv, rfl | htail, hmx⟩
          · obtain ⟨j, hj, hmj⟩ := ih.mpr (Or.inl hmx)
            exact ⟨j, Or.inr hj, hmj⟩
          · obtain ⟨j, hj, hmj⟩ := ih.mpr (Or.inr ⟨iv, htail, hmx⟩)
            exact ⟨j, Or.inr hj, hmj⟩

/-- `mergeSorted` preserves exact point-set membership for every coordinate `x`. -/
theorem mem_mergeSorted {xs : List Interval} (h : SortedStart xs) (x : Nat) :
    memList x (mergeSorted xs) ↔ memList x xs := by
  cases xs with
  | nil => simp [mergeSorted, memList]
  | cons a rest =>
    have hm := mem_mergeStep x rest a (SortedStart.head_le h) h.tail
    simpa [mergeSorted, memList] using hm

private theorem mergeStep_canonical_id :
    ∀ (rest : List Interval) (cur : Interval),
      Canonical (cur :: rest) → mergeStep cur rest = cur :: rest
  | [], cur, _ => rfl
  | next :: rest, cur, ⟨hlt, hrest⟩ => by
    unfold mergeStep
    have hnot : ¬ (next.start ≤ cur.end_) := by omega
    simp [hnot, mergeStep_canonical_id rest next hrest]

/-- `mergeSorted` is idempotent on canonical interval lists. -/
theorem mergeSorted_idempotent {xs : List Interval} (h : Canonical xs) :
    mergeSorted xs = xs := by
  cases xs with
  | nil => rfl
  | cons a rest => exact mergeStep_canonical_id rest a h

/-! ### Sweep-line Complement (`bed-complement`) -/

/-- Exact sweep-line complement `[cursor, L) \ union(xs)`, matching
    `crates/bed-complement/src/lib.rs`. -/
def complementSweep (cursor L : Nat) : List Interval → List Interval
  | [] =>
    if h : cursor < L then
      [{ start := cursor, end_ := L, valid := h }]
    else
      []
  | iv :: rest =>
    if h : cursor < iv.start then
      { start := cursor, end_ := iv.start, valid := h } :: complementSweep iv.end_ L rest
    else
      complementSweep iv.end_ L rest

/-- Genomic complement `[0, L) \ union(xs)` for a canonical list `xs` bounded by `L`. -/
def complementSorted (xs : List Interval) (L : Nat) : List Interval :=
  complementSweep 0 L xs

private theorem complementSweep_start_ge :
    ∀ (xs : List Interval) (cursor L : Nat),
      Canonical xs →
      (∀ iv ∈ xs, cursor ≤ iv.start) →
      ∀ g ∈ complementSweep cursor L xs, cursor ≤ g.start
  | [], cursor, L, _, _, g, hg => by
    unfold complementSweep at hg
    split at hg
    · simp only [List.mem_singleton] at hg
      subst hg
      exact Nat.le_refl _
    · cases hg
  | iv :: rest, cursor, L, hcan, hle, g, hg => by
    have hcur_iv : cursor ≤ iv.start := hle iv (List.mem_cons_self ..)
    have hiv_rest : ∀ j ∈ rest, iv.end_ ≤ j.start := fun j hj =>
      Nat.le_of_lt (Canonical.head_lt hcan j hj)
    unfold complementSweep at hg
    split at hg
    · cases List.mem_cons.mp hg with
      | inl heq =>
        subst heq
        exact Nat.le_refl _
      | inr htail =>
        have hge := complementSweep_start_ge rest iv.end_ L hcan.tail hiv_rest g htail
        have hv := iv.valid
        omega
    · have hge := complementSweep_start_ge rest iv.end_ L hcan.tail hiv_rest g hg
      have hv := iv.valid
      omega

private theorem complementSweep_canonical :
    ∀ (xs : List Interval) (cursor L : Nat),
      Canonical xs →
      (∀ iv ∈ xs, cursor ≤ iv.start) →
      Canonical (complementSweep cursor L xs)
  | [], cursor, L, _, _ => by
    unfold complementSweep
    split <;> trivial
  | iv :: rest, cursor, L, hcan, _ => by
    have hiv_rest : ∀ j ∈ rest, iv.end_ ≤ j.start := fun j hj =>
      Nat.le_of_lt (Canonical.head_lt hcan j hj)
    have ih := complementSweep_canonical rest iv.end_ L hcan.tail hiv_rest
    unfold complementSweep
    split
    · rename_i hlt
      cases heq : complementSweep iv.end_ L rest with
      | nil => trivial
      | cons g gs =>
        rw [heq] at ih
        refine ⟨?_, ih⟩
        have hg_mem : g ∈ complementSweep iv.end_ L rest := by
          rw [heq]; exact List.mem_cons_self ..
        have hge := complementSweep_start_ge rest iv.end_ L hcan.tail hiv_rest g hg_mem
        have hv := iv.valid
        dsimp only
        omega
    · exact ih

/-- `complementSorted` always produces a canonical (strictly sorted, disjoint,
    non-book-ended) interval list. -/
theorem complementSorted_canonical {xs : List Interval} {L : Nat}
    (hcan : Canonical xs) (_hbound : ∀ iv ∈ xs, iv.end_ ≤ L) :
    Canonical (complementSorted xs L) :=
  complementSweep_canonical xs 0 L hcan (fun _ _ => Nat.zero_le _)

private theorem mem_complementSweep (x : Nat) :
    ∀ (xs : List Interval) (cursor L : Nat),
      Canonical xs →
      (∀ iv ∈ xs, iv.end_ ≤ L) →
      (∀ iv ∈ xs, cursor ≤ iv.start) →
      (memList x (complementSweep cursor L xs) ↔ cursor ≤ x ∧ x < L ∧ ¬ memList x xs)
  | [], cursor, L, _, _, _ => by
    unfold complementSweep
    split
    · rename_i hlt
      simp only [memList, List.mem_singleton, exists_eq_left, Interval.mem,
        List.not_mem_nil, false_and, exists_false, not_false_eq_true, and_true]
    · rename_i hnlt
      simp only [memList, List.not_mem_nil, false_and, exists_false, not_false_eq_true,
        and_true, false_iff]
      omega
  | iv :: rest, cursor, L, hcan, hbound, hle => by
    have hcur_iv : cursor ≤ iv.start := hle iv (List.mem_cons_self ..)
    have hiv_bound : iv.end_ ≤ L := hbound iv (List.mem_cons_self ..)
    have hiv_valid : iv.start < iv.end_ := iv.valid
    have hiv_rest : ∀ j ∈ rest, iv.end_ ≤ j.start := fun j hj =>
      Nat.le_of_lt (Canonical.head_lt hcan j hj)
    have hbound_rest : ∀ j ∈ rest, j.end_ ≤ L := fun j hj =>
      hbound j (List.mem_cons_of_mem iv hj)
    have ih := mem_complementSweep x rest iv.end_ L hcan.tail hbound_rest hiv_rest
    unfold complementSweep
    split
    · rename_i hlt
      constructor
      · intro hmem
        rcases hmem with ⟨g, hg, hgx⟩
        cases List.mem_cons.mp hg with
        | inl heq =>
          subst heq
          rcases hgx with ⟨hcx, hxs⟩
          dsimp only at hcx hxs
          refine ⟨hcx, by omega, ?_⟩
          rintro ⟨j, hj, hjs, _⟩
          cases List.mem_cons.mp hj with
          | inl hj_eq => subst hj_eq; omega
          | inr hj_tail =>
            have := Canonical.head_lt hcan j hj_tail
            omega
        | inr htail =>
          obtain ⟨he_x, hxL, hnot_rest⟩ := ih.mp ⟨g, htail, hgx⟩
          refine ⟨by omega, hxL, ?_⟩
          rintro ⟨j, hj, hjm⟩
          cases List.mem_cons.mp hj with
          | inl hj_eq =>
            subst hj_eq
            exact absurd hjm.2 (by omega)
          | inr hj_tail =>
            exact hnot_rest ⟨j, hj_tail, hjm⟩
      · intro ⟨hcx, hxL, hnot_xs⟩
        by_cases hxs : x < iv.start
        · exact ⟨{ start := cursor, end_ := iv.start, valid := hlt },
            List.mem_cons_self .., ⟨hcx, hxs⟩⟩
        · have he_x : iv.end_ ≤ x := by
            by_cases hx_lt : x < iv.end_
            · exfalso
              exact hnot_xs ⟨iv, List.mem_cons_self .., ⟨by omega, hx_lt⟩⟩
            · omega
          have hnot_rest : ¬ memList x rest := fun ⟨j, hj, hjm⟩ =>
            hnot_xs ⟨j, List.mem_cons_of_mem iv hj, hjm⟩
          obtain ⟨g, hg, hgm⟩ := ih.mpr ⟨he_x, hxL, hnot_rest⟩
          exact ⟨g, List.mem_cons_of_mem _ hg, hgm⟩
    · rename_i hnlt
      rw [ih]
      constructor
      · intro ⟨he_x, hxL, hnot_rest⟩
        refine ⟨by omega, hxL, ?_⟩
        rintro ⟨j, hj, hjm⟩
        cases List.mem_cons.mp hj with
        | inl hj_eq => subst hj_eq; exact absurd hjm.2 (by omega)
        | inr hj_tail => exact hnot_rest ⟨j, hj_tail, hjm⟩
      · intro ⟨hcx, hxL, hnot_xs⟩
        have he_x : iv.end_ ≤ x := by
          by_cases hx_lt : x < iv.end_
          · exfalso
            exact hnot_xs ⟨iv, List.mem_cons_self .., ⟨by omega, hx_lt⟩⟩
          · omega
        have hnot_rest : ¬ memList x rest := fun ⟨j, hj, hjm⟩ =>
          hnot_xs ⟨j, List.mem_cons_of_mem iv hj, hjm⟩
        exact ⟨he_x, hxL, hnot_rest⟩

/-- Exact set-difference semantics of `complementSorted`:
    a coordinate `x` is covered iff `x < L` and `x` is not covered by `xs`. -/
theorem mem_complementSorted {xs : List Interval} {L : Nat}
    (hcan : Canonical xs) (hbound : ∀ iv ∈ xs, iv.end_ ≤ L) (x : Nat) :
    memList x (complementSorted xs L) ↔ x < L ∧ ¬ memList x xs := by
  have hm := mem_complementSweep x xs 0 L hcan hbound (fun _ _ => Nat.zero_le _)
  simpa [complementSorted] using hm

/-! ### Clamped Interval Slop (`bed-slop`) -/

/-- Exact clamped interval extension matching `crates/bed-slop/src/lib.rs`:
    `start' = start - left` (saturating at `0`),
    `end' = min (end_ + right) L`, requiring `iv.end_ ≤ L`. -/
def slopInterval (iv : Interval) (left right L : Nat) (h : iv.end_ ≤ L) : Interval where
  start := iv.start - left
  end_ := min (iv.end_ + right) L
  valid := by
    have hsub : iv.start - left ≤ iv.start := Nat.sub_le _ _
    have hval : iv.start < iv.end_ := iv.valid
    have hmin : iv.end_ ≤ min (iv.end_ + right) L :=
      Nat.le_min.mpr ⟨Nat.le_add_right _ _, h⟩
    omega

/-- `slopInterval` never exceeds the chromosome bound `L` (and preserves
    `start < end_` by construction of `Interval`). -/
theorem slopInterval_bounds (iv : Interval) (left right L : Nat) (h : iv.end_ ≤ L) :
    (slopInterval iv left right L h).end_ ≤ L :=
  Nat.min_le_right _ _

/-- `slopInterval` is monotonic: every base in `iv` remains covered after slopping. -/
theorem slopInterval_contains (iv : Interval) (left right L : Nat) (h : iv.end_ ≤ L) (x : Nat) :
    iv.mem x → (slopInterval iv left right L h).mem x := by
  intro ⟨hs, he⟩
  refine ⟨Nat.le_trans (Nat.sub_le _ _) hs, ?_⟩
  have hmin : iv.end_ ≤ min (iv.end_ + right) L :=
    Nat.le_min.mpr ⟨Nat.le_add_right _ _, h⟩
  exact Nat.lt_of_lt_of_le he hmin

/-! ### Pairwise Interval Intersection (`bed-intersect`, `vcf-bed-intersect`) -/

/-- Exact half-open intersection of two intervals `[a.start, a.end_) ∩ [b.start, b.end_)`. -/
def intervalIntersect (a b : Interval) : Option Interval :=
  if h : max a.start b.start < min a.end_ b.end_ then
    some { start := max a.start b.start, end_ := min a.end_ b.end_, valid := h }
  else
    none

/-- Point membership in an optional interval. -/
def memOption (x : Nat) : Option Interval → Prop
  | none => False
  | some iv => iv.mem x

/-- Exact set-intersection semantics: `x` lies in `intervalIntersect a b` iff
    `x` lies in both `a` and `b`. -/
theorem mem_intervalIntersect (a b : Interval) (x : Nat) :
    memOption x (intervalIntersect a b) ↔ a.mem x ∧ b.mem x := by
  unfold intervalIntersect
  by_cases h : max a.start b.start < min a.end_ b.end_
  · simp only [h, ↓reduceDIte, memOption, Interval.mem]
    omega
  · simp only [h, ↓reduceDIte, memOption, Interval.mem]
    constructor
    · intro hf; exact False.elim hf
    · intro ⟨⟨_, _⟩, ⟨_, _⟩⟩; omega

/-- Symmetry of interval intersection: `intervalIntersect a b = intervalIntersect b a`. -/
theorem intervalIntersect_comm (a b : Interval) :
    intervalIntersect a b = intervalIntersect b a := by
  unfold intervalIntersect
  have hmax : max a.start b.start = max b.start a.start := by omega
  have hmin : min a.end_ b.end_ = min b.end_ a.end_ := by omega
  simp only [hmax, hmin]

/-- Idempotence of interval intersection: `intervalIntersect a a = some a`. -/
theorem intervalIntersect_idem (a : Interval) :
    intervalIntersect a a = some a := by
  unfold intervalIntersect
  have hmax : max a.start a.start = a.start := Nat.max_self a.start
  have hmin : min a.end_ a.end_ = a.end_ := Nat.min_self a.end_
  have hv : max a.start a.start < min a.end_ a.end_ := by
    rw [hmax, hmin]
    exact a.valid
  simp only [hv, ↓reduceDIte]
  cases a
  simp [hmax, hmin]

/-! ### Merged Coverage Measure (`bed-stats`) -/

/-- Exact length of a single half-open interval (`end_ - start`). -/
def Interval.len (iv : Interval) : Nat := iv.end_ - iv.start

/-- Total summed base span of a list of half-open intervals. -/
def totalLen : List Interval → Nat
  | [] => 0
  | iv :: rest => iv.len + totalLen rest

private theorem totalLen_mergeStep_le (rest : List Interval) (cur : Interval) :
    totalLen (mergeStep cur rest) ≤ cur.len + totalLen rest := by
  induction rest generalizing cur with
  | nil => simp [mergeStep, totalLen]
  | cons next rest ih =>
    unfold mergeStep
    split
    · rename_i htouch
      have hsub := ih {
        start := cur.start
        end_ := max cur.end_ next.end_
        valid := Nat.lt_of_lt_of_le cur.valid (Nat.le_max_left _ _)
      }
      simp only [totalLen, Interval.len] at hsub ⊢
      have hc : cur.start < cur.end_ := cur.valid
      have hn : next.start < next.end_ := next.valid
      omega
    · simp only [totalLen]
      have hsub := ih next
      omega

/-- Subadditivity of merged coverage (`bed-stats`): merged union bases never
    exceed the raw sum of input interval lengths. -/
theorem totalLen_mergeSorted_le (xs : List Interval) :
    totalLen (mergeSorted xs) ≤ totalLen xs := by
  cases xs with
  | nil => simp [mergeSorted, totalLen]
  | cons a rest =>
    simpa [mergeSorted, totalLen] using totalLen_mergeStep_le rest a

/-- On canonical (disjoint, non-overlapping) intervals, merged coverage equals
    the exact sum of individual interval lengths (`bed-stats`). -/
theorem totalLen_mergeSorted_canonical {xs : List Interval} (hcan : Canonical xs) :
    totalLen (mergeSorted xs) = totalLen xs := by
  rw [mergeSorted_idempotent hcan]

/-! ### Fixed-Width Contig Tiling (`bed-windows`) -/

/-- Recursive non-overlapping fixed-width window generator (`step = w > 0`)
    over `[cursor, L)`, matching `crates/bed-windows/src/lib.rs` with `step = window`. -/
def tileWindowsAux (cursor L w : Nat) (hw : 0 < w) : List Interval :=
  if h : cursor < L then
    let end_ := min (cursor + w) L
    let iv : Interval := { start := cursor, end_ := end_, valid := by omega }
    iv :: tileWindowsAux end_ L w hw
  else
    []
termination_by L - cursor
decreasing_by
  omega

/-- Non-overlapping fixed-width tiling of `[0, L)` into windows of width `w > 0`. -/
def tileWindows (L w : Nat) (hw : 0 < w) : List Interval :=
  tileWindowsAux 0 L w hw

/-- Pairwise non-overlapping adjacent intervals (`a.end_ ≤ b.start` — allows
    exact book-ended partition edges `a.end_ = b.start`). -/
def NonOverlapping : List Interval → Prop
  | [] => True
  | [_] => True
  | a :: b :: rest => a.end_ ≤ b.start ∧ NonOverlapping (b :: rest)

private theorem mem_tileWindowsAux (cursor L w : Nat) (hw : 0 < w) (x : Nat) :
    memList x (tileWindowsAux cursor L w hw) ↔ cursor ≤ x ∧ x < L := by
  unfold tileWindowsAux
  split
  · rename_i hlt
    have ih := mem_tileWindowsAux (min (cursor + w) L) L w hw x
    constructor
    · intro hmem
      rcases hmem with ⟨iv, hiv, hix⟩
      cases List.mem_cons.mp hiv with
      | inl heq =>
        subst heq
        rcases hix with ⟨hs, he⟩
        dsimp only at hs he
        omega
      | inr htail =>
        have ⟨hlo, hhi⟩ := ih.mp ⟨iv, htail, hix⟩
        omega
    · intro ⟨hcx, hxL⟩
      by_cases hx_in : x < min (cursor + w) L
      · exact ⟨{ start := cursor, end_ := min (cursor + w) L, valid := by omega },
          List.mem_cons_self .., ⟨hcx, hx_in⟩⟩
      · have ⟨iv, hiv, hix⟩ := ih.mpr ⟨by omega, hxL⟩
        exact ⟨iv, List.mem_cons_of_mem _ hiv, hix⟩
  · rename_i hnlt
    constructor
    · intro ⟨_, hiv, _⟩; cases hiv
    · intro ⟨hcx, hxL⟩; omega
termination_by L - cursor
decreasing_by
  omega

/-- Exact gap-free coverage of `bed-windows` tiling (`step = window`): a coordinate
    `x` is covered by `tileWindows L w hw` iff `x < L`. -/
theorem mem_tileWindows (L w : Nat) (hw : 0 < w) (x : Nat) :
    memList x (tileWindows L w hw) ↔ x < L := by
  have hm := mem_tileWindowsAux 0 L w hw x
  simpa [tileWindows] using hm

private theorem tileWindowsAux_nonOverlapping (cursor L w : Nat) (hw : 0 < w) :
    NonOverlapping (tileWindowsAux cursor L w hw) ∧
      ∀ iv ∈ tileWindowsAux cursor L w hw, cursor ≤ iv.start := by
  unfold tileWindowsAux
  split
  · rename_i hlt
    have ⟨hno, hge⟩ := tileWindowsAux_nonOverlapping (min (cursor + w) L) L w hw
    dsimp only
    refine ⟨?_, ?_⟩
    · cases htail : tileWindowsAux (min (cursor + w) L) L w hw with
      | nil => trivial
      | cons b rest =>
        simp only [NonOverlapping]
        refine ⟨?_, ?_⟩
        · exact hge b (by rw [htail]; exact List.mem_cons_self ..)
        · rw [htail] at hno
          exact hno
    · intro iv hiv
      cases List.mem_cons.mp hiv with
      | inl heq => subst heq; exact Nat.le_refl _
      | inr htail =>
        have h := hge iv htail
        omega
  · exact ⟨trivial, fun _ h => by cases h⟩
termination_by L - cursor
decreasing_by
  omega

/-- Non-overlapping partition guarantee of `bed-windows` (`step = window`): no
    two emitted windows overlap. -/
theorem tileWindows_nonOverlapping (L w : Nat) (hw : 0 < w) :
    NonOverlapping (tileWindows L w hw) :=
  (tileWindowsAux_nonOverlapping 0 L w hw).1

/-! ### 1-Based Closed GFF3/GTF to 0-Based Half-Open BED Bijection (`gff-to-bed`) -/

/-- A valid 1-based closed GFF3/GTF coordinate interval `[start1, end1]` (`1 ≤ start1 ≤ end1`). -/
structure GffInterval where
  start1 : Nat
  end1 : Nat
  pos : 1 ≤ start1
  ordered : start1 ≤ end1
deriving DecidableEq, Repr

/-- Exact coordinate projection from 1-based closed GFF3/GTF to 0-based half-open BED
    (`bedStart = start1 - 1`, `bedEnd = end1`), matching `crates/gff-to-bed/src/lib.rs`. -/
def gffToBed (g : GffInterval) : Interval where
  start := g.start1 - 1
  end_ := g.end1
  valid := by have := g.pos; have := g.ordered; omega

/-- Inverse projection from 0-based half-open BED `[start, end_)` back to 1-based
    closed GFF `[start + 1, end_]`. -/
def bedToGff (b : Interval) : GffInterval where
  start1 := b.start + 1
  end1 := b.end_
  pos := by omega
  ordered := b.valid

/-- Exact bijection and length preservation between 1-based closed GFF3/GTF
    intervals and 0-based half-open BED intervals (`gff-to-bed`). -/
theorem gff_bed_bijection (g : GffInterval) (b : Interval) :
    bedToGff (gffToBed g) = g ∧
    gffToBed (bedToGff b) = b ∧
    (gffToBed g).len = g.end1 - g.start1 + 1 := by
  refine ⟨?_, ?_, ?_⟩
  · cases g with
    | mk s e hp ho =>
      simp only [bedToGff, gffToBed, GffInterval.mk.injEq]
      exact ⟨by omega, trivial⟩
  · cases b with
    | mk s e hv =>
      simp only [gffToBed, bedToGff, Interval.mk.injEq]
      exact ⟨by omega, trivial⟩
  · simp only [gffToBed, Interval.len]
    have := g.pos
    have := g.ordered
    omega

/-! ### Interval Score Aggregation (`bed-map`) -/

/-- Exact integer sum of per-record scores across overlapping B intervals (`bed-map`). -/
def sumScores : List Nat → Nat
  | [] => 0
  | s :: rest => s + sumScores rest

/-- Additive score aggregation commutes with concatenation (`moonwater.bed-map`):
    splitting overlapping B records into two partitions yields the exact same
    summed score, counting each overlapping record exactly once. -/
theorem bedMap_sum_append (xs ys : List Nat) :
    sumScores (xs ++ ys) = sumScores xs + sumScores ys := by
  induction xs with
  | nil => simp [sumScores]
  | cons x rest ih =>
    simp [sumScores, ih, Nat.add_assoc]

/-- Exact aggregate bounds (`moonwater.bed-map`): if every overlapping score lies in
    `[lo, hi]`, then `sumScores xs` lies in `[xs.length * lo, xs.length * hi]`. -/
theorem bedMap_agg_bounds (xs : List Nat) (lo hi : Nat)
    (hbounds : ∀ s ∈ xs, lo ≤ s ∧ s ≤ hi) :
    xs.length * lo ≤ sumScores xs ∧ sumScores xs ≤ xs.length * hi := by
  induction xs with
  | nil => simp [sumScores]
  | cons x rest ih =>
    have hx := hbounds x (List.mem_cons_self ..)
    have hrest := ih (fun s hs => hbounds s (List.mem_cons_of_mem x hs))
    simp only [sumScores, List.length_cons, Nat.add_mul, Nat.one_mul]
    omega

/-! ### Interval Nucleotide Base-Count Conservation (`bed-nuc`) -/

/-- DNA nucleotide class for `moonwater.bed-nuc` base composition counting. -/
inductive NucClass where
  | A | C | G | T | N | Other
deriving DecidableEq, Repr

/-- Count occurrences of a specific nucleotide class in a slice. -/
def countNuc (c : NucClass) (xs : List NucClass) : Nat :=
  (xs.filter (fun b => b == c)).length

/-- Exact base-count conservation (`moonwater.bed-nuc`): across every genomic
    interval slice, `A + C + G + T + N + Other = length` and `G + C ≤ length`. -/
theorem bedNuc_base_conservation (xs : List NucClass) :
    countNuc .A xs + countNuc .C xs + countNuc .G xs +
      countNuc .T xs + countNuc .N xs + countNuc .Other xs = xs.length ∧
    countNuc .G xs + countNuc .C xs ≤ xs.length := by
  induction xs with
  | nil => simp [countNuc]
  | cons b rest ih =>
    rcases ih with ⟨hsum, hgc⟩
    cases b <;> simp [countNuc] at hsum hgc ⊢ <;> omega

/-! ### Chain Liftover Reverse-Strand Involution & MinMatch Monotonicity (`bed-liftover`) -/

/-- Reverse-strand UCSC chain coordinate inversion `[s, e) ↦ [qSize - e, qSize - s)`
    matching `crates/bed-liftover/src/lib.rs`. -/
def revCoordInterval (qSize : Nat) (iv : Interval) (hbound : iv.end_ ≤ qSize) : Interval where
  start := qSize - iv.end_
  end_ := qSize - iv.start
  valid := by have := iv.valid; omega

/-- Reverse-strand liftover coordinate projection is an exact length-preserving
    involution (`moonwater.bed-liftover`). -/
theorem liftover_revCoord_involutive (qSize : Nat) (iv : Interval) (hbound : iv.end_ ≤ qSize) :
    let rev := revCoordInterval qSize iv hbound
    have hrev : rev.end_ ≤ qSize := by simp [rev, revCoordInterval]
    revCoordInterval qSize rev hrev = iv ∧ rev.len = iv.len := by
  intro rev hrev
  constructor
  · cases iv with
    | mk s e hv =>
      simp only at hbound
      simp only [rev, revCoordInterval, Interval.mk.injEq]
      exact ⟨by omega, by omega⟩
  · simp only [rev, revCoordInterval, Interval.len]
    have := iv.valid
    omega

/-- Exact integer `minMatch` acceptance predicate (`matched * den ≥ len * num`). -/
def minMatchPasses (matched len num den : Nat) : Prop :=
  0 < matched ∧ 0 < len ∧ len * num ≤ matched * den

/-- Monotonicity of `minMatch` (`moonwater.bed-liftover`): increasing matched
    bases never turns a passing liftover alignment into an unmapped interval. -/
theorem liftover_minMatch_mono {m1 m2 len num den : Nat}
    (hle : m1 ≤ m2) (hpass : minMatchPasses m1 len num den) :
    minMatchPasses m2 len num den := by
  rcases hpass with ⟨hm1, hlen, hmul⟩
  refine ⟨by omega, hlen, Nat.le_trans hmul (Nat.mul_le_mul_right den hle)⟩

/-! ### Algorithm R Reservoir Subsampling (`bed-sample`) -/

/-- Replace element at 0-based index `j` (no-op if `j ≥ length`), preserving list length. -/
def replaceAt {α : Type} : List α → Nat → α → List α
  | [], _, _ => []
  | _ :: rest, 0, val => val :: rest
  | x :: rest, j + 1, val => x :: replaceAt rest j val

private theorem length_replaceAt {α : Type} :
    ∀ (xs : List α) (j : Nat) (val : α), (replaceAt xs j val).length = xs.length
  | [], _, _ => rfl
  | _ :: _, 0, _ => rfl
  | _ :: rest, j + 1, val => by
    simp [replaceAt, length_replaceAt rest j val]

private theorem mem_replaceAt {α : Type} :
    ∀ {xs : List α} {j : Nat} {val p : α}, p ∈ replaceAt xs j val → p = val ∨ p ∈ xs
  | [], _, _, _, h => by cases h
  | x :: rest, 0, val, p, h => by
    cases List.mem_cons.mp h with
    | inl heq => exact Or.inl heq
    | inr ht => exact Or.inr (List.mem_cons_of_mem x ht)
  | x :: rest, j + 1, val, p, h => by
    cases List.mem_cons.mp h with
    | inl heq => exact Or.inr (heq ▸ List.mem_cons_self ..)
    | inr ht =>
      cases mem_replaceAt ht with
      | inl heq => exact Or.inl heq
      | inr hmr => exact Or.inr (List.mem_cons_of_mem x hmr)

private theorem pairwise_ne_replaceAt_lt {α : Type} {xs : List (Nat × α)} {j : Nat} {idx : Nat}
    {item : α} (hfresh : ∀ p ∈ xs, p.1 < idx) (hdist : (xs.map Prod.fst).Pairwise (· ≠ ·)) :
    ((replaceAt xs j (idx, item)).map Prod.fst).Pairwise (· ≠ ·) := by
  induction xs generalizing j with
  | nil => simp [replaceAt]
  | cons x rest ih =>
    have hfresh_rest : ∀ p ∈ rest, p.1 < idx := fun p hp => hfresh p (List.mem_cons_of_mem x hp)
    simp only [List.map_cons, List.pairwise_cons] at hdist
    cases j with
    | zero =>
      simp only [replaceAt, List.map_cons, List.pairwise_cons]
      refine ⟨?_, hdist.2⟩
      intro a ha
      obtain ⟨p, hp, rfl⟩ := List.mem_map.mp ha
      have hlt := hfresh_rest p hp
      omega
    | succ j' =>
      simp only [replaceAt, List.map_cons, List.pairwise_cons]
      refine ⟨?_, ih hfresh_rest hdist.2⟩
      intro a ha
      obtain ⟨p, hp, rfl⟩ := List.mem_map.mp ha
      cases mem_replaceAt hp with
      | inl heq =>
        subst heq
        have hxlt := hfresh x (List.mem_cons_self ..)
        omega
      | inr hmr =>
        exact hdist.1 p.1 (List.mem_map_of_mem hmr)

private theorem pairwise_ne_append_fresh {α : Type} {xs : List (Nat × α)} {idx : Nat}
    {item : α} (hfresh : ∀ p ∈ xs, p.1 < idx) (hdist : (xs.map Prod.fst).Pairwise (· ≠ ·)) :
    ((xs ++ [(idx, item)]).map Prod.fst).Pairwise (· ≠ ·) := by
  rw [List.map_append, List.map_singleton, List.pairwise_append]
  refine ⟨hdist, List.pairwise_singleton _ _, ?_⟩
  intro a ha b hb
  simp only [List.mem_singleton] at hb
  subst hb
  obtain ⟨p, hp, rfl⟩ := List.mem_map.mp ha
  have hlt := hfresh p hp
  omega

/-- Single Algorithm R observation step matching `ReservoirSampler::observe_line`
    in `crates/bed-sample/src/lib.rs`. -/
def reservoirStep {α : Type} (k idx : Nat) (item : α) (j : Nat)
    (res : List (Nat × α)) : List (Nat × α) :=
  if k == 0 then
    []
  else if idx < k then
    res ++ [(idx, item)]
  else if j < k then
    replaceAt res j (idx, item)
  else
    res

/-- Stateful Algorithm R reservoir scan over remaining input items starting at `idx`. -/
def reservoirLoop {α : Type} (k idx : Nat) (rng : Nat → Nat)
    (res : List (Nat × α)) : List α → List (Nat × α)
  | [] => res
  | item :: rest =>
    reservoirLoop k (idx + 1) rng (reservoirStep k idx item (rng idx) res) rest

/-- Exact Algorithm R reservoir sampling (`moonwater.bed-sample`). -/
def reservoirSample {α : Type} (k : Nat) (rng : Nat → Nat) (xs : List α) : List (Nat × α) :=
  reservoirLoop k 0 rng [] xs

private theorem reservoirLoop_invariants {α : Type} (k : Nat) (rng : Nat → Nat) (full : List α) :
    ∀ (rest : List α) (idx : Nat) (res : List (Nat × α)),
      idx + rest.length = full.length →
      (∀ t, (ht : t < rest.length) → full[idx + t]? = some rest[t]) →
      res.length = min k idx →
      (∀ p ∈ res, p.1 < idx ∧ full[p.1]? = some p.2) →
      (res.map Prod.fst).Pairwise (· ≠ ·) →
      let out := reservoirLoop k idx rng res rest
      out.length = min k full.length ∧
        (∀ p ∈ out, p.1 < full.length ∧ full[p.1]? = some p.2) ∧
        (out.map Prod.fst).Pairwise (· ≠ ·)
  | [], idx, res, hlen, _, hres_len, hres_mem, hres_dist => by
    simp only [List.length_nil, Nat.add_zero] at hlen
    subst hlen
    exact ⟨hres_len, hres_mem, hres_dist⟩
  | item :: rest, idx, res, hlen, halign, hres_len, hres_mem, hres_dist => by
    have hidx_item : full[idx]? = some item := by
      have h0 := halign 0 (by simp)
      simpa using h0
    have hlen' : (idx + 1) + rest.length = full.length := by
      simp only [List.length_cons] at hlen
      omega
    have halign' : ∀ t, (ht : t < rest.length) → full[(idx + 1) + t]? = some rest[t] := by
      intro t ht
      have h1 := halign (t + 1) (by simp only [List.length_cons]; omega)
      have hidx_eq : idx + (t + 1) = (idx + 1) + t := by omega
      rw [hidx_eq] at h1
      simpa using h1
    let res' := reservoirStep k idx item (rng idx) res
    have hfresh : ∀ p ∈ res, p.1 < idx := fun p hp => (hres_mem p hp).1
    have hres'_len : res'.length = min k (idx + 1) := by
      simp only [res', reservoirStep]
      by_cases hk0 : k = 0
      · simp [hk0]
      · have hbeq : (k == 0) = false := beq_false_of_ne hk0
        simp only [hbeq, Bool.false_eq_true, ↓reduceIte]
        by_cases hilt : idx < k
        · simp only [hilt, ↓reduceIte, List.length_append, List.length_singleton, hres_len]
          omega
        · simp only [hilt, ↓reduceIte]
          by_cases hjlt : rng idx < k
          · simp only [hjlt, ↓reduceIte, length_replaceAt, hres_len]
            omega
          · simp only [hjlt, ↓reduceIte, hres_len]
            omega
    have hres'_mem : ∀ p ∈ res', p.1 < idx + 1 ∧ full[p.1]? = some p.2 := by
      intro p hp
      simp only [res', reservoirStep] at hp
      by_cases hk0 : k = 0
      · simp [hk0] at hp
      · have hbeq : (k == 0) = false := beq_false_of_ne hk0
        simp only [hbeq, Bool.false_eq_true, ↓reduceIte] at hp
        by_cases hilt : idx < k
        · simp only [hilt, ↓reduceIte, List.mem_append, List.mem_singleton] at hp
          cases hp with
          | inl hold =>
            have ho := hres_mem p hold
            exact ⟨by omega, ho.2⟩
          | inr hnew =>
            subst hnew
            exact ⟨by omega, hidx_item⟩
        · simp only [hilt, ↓reduceIte] at hp
          by_cases hjlt : rng idx < k
          · simp only [hjlt, ↓reduceIte] at hp
            cases mem_replaceAt hp with
            | inl hnew =>
              subst hnew
              exact ⟨by omega, hidx_item⟩
            | inr hold =>
              have ho := hres_mem p hold
              exact ⟨by omega, ho.2⟩
          · simp only [hjlt, ↓reduceIte] at hp
            have ho := hres_mem p hp
            exact ⟨by omega, ho.2⟩
    have hres'_dist : (res'.map Prod.fst).Pairwise (· ≠ ·) := by
      simp only [res', reservoirStep]
      by_cases hk0 : k = 0
      · simp [hk0]
      · have hbeq : (k == 0) = false := beq_false_of_ne hk0
        simp only [hbeq, Bool.false_eq_true, ↓reduceIte]
        by_cases hilt : idx < k
        · simp only [hilt, ↓reduceIte]
          exact pairwise_ne_append_fresh hfresh hres_dist
        · simp only [hilt, ↓reduceIte]
          by_cases hjlt : rng idx < k
          · simp only [hjlt, ↓reduceIte]
            exact pairwise_ne_replaceAt_lt hfresh hres_dist
          · simp only [hjlt, ↓reduceIte]
            exact hres_dist
    exact reservoirLoop_invariants k rng full rest (idx + 1) res'
      hlen' halign' hres'_len hres'_mem hres'_dist

/-- Algorithm R reservoir sampling invariants (`moonwater.bed-sample`): for every
    requested sample size `k`, every bounded PRNG schedule `rng`, and every input
    interval stream `xs`, the emitted reservoir has exact cardinality
    `min k xs.length`, maps every entry to its exact source record index in `xs`,
    and never emits duplicate input record indices. -/
theorem bedSample_reservoir_invariants (k : Nat) (rng : Nat → Nat)
    (_hrng : ∀ i, rng i ≤ i) (xs : List Interval) :
    let out := reservoirSample k rng xs
    out.length = min k xs.length ∧
      (∀ p ∈ out, p.1 < xs.length ∧ xs[p.1]? = some p.2) ∧
      (out.map Prod.fst).Pairwise (· ≠ ·) :=
  reservoirLoop_invariants k rng xs xs 0 [] (by simp)
    (fun t ht => by simp [List.getElem?_eq_getElem ht])
    (by simp) (fun _ h => by cases h) (by simp)

/-! ### Half-Open Interval Subtraction `A \ B` (`bed-subtract`, ADR-0033) -/

/-- Sweep-line subtraction of a canonical disjoint mask list `bs` from the active
    half-open remainder `[cur, aEnd)`, matching `crates/bed-subtract/src/lib.rs`. -/
def subtractLoop (cur aEnd : Nat) (h : cur < aEnd) : List Interval → List Interval
  | [] => [{ start := cur, end_ := aEnd, valid := h }]
  | b :: rest =>
    if _hbefore : b.end_ ≤ cur then
      subtractLoop cur aEnd h rest
    else if _hafter : aEnd ≤ b.start then
      [{ start := cur, end_ := aEnd, valid := h }]
    else
      let left : List Interval :=
        if hlt : cur < b.start then
          [{ start := cur, end_ := b.start, valid := hlt }]
        else
          []
      let right : List Interval :=
        if hrt : b.end_ < aEnd then
          subtractLoop b.end_ aEnd hrt rest
        else
          []
      left ++ right

/-- Exact half-open interval subtraction `a \ bs` (`moonwater.bed-subtract`). -/
def subtractSorted (a : Interval) (bs : List Interval) : List Interval :=
  subtractLoop a.start a.end_ a.valid bs

private theorem subtractLoop_canonical_and_bounds :
    ∀ (bs : List Interval) (cur aEnd : Nat) (h : cur < aEnd),
      Canonical bs →
      Canonical (subtractLoop cur aEnd h bs) ∧
        ∀ iv ∈ subtractLoop cur aEnd h bs, cur ≤ iv.start ∧ iv.end_ ≤ aEnd
  | [], cur, aEnd, h, _ => by
    refine ⟨trivial, ?_⟩
    intro iv hiv
    simp [subtractLoop] at hiv
    subst hiv
    exact ⟨Nat.le_refl _, Nat.le_refl _⟩
  | b :: rest, cur, aEnd, h, hcan => by
    unfold subtractLoop
    split
    · exact subtractLoop_canonical_and_bounds rest cur aEnd h hcan.tail
    · split
      · refine ⟨trivial, ?_⟩
        intro iv hiv
        simp at hiv
        subst hiv
        exact ⟨Nat.le_refl _, Nat.le_refl _⟩
      · rename_i hnot_before hnot_after
        by_cases hlt : cur < b.start <;> by_cases hrt : b.end_ < aEnd
        · simp only [hlt, hrt, dite_true, List.singleton_append]
          obtain ⟨hcanR, hboundsR⟩ := subtractLoop_canonical_and_bounds rest b.end_ aEnd hrt hcan.tail
          have hleft_can : Canonical ({ start := cur, end_ := b.start, valid := hlt } :: subtractLoop b.end_ aEnd hrt rest) := by
            cases hsub : subtractLoop b.end_ aEnd hrt rest with
            | nil => trivial
            | cons r rs =>
              have hrb := hboundsR r (by rw [hsub]; exact List.mem_cons_self ..)
              have hb := b.valid
              refine ⟨by dsimp; omega, ?_⟩
              rw [← hsub]; exact hcanR
          refine ⟨hleft_can, ?_⟩
          intro iv hiv
          cases List.mem_cons.mp hiv with
          | inl heq => subst heq; dsimp; exact ⟨Nat.le_refl _, by omega⟩
          | inr htail =>
            have hb := hboundsR iv htail
            exact ⟨by omega, hb.2⟩
        · simp only [hlt, hrt, dite_true, dite_false, List.append_nil]
          refine ⟨trivial, ?_⟩
          intro iv hiv
          simp at hiv
          subst hiv
          dsimp
          exact ⟨Nat.le_refl _, by omega⟩
        · simp only [hlt, hrt, dite_false, dite_true, List.nil_append]
          obtain ⟨hcanR, hboundsR⟩ := subtractLoop_canonical_and_bounds rest b.end_ aEnd hrt hcan.tail
          refine ⟨hcanR, ?_⟩
          intro iv hiv
          have hb := hboundsR iv hiv
          exact ⟨by omega, hb.2⟩
        · simp only [hlt, hrt, dite_false, List.append_nil]
          exact ⟨trivial, fun _ hiv => by cases hiv⟩

/-- `subtractSorted` always produces a `Canonical` (strictly sorted, pairwise
    disjoint, non-book-ended) fragment list from any canonical mask list `bs`
    (`moonwater.bed-subtract`). -/
theorem subtractSorted_canonical (a : Interval) {bs : List Interval} (hcan : Canonical bs) :
    Canonical (subtractSorted a bs) :=
  (subtractLoop_canonical_and_bounds bs a.start a.end_ a.valid hcan).1

private theorem mem_subtractLoop (x : Nat) :
    ∀ (bs : List Interval) (cur aEnd : Nat) (h : cur < aEnd),
      Canonical bs →
      (memList x (subtractLoop cur aEnd h bs) ↔ (cur ≤ x ∧ x < aEnd) ∧ ¬ memList x bs)
  | [], cur, aEnd, h, _ => by
    simp [subtractLoop, memList, Interval.mem]
  | b :: rest, cur, aEnd, h, hcan => by
    unfold subtractLoop
    split
    · rename_i hbefore
      have ih := mem_subtractLoop x rest cur aEnd h hcan.tail
      rw [ih]
      constructor
      · intro ⟨hcx, hnot_rest⟩
        refine ⟨hcx, ?_⟩
        intro ⟨iv, hiv, hmx⟩
        cases List.mem_cons.mp hiv with
        | inl heq => subst heq; simp only [Interval.mem] at hmx; omega
        | inr htail => exact hnot_rest ⟨iv, htail, hmx⟩
      · intro ⟨hcx, hnot_all⟩
        refine ⟨hcx, ?_⟩
        intro ⟨iv, hiv, hmx⟩
        exact hnot_all ⟨iv, List.mem_cons_of_mem b hiv, hmx⟩
    · split
      · rename_i _hnot_before hafter
        simp only [memList, List.mem_singleton, exists_eq_left, Interval.mem]
        constructor
        · intro hcx
          refine ⟨hcx, ?_⟩
          intro ⟨iv, hiv, hmx⟩
          cases List.mem_cons.mp hiv with
          | inl heq => subst heq; omega
          | inr htail =>
            have hlt := Canonical.head_lt hcan iv htail
            have hb := b.valid
            omega
        · intro ⟨hcx, _⟩
          exact hcx
      · rename_i hnot_before hnot_after
        have hmem_head : b.mem x ↔ b.start ≤ x ∧ x < b.end_ := Iff.rfl
        have hrest_gt : ∀ iv ∈ rest, b.end_ < iv.start := Canonical.head_lt hcan
        by_cases hlt : cur < b.start <;> by_cases hrt : b.end_ < aEnd
        · simp only [hlt, hrt, dite_true, List.singleton_append]
          have ih := mem_subtractLoop x rest b.end_ aEnd hrt hcan.tail
          simp only [memList, List.mem_cons] at ih ⊢
          constructor
          · intro ⟨iv, hiv, hmx⟩
            cases hiv with
            | inl heq =>
              subst heq
              simp only [Interval.mem] at hmx
              refine ⟨⟨hmx.1, by omega⟩, ?_⟩
              intro ⟨m, hm, hmxm⟩
              cases hm with
              | inl heqm => subst heqm; simp only [Interval.mem] at hmxm; omega
              | inr htailm =>
                have hgt := hrest_gt m htailm
                have hb := b.valid
                simp only [Interval.mem] at hmxm
                omega
            | inr htail =>
              have ⟨⟨hbx, hax⟩, hnot_rest⟩ := ih.mp ⟨iv, htail, hmx⟩
              refine ⟨⟨by omega, hax⟩, ?_⟩
              intro ⟨m, hm, hmxm⟩
              cases hm with
              | inl heqm => subst heqm; simp only [Interval.mem] at hmxm; omega
              | inr htailm => exact hnot_rest ⟨m, htailm, hmxm⟩
          · intro ⟨⟨hcx, hax⟩, hnot_all⟩
            have hnot_b : ¬ (b.start ≤ x ∧ x < b.end_) := fun hb =>
              hnot_all ⟨b, Or.inl rfl, hb⟩
            by_cases hxb : x < b.start
            · exact ⟨{ start := cur, end_ := b.start, valid := hlt }, Or.inl rfl, ⟨hcx, hxb⟩⟩
            · have hxge : b.end_ ≤ x := by omega
              have hnot_rest : ¬ ∃ iv ∈ rest, iv.mem x := fun ⟨iv, hiv, hmx⟩ =>
                hnot_all ⟨iv, Or.inr hiv, hmx⟩
              obtain ⟨iv, hiv, hmx⟩ := ih.mpr ⟨⟨hxge, hax⟩, hnot_rest⟩
              exact ⟨iv, Or.inr hiv, hmx⟩
        · simp only [hlt, hrt, dite_true, dite_false, List.append_nil, memList, List.mem_singleton, exists_eq_left, Interval.mem]
          constructor
          · intro hcx
            refine ⟨⟨hcx.1, by omega⟩, ?_⟩
            intro ⟨m, hm, hmxm⟩
            cases List.mem_cons.mp hm with
            | inl heqm => subst heqm; omega
            | inr htailm =>
              have hgt := hrest_gt m htailm
              have hb := b.valid
              omega
          · intro ⟨⟨hcx, hax⟩, hnot_all⟩
            have hnot_b : ¬ (b.start ≤ x ∧ x < b.end_) := fun hb =>
              hnot_all ⟨b, List.mem_cons_self .., hb⟩
            exact ⟨hcx, by omega⟩
        · simp only [hlt, hrt, dite_false, dite_true, List.nil_append]
          have ih := mem_subtractLoop x rest b.end_ aEnd hrt hcan.tail
          rw [ih]
          constructor
          · intro ⟨⟨hbx, hax⟩, hnot_rest⟩
            refine ⟨⟨by omega, hax⟩, ?_⟩
            intro ⟨m, hm, hmxm⟩
            cases List.mem_cons.mp hm with
            | inl heqm => subst heqm; simp only [Interval.mem] at hmxm; omega
            | inr htailm => exact hnot_rest ⟨m, htailm, hmxm⟩
          · intro ⟨⟨hcx, hax⟩, hnot_all⟩
            have hnot_b : ¬ (b.start ≤ x ∧ x < b.end_) := fun hb =>
              hnot_all ⟨b, List.mem_cons_self .., hb⟩
            refine ⟨⟨by omega, hax⟩, ?_⟩
            intro ⟨m, hm, hmxm⟩
            exact hnot_all ⟨m, List.mem_cons_of_mem b hm, hmxm⟩
        · simp only [hlt, hrt, dite_false, List.append_nil, memList, List.not_mem_nil, false_and, exists_false, false_iff, not_and, Classical.not_not]
          intro ⟨hcx, hax⟩
          exact ⟨b, List.mem_cons_self .., ⟨by omega, by omega⟩⟩

/-- Exact set-difference semantics for `moonwater.bed-subtract` (ADR-0033):
    for any target interval `a`, canonical disjoint mask list `bs`, and genomic
    coordinate `x`, `x ∈ a \ bs` if and only if `x ∈ a` and `x ∉ bs`. -/
theorem mem_subtractSorted (x : Nat) (a : Interval) {bs : List Interval} (hcan : Canonical bs) :
    memList x (subtractSorted a bs) ↔ a.mem x ∧ ¬ memList x bs :=
  mem_subtractLoop x bs a.start a.end_ a.valid hcan

/-- Exact 128-bit cross-multiplication monotonicity for `bed-subtract`
    `minOverlapFraction` (`overlap * den ≥ aLen * num`, ADR-0033 §4 Decision 1). -/
theorem subtract_minOverlap_mono {ov1 ov2 aLen num den : Nat}
    (hle : ov1 ≤ ov2) (hpass : aLen * num ≤ ov1 * den) :
    aLen * num ≤ ov2 * den :=
  Nat.le_trans hpass (Nat.mul_le_mul_right den hle)

end Moonwater.IntervalAlgebra

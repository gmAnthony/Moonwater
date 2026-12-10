/-
  Project Moonwater — Formal Specification Proofs: VCF Variant Normalization
  Corresponds to:
    - `specs/tools/vcf-normalize-v1.md`
    - `crates/vcf-normalize/src/lib.rs`
    - Tan, Abecasis & Kang (2015), Bioinformatics 31(13):2202–2204, Algorithm 1
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove well-founded termination, reference-match
  preservation, exact mutated haplotype preservation, and parsimony across all
  reference sequences and valid biallelic variants; they do not by themselves
  verify Rust VCF/FASTA parser/I/O equivalence or clinical/biological validity.
-/

namespace Moonwater.VcfNormalize

/-- Uppercase ASCII nucleotide base byte. -/
abbrev Base := UInt8

/-- DNA sequence represented as a list of bases. -/
abbrev Seq := List Base

/-- Biallelic variant at 0-based position `pos` (`POS - 1` in VCF 4.x). -/
structure Variant where
  pos : Nat
  ref : Seq
  alt : Seq
deriving DecidableEq, Repr

/-- Valid variant matching the reference sequence `R` at 0-based `pos`:
    both alleles are non-empty, the reference span fits inside `R`, and
    `R[pos .. pos + ref.length)` equals `ref`. -/
def MatchesRef (R : Seq) (v : Variant) : Prop :=
  v.ref ≠ [] ∧ v.alt ≠ [] ∧ v.pos + v.ref.length ≤ R.length ∧
    (R.drop v.pos).take v.ref.length = v.ref

/-- Exact mutated haplotype produced by substituting `v.alt` for `v.ref` at
    0-based coordinate `v.pos` in reference sequence `R`. -/
def applyVariant (R : Seq) (v : Variant) : Seq :=
  R.take v.pos ++ v.alt ++ R.drop (v.pos + v.ref.length)

/-- Not right-trimmable / not left-shiftable: either the final bases differ, or
    the variant sits at contig start (`pos = 0`) with at least one 1-bp allele. -/
def NotRightTrimmable (v : Variant) : Prop :=
  v.ref.getLast? ≠ v.alt.getLast? ∨
    (v.pos = 0 ∧ (v.ref.length = 1 ∨ v.alt.length = 1))

/-- Not left-trimmable: at least one allele has length ≤ 1, or the leading bases
    differ. -/
def NotLeftTrimmable (v : Variant) : Prop :=
  v.ref.length ≤ 1 ∨ v.alt.length ≤ 1 ∨ v.ref.head? ≠ v.alt.head?

/-- Joint parsimony and left-alignment postcondition (Tan, Abecasis & Kang 2015). -/
def Parsimonious (v : Variant) : Prop :=
  v.ref ≠ [] ∧ v.alt ≠ [] ∧ NotRightTrimmable v ∧ NotLeftTrimmable v

/-! ### Auxiliary list lemmas (pure Lean 4 core) -/

private theorem eq_dropLast_append_last {α : Type} :
    ∀ {xs : List α} {b : α}, xs.getLast? = some b → xs = xs.dropLast ++ [b]
  | [], _, h => by simp at h
  | [x], b, h => by
    simp only [List.getLast?_singleton, Option.some.injEq] at h
    subst h
    rfl
  | x :: y :: rest, b, h => by
    have h' : (y :: rest).getLast? = some b := by simpa using h
    have ih := eq_dropLast_append_last h'
    change x :: (y :: rest) = (x :: (y :: rest).dropLast) ++ [b]
    rw [List.cons_append, ← ih]

private theorem length_dropLast_lt {α : Type} {xs : List α} (hne : xs ≠ []) :
    xs.dropLast.length < xs.length := by
  rw [List.length_dropLast]
  cases xs with
  | nil => exact absurd rfl hne
  | cons _ _ => simp

private theorem length_dropLast_add_one {α : Type} {xs : List α} (hne : xs ≠ []) :
    xs.dropLast.length + 1 = xs.length := by
  rw [List.length_dropLast]
  cases xs with
  | nil => exact absurd rfl hne
  | cons _ _ => simp

private theorem take_append_drop_split {α : Type} (R : List α) (p k : Nat) (b : α) (pref : List α)
    (hlen : p + (pref.length + 1) ≤ R.length)
    (hmatch : (R.drop p).take (pref.length + 1) = pref ++ [b])
    (hk : k = pref.length) :
    (R.drop p).take k = pref ∧ R.drop (p + k) = b :: R.drop (p + k + 1) := by
  subst hk
  have htake : (R.drop p).take pref.length = pref := by
    have h1 := congrArg (List.take pref.length) hmatch
    rw [List.take_take, Nat.min_eq_left (Nat.le_succ _)] at h1
    rw [List.take_append_of_le_length (Nat.le_refl _), List.take_length] at h1
    exact h1
  have hlt : p + pref.length < R.length := by omega
  have hdrop_eq : R.drop (p + pref.length) = R[p + pref.length] :: R.drop (p + pref.length + 1) := by
    exact List.drop_eq_getElem_cons hlt
  have hbase : R[p + pref.length] = b := by
    have hget : ((R.drop p).take (pref.length + 1))[pref.length]? = (pref ++ [b])[pref.length]? :=
      congrArg (fun l => l[pref.length]?) hmatch
    rw [List.getElem?_take_of_lt (Nat.lt_succ_self _), List.getElem?_drop] at hget
    rw [List.getElem?_append_right (Nat.le_refl _)] at hget
    simp only [Nat.sub_self, List.getElem?_cons_zero] at hget
    rw [List.getElem?_eq_getElem hlt] at hget
    exact Option.some.inj hget
  rw [hbase] at hdrop_eq
  exact ⟨htake, hdrop_eq⟩

private theorem take_succ_eq_append {α : Type} (R : List α) (p : Nat) (hp : p < R.length) :
    R.take (p + 1) = R.take p ++ [R[p]] := by
  rw [List.take_add_one, List.getElem?_eq_getElem hp, Option.toList_some]

/-! ### Tan, Abecasis & Kang (2015) Algorithm 1 -/

/-- Phase 1: Right-trim and left-align loop.
    Kernel-checked well-founded termination via `v.pos + v.ref.length + v.alt.length`:
    - Pure right-trim decreases both lengths (measure drops by 2).
    - Left-extension at `pos > 0` preserves lengths and decrements `pos` (measure drops by 1).
    - At `pos = 0` with a 1-bp allele, halts immediately without shifting past contig start. -/
def rightTrimLeftAlign (R : Seq) (v : Variant) : Variant :=
  match hR : v.ref.getLast?, hA : v.alt.getLast? with
  | some bR, some bA =>
    if bR == bA then
      let ref' := v.ref.dropLast
      let alt' := v.alt.dropLast
      if ref'.isEmpty || alt'.isEmpty then
        if hpos : v.pos = 0 then
          v
        else
          let leftBase := (R[v.pos - 1]?).getD 0
          rightTrimLeftAlign R
            { pos := v.pos - 1, ref := leftBase :: ref', alt := leftBase :: alt' }
      else
        rightTrimLeftAlign R { pos := v.pos, ref := ref', alt := alt' }
    else
      v
  | _, _ => v
termination_by v.pos + v.ref.length + v.alt.length
decreasing_by
  · have href_ne : v.ref ≠ [] := by
      intro hnil; simp [hnil] at hR
    have halt_ne : v.alt ≠ [] := by
      intro hnil; simp [hnil] at hA
    have hr := length_dropLast_add_one href_ne
    have ha := length_dropLast_add_one halt_ne
    simp only [List.length_cons]
    omega
  · have href_ne : v.ref ≠ [] := by
      intro hnil; simp [hnil] at hR
    have halt_ne : v.alt ≠ [] := by
      intro hnil; simp [hnil] at hA
    have hr := length_dropLast_lt href_ne
    have ha := length_dropLast_lt halt_ne
    omega

/-- Phase 2: Left-trim loop (parsimony).
    Strips shared leading bases while both alleles have length ≥ 2, advancing `pos`. -/
def leftTrim (v : Variant) : Variant :=
  match v with
  | ⟨pos, a :: b :: rrest, c :: d :: arest⟩ =>
    if a == c then
      leftTrim { pos := pos + 1, ref := b :: rrest, alt := d :: arest }
    else
      ⟨pos, a :: b :: rrest, c :: d :: arest⟩
  | v => v
termination_by v.ref.length

/-- Full Tan, Abecasis & Kang (2015) Algorithm 1 normalization matching
    `normalize_alleles_in_place` in `crates/vcf-normalize/src/lib.rs`.
    Identical alleles (`v.ref == v.alt`) are passed through unchanged so
    monomorphic records never slide to `pos = 0`. -/
def normalize (R : Seq) (v : Variant) : Variant :=
  if v.ref == v.alt then
    v
  else
    leftTrim (rightTrimLeftAlign R v)

/-! ### Phase 1 Proofs (`rightTrimLeftAlign`) -/

private theorem rightTrimLeftAlign_invariants (R : Seq) (v : Variant) (href : MatchesRef R v) :
    MatchesRef R (rightTrimLeftAlign R v) ∧
      applyVariant R (rightTrimLeftAlign R v) = applyVariant R v ∧
      NotRightTrimmable (rightTrimLeftAlign R v) := by
  unfold rightTrimLeftAlign
  rcases href with ⟨href_ne, halt_ne, hlen, hmatch⟩
  cases hR : v.ref.getLast? with
  | none =>
    exact absurd (List.getLast?_eq_none_iff.mp hR) href_ne
  | some bR =>
    cases hA : v.alt.getLast? with
    | none =>
      exact absurd (List.getLast?_eq_none_iff.mp hA) halt_ne
    | some bA =>
      dsimp only
      split
      · rename_i hbeq
        have hb : bR = bA := eq_of_beq hbeq
        subst hb
        have href_eq : v.ref = v.ref.dropLast ++ [bR] := eq_dropLast_append_last hR
        have halt_eq : v.alt = v.alt.dropLast ++ [bR] := eq_dropLast_append_last hA
        have hr_len : v.ref.dropLast.length + 1 = v.ref.length := length_dropLast_add_one href_ne
        have ha_len : v.alt.dropLast.length + 1 = v.alt.length := length_dropLast_add_one halt_ne
        split
        · rename_i hEmpty
          split
          · rename_i hpos0
            -- Stopped at pos = 0 because right-trimming would empty an allele.
            refine ⟨⟨href_ne, halt_ne, hlen, hmatch⟩, rfl, Or.inr ⟨hpos0, ?_⟩⟩
            simp only [Bool.or_eq_true, List.isEmpty_iff] at hEmpty
            cases hEmpty with
            | inl hr0 =>
              have : v.ref.dropLast.length = 0 := by simp [hr0]
              exact Or.inl (by omega)
            | inr ha0 =>
              have : v.alt.dropLast.length = 0 := by simp [ha0]
              exact Or.inr (by omega)
          · rename_i hpos_ne
            -- Extended left by 1 reference base at pos - 1.
            have hp_lt : v.pos - 1 < R.length := by omega
            have hleft_eq : (R[v.pos - 1]?).getD 0 = R[v.pos - 1] := by
              rw [List.getElem?_eq_getElem hp_lt]; rfl
            have hmatch' :
                (R.drop v.pos).take (v.ref.dropLast.length + 1) = v.ref.dropLast ++ [bR] := by
              rw [hr_len, ← href_eq]; exact hmatch
            have hlen' : v.pos + (v.ref.dropLast.length + 1) ≤ R.length := by omega
            obtain ⟨htake_sub, hdrop_sub⟩ :=
              take_append_drop_split R v.pos v.ref.dropLast.length bR v.ref.dropLast hlen' hmatch' rfl
            have hpos_succ : v.pos - 1 + 1 = v.pos := by omega
            have hdrop_prev : R.drop (v.pos - 1) = R[v.pos - 1] :: R.drop v.pos := by
              have h1 := List.drop_eq_getElem_cons hp_lt
              rwa [hpos_succ] at h1
            let v' : Variant :=
              { pos := v.pos - 1
                ref := (R[v.pos - 1]?).getD 0 :: v.ref.dropLast
                alt := (R[v.pos - 1]?).getD 0 :: v.alt.dropLast }
            have href' : MatchesRef R v' := by
              refine ⟨List.cons_ne_nil _ _, List.cons_ne_nil _ _, ?_, ?_⟩
              · simp only [v', List.length_cons]; omega
              · simp only [v', List.length_cons, hleft_eq]
                rw [hdrop_prev, List.take_succ_cons, htake_sub]
            have happ_eq : applyVariant R v' = applyVariant R v := by
              simp only [applyVariant, v', hleft_eq, List.length_cons]
              have htake_pos : R.take v.pos = R.take (v.pos - 1) ++ [R[v.pos - 1]] := by
                have h1 := take_succ_eq_append R (v.pos - 1) hp_lt
                rwa [hpos_succ] at h1
              have hidx_eq : v.pos - 1 + (v.ref.dropLast.length + 1) = v.pos + v.ref.dropLast.length := by
                omega
              have hidx_end : v.pos + v.ref.dropLast.length + 1 = v.pos + v.ref.length := by omega
              rw [hidx_eq, hdrop_sub, hidx_end, htake_pos, halt_eq]
              simp only [List.dropLast_concat, List.append_assoc, List.cons_append, List.nil_append]
            obtain ⟨hm', ha', hnr'⟩ := rightTrimLeftAlign_invariants R v' href'
            exact ⟨hm', ha'.trans happ_eq, hnr'⟩
        · rename_i hNotEmpty
          -- Pure right-trim: both dropLast alleles remain non-empty.
          have hmatch' :
              (R.drop v.pos).take (v.ref.dropLast.length + 1) = v.ref.dropLast ++ [bR] := by
            rw [hr_len, ← href_eq]; exact hmatch
          have hlen' : v.pos + (v.ref.dropLast.length + 1) ≤ R.length := by omega
          obtain ⟨htake_sub, hdrop_sub⟩ :=
            take_append_drop_split R v.pos v.ref.dropLast.length bR v.ref.dropLast hlen' hmatch' rfl
          have href'_ne : v.ref.dropLast ≠ [] := by
            intro hnil
            have : (v.ref.dropLast.isEmpty || v.alt.dropLast.isEmpty) = true := by simp [hnil]
            exact hNotEmpty this
          have halt'_ne : v.alt.dropLast ≠ [] := by
            intro hnil
            have : (v.ref.dropLast.isEmpty || v.alt.dropLast.isEmpty) = true := by simp [hnil]
            exact hNotEmpty this
          let v' : Variant := { pos := v.pos, ref := v.ref.dropLast, alt := v.alt.dropLast }
          have href' : MatchesRef R v' :=
            ⟨href'_ne, halt'_ne, by simp only [v']; omega, htake_sub⟩
          have happ_eq : applyVariant R v' = applyVariant R v := by
            simp only [applyVariant, v']
            have hidx_end : v.pos + v.ref.dropLast.length + 1 = v.pos + v.ref.length := by omega
            rw [hdrop_sub, hidx_end, halt_eq]
            simp only [List.dropLast_concat, List.append_assoc, List.cons_append, List.nil_append]
          obtain ⟨hm', ha', hnr'⟩ := rightTrimLeftAlign_invariants R v' href'
          exact ⟨hm', ha'.trans happ_eq, hnr'⟩
      · rename_i hbne
        -- Last bases already differ.
        refine ⟨⟨href_ne, halt_ne, hlen, hmatch⟩, rfl, Or.inl ?_⟩
        rw [hR, hA]
        intro heq
        have hbb : bR = bA := Option.some.inj heq
        simp [hbb] at hbne
termination_by v.pos + v.ref.length + v.alt.length
decreasing_by
  · simp only [List.length_cons]
    omega
  · omega

/-! ### Phase 2 Proofs (`leftTrim`) -/

private theorem leftTrim_invariants (R : Seq) :
    ∀ (v : Variant), MatchesRef R v → NotRightTrimmable v →
    MatchesRef R (leftTrim v) ∧
      applyVariant R (leftTrim v) = applyVariant R v ∧
      NotRightTrimmable (leftTrim v) ∧
      NotLeftTrimmable (leftTrim v)
  | ⟨pos, ref, alt⟩, href, hnr => by
    unfold leftTrim
    cases ref with
    | nil =>
      exact ⟨href, rfl, hnr, Or.inl (by simp)⟩
    | cons a r1 =>
      cases r1 with
      | nil =>
        exact ⟨href, rfl, hnr, Or.inl (by simp)⟩
      | cons b rrest =>
        cases alt with
        | nil =>
          exact ⟨href, rfl, hnr, Or.inr (Or.inl (by simp))⟩
        | cons c a1 =>
          cases a1 with
          | nil =>
            exact ⟨href, rfl, hnr, Or.inr (Or.inl (by simp))⟩
          | cons d arest =>
            dsimp only
            split
            · rename_i hbeq
              have hac : a = c := eq_of_beq hbeq
              subst hac
              rcases href with ⟨_, _, hlen, hmatch⟩
              dsimp only at hlen hmatch
              have hp_lt : pos < R.length := by simp only [List.length_cons] at hlen; omega
              have hdrop_pos : R.drop pos = R[pos] :: R.drop (pos + 1) :=
                List.drop_eq_getElem_cons hp_lt
              rw [hdrop_pos, List.length_cons, List.take_succ_cons] at hmatch
              have hhead : R[pos] = a := (List.cons.inj hmatch).1
              have htail_match : (R.drop (pos + 1)).take (b :: rrest).length = b :: rrest :=
                (List.cons.inj hmatch).2
              let v' : Variant := { pos := pos + 1, ref := b :: rrest, alt := d :: arest }
              have href' : MatchesRef R v' := by
                refine ⟨List.cons_ne_nil _ _, List.cons_ne_nil _ _, ?_, htail_match⟩
                simp only [v', List.length_cons] at hlen ⊢
                omega
              have hnr' : NotRightTrimmable v' := by
                cases hnr with
                | inl hne =>
                  refine Or.inl ?_
                  simpa [v'] using hne
                | inr h0 =>
                  exfalso
                  rcases h0 with ⟨_, h1 | h1⟩ <;> simp at h1
              have happ_eq : applyVariant R v' = applyVariant R ⟨pos, a :: b :: rrest, a :: d :: arest⟩ := by
                simp only [applyVariant, v']
                have htake_succ := take_succ_eq_append R pos hp_lt
                rw [hhead] at htake_succ
                have hidx : pos + 1 + (b :: rrest).length = pos + (a :: b :: rrest).length := by
                  simp only [List.length_cons]; omega
                rw [htake_succ, hidx]
                simp [List.append_assoc]
              obtain ⟨hm', ha', hnr'', hnl''⟩ := leftTrim_invariants R v' href' hnr'
              exact ⟨hm', ha'.trans happ_eq, hnr'', hnl''⟩
            · rename_i hbne
              refine ⟨href, rfl, hnr, Or.inr (Or.inr ?_)⟩
              intro heq
              have hac : a = c := Option.some.inj heq
              simp [hac] at hbne
termination_by v => v.ref.length

/-! ### Headline Theorems -/

/-- Normalization always preserves reference-allele validity (`MatchesRef`). -/
theorem normalize_preserves_ref (R : Seq) (v : Variant) (h : MatchesRef R v) :
    MatchesRef R (normalize R v) := by
  unfold normalize
  split
  · exact h
  · obtain ⟨hm1, _, hnr1⟩ := rightTrimLeftAlign_invariants R v h
    exact (leftTrim_invariants R (rightTrimLeftAlign R v) hm1 hnr1).1

/-- Exact mutated DNA haplotype preservation: for EVERY reference sequence `R`
    and EVERY valid variant `v`, applying the normalized variant yields the
    exact same mutated haplotype sequence as applying `v`. -/
theorem normalize_preserves_haplotype (R : Seq) (v : Variant) (h : MatchesRef R v) :
    applyVariant R (normalize R v) = applyVariant R v := by
  unfold normalize
  split
  · rfl
  · obtain ⟨hm1, ha1, hnr1⟩ := rightTrimLeftAlign_invariants R v h
    obtain ⟨_, ha2, _, _⟩ := leftTrim_invariants R (rightTrimLeftAlign R v) hm1 hnr1
    exact ha2.trans ha1

/-- Every non-monomorphic valid variant (`v.ref ≠ v.alt`) normalizes to a
    parsimonious, left-aligned representation (non-empty alleles, not
    right-trimmable/left-shiftable, and not left-trimmable). -/
theorem normalize_parsimonious (R : Seq) (v : Variant)
    (h : MatchesRef R v) (hne : v.ref ≠ v.alt) :
    Parsimonious (normalize R v) := by
  unfold normalize
  have hbeq : (v.ref == v.alt) = false := beq_false_of_ne hne
  simp only [hbeq, Bool.false_eq_true, ↓reduceIte]
  obtain ⟨hm1, _, hnr1⟩ := rightTrimLeftAlign_invariants R v h
  obtain ⟨hm2, _, hnr2, hnl2⟩ := leftTrim_invariants R (rightTrimLeftAlign R v) hm1 hnr1
  exact ⟨hm2.1, hm2.2.1, hnr2, hnl2⟩

end Moonwater.VcfNormalize

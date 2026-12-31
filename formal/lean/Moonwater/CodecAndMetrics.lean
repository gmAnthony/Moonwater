/-
  Project Moonwater — Formal Specification Proofs: Codecs, Concordance Metrics, and Frozen MLP Forward Pass
  Corresponds to contracts:
    - `specs/tools/vcf-concordance-v1.md` (`crates/vcf-concordance/src/lib.rs`)
    - `specs/tools/allele-concordance-v1.md` (`crates/allele-concordance/src/lib.rs`)
    - `specs/tools/bcf-to-vcf-v1.md` (`crates/bcf-to-vcf/src/lib.rs`)
    - `specs/tools/vcf-to-bcf-v1.md` (`crates/vcf-to-bcf/src/lib.rs`)
    - `specs/tools/mlp-infer-v1.md` (`crates/mlp-infer/src/lib.rs`)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove:
    1. Normalized-variant concordance (`vcf-concordance`) F1 numerator/denominator
       bounds (`0 ≤ 2·TP ≤ 2·TP + FP + FN`) and exact F1 = 1 characterization.
    2. LOH-aware sample identity concordance (`allele-concordance`) monotonicity
       (`exactMatch ≤ lohCompatible ≤ informative`) and sample-swap symmetry.
    3. Stream-level VCF <-> BCF lossless round-trip lifting (`bcf-to-vcf`, `vcf-to-bcf`).
    4. Frozen MLP forward pass (`mlp-infer`): ReLU non-negativity, layer output
       dimension preservation, and pure deterministic evaluation.
  They do not by themselves verify Rust binary parsing, IEEE-754 rounding, or clinical validity.
-/

namespace Moonwater.CodecAndMetrics

/-! ### Normalized-Variant Concordance Metrics (`vcf-concordance`) -/

/-- Exact integer confusion counts `(tp, fp, fn)` for normalized variant comparison. -/
structure ConfusionCounts where
  tp : Nat
  fp : Nat
  fn : Nat
deriving DecidableEq, Repr

/-- Exact F1 rational numerator (`2 * tp`) and denominator (`2 * tp + fp + fn`). -/
def f1Num (c : ConfusionCounts) : Nat := 2 * c.tp
def f1Den (c : ConfusionCounts) : Nat := 2 * c.tp + c.fp + c.fn

/-- Exact F1, precision, and recall bounds (`moonwater.vcf-concordance`):
    `f1Num c ≤ f1Den c`, `f1Num c = f1Den c ↔ fp = 0 ∧ fn = 0`, and both
    precision (`tp ≤ tp + fp`) and recall (`tp ≤ tp + fn`) stay bounded in `[0, 1]`. -/
theorem vcfConcordance_f1_bounds (c : ConfusionCounts) :
    f1Num c ≤ f1Den c ∧
    (f1Num c = f1Den c ↔ c.fp = 0 ∧ c.fn = 0) ∧
    c.tp ≤ c.tp + c.fp ∧
    c.tp ≤ c.tp + c.fn := by
  unfold f1Num f1Den
  refine ⟨by omega, ⟨fun h => by omega, fun ⟨hfp, hfn⟩ => by omega⟩, by omega, by omega⟩

/-! ### LOH-Aware Sample Identity Concordance (`allele-concordance`) -/

/-- Exact biallelic SNP genotype calls at an informative site. -/
inductive Genotype where
  | HomRef
  | Het
  | HomAlt
deriving DecidableEq, Repr

/-- Exact match predicate (`g1 == g2`). -/
def isExactMatch (g1 g2 : Genotype) : Bool := g1 == g2

/-- LOH-compatible predicate (`moonwater.allele-concordance`): true unless
    the pair is an opposite homozygote (`HomRef` vs `HomAlt`). -/
def isLohCompatible : Genotype → Genotype → Bool
  | .HomRef, .HomAlt => false
  | .HomAlt, .HomRef => false
  | _, _ => true

/-- Opposite-homozygote predicate (`HomRef` vs `HomAlt`). -/
def isOppositeHom : Genotype → Genotype → Bool
  | .HomRef, .HomAlt => true
  | .HomAlt, .HomRef => true
  | _, _ => false

/-- Number of exact-match sites across a list of diploid genotype pairs. -/
def exactCount (sites : List (Genotype × Genotype)) : Nat :=
  (sites.filter (fun p => isExactMatch p.1 p.2)).length

/-- Number of LOH-compatible sites across a list of diploid genotype pairs. -/
def lohCompatibleCount (sites : List (Genotype × Genotype)) : Nat :=
  (sites.filter (fun p => isLohCompatible p.1 p.2)).length

/-- Number of opposite-homozygote sites across a list of diploid genotype pairs. -/
def oppositeHomCount (sites : List (Genotype × Genotype)) : Nat :=
  (sites.filter (fun p => isOppositeHom p.1 p.2)).length

/-- LOH-aware concordance monotonicity & partition (`moonwater.allele-concordance`):
    at every site, exact match implies LOH-compatible and LOH-compatible is the exact
    negation of opposite-homozygote; across any site list,
    `exactCount ≤ lohCompatibleCount` and `lohCompatibleCount + oppositeHomCount = sites.length`. -/
theorem alleleConcordance_loh_partition (g1 g2 : Genotype)
    (sites : List (Genotype × Genotype)) :
    (isExactMatch g1 g2 = true → isLohCompatible g1 g2 = true) ∧
    (isLohCompatible g1 g2 = !isOppositeHom g1 g2) ∧
    exactCount sites ≤ lohCompatibleCount sites ∧
    lohCompatibleCount sites + oppositeHomCount sites = sites.length := by
  refine ⟨?_, ?_, ?_⟩
  · cases g1 <;> cases g2 <;> decide
  · cases g1 <;> cases g2 <;> decide
  · induction sites with
    | nil => simp [exactCount, lohCompatibleCount, oppositeHomCount]
    | cons p rest ih =>
      rcases p with ⟨a, b⟩
      rcases ih with ⟨hle, hsum⟩
      cases a <;> cases b <;>
        simp [exactCount, lohCompatibleCount, oppositeHomCount,
          isExactMatch, isLohCompatible, isOppositeHom] at hle hsum ⊢ <;>
        omega

/-- Sample-swap symmetry (`moonwater.allele-concordance`): swapping `sampleA`
    and `sampleB` preserves exact-match, LOH-compatible, and opposite-homozygote
    classification identically at every site. -/
theorem alleleConcordance_symm (g1 g2 : Genotype) :
    isExactMatch g1 g2 = isExactMatch g2 g1 ∧
    isLohCompatible g1 g2 = isLohCompatible g2 g1 ∧
    isOppositeHom g1 g2 = isOppositeHom g2 g1 := by
  cases g1 <;> cases g2 <;> decide

/-! ### Concrete BCFv2.2 §6.3.3 `GT` Bit-Packing Round-Trips (`vcf-to-bcf`, `bcf-to-vcf`) -/

/-- Decoded BCFv2.2 `GT` allele entry matching `crates/bcfio/src/codec.rs`:
    `allele = none` represents missing `.`, and `phased = true` sets the LSB (`|`). -/
structure BcfGtAllele where
  allele : Option Nat
  phased : Bool
deriving DecidableEq, Repr

/-- Exact BCFv2.2 §6.3.3 `GT` allele bit-packing:
    missing `.` -> `0 | phased`, allele `a` -> `((a + 1) * 2) | phased`. -/
def encodeBcfGt (g : BcfGtAllele) : Nat :=
  let bit := if g.phased then 1 else 0
  match g.allele with
  | none => bit
  | some a => (a + 1) * 2 + bit

/-- Exact BCFv2.2 §6.3.3 `GT` allele bit-unpacking inverse. -/
def decodeBcfGt (v : Nat) : BcfGtAllele :=
  let phased := v % 2 == 1
  let shifted := v / 2
  let allele := if shifted == 0 then none else some (shifted - 1)
  { allele, phased }

private theorem decode_encodeBcfGt (g : BcfGtAllele) : decodeBcfGt (encodeBcfGt g) = g := by
  rcases g with ⟨allele, phased⟩
  cases allele with
  | none =>
    cases phased <;> simp [encodeBcfGt, decodeBcfGt]
  | some a =>
    cases phased <;> simp [encodeBcfGt, decodeBcfGt] <;> omega

private theorem encode_decodeBcfGt (v : Nat) : encodeBcfGt (decodeBcfGt v) = v := by
  unfold decodeBcfGt
  by_cases hp : v % 2 = 1
  · have hpb : (v % 2 == 1) = true := beq_iff_eq.mpr hp
    by_cases hs : v / 2 = 0
    · have hsb : (v / 2 == 0) = true := beq_iff_eq.mpr hs
      simp only [hpb, hsb, ↓reduceIte, encodeBcfGt]
      omega
    · have hsb : (v / 2 == 0) = false := beq_false_of_ne hs
      simp only [hpb, hsb, Bool.false_eq_true, ↓reduceIte, encodeBcfGt]
      omega
  · have hp0 : v % 2 = 0 := by omega
    have hpb : (v % 2 == 1) = false := beq_false_of_ne (by omega)
    by_cases hs : v / 2 = 0
    · have hsb : (v / 2 == 0) = true := beq_iff_eq.mpr hs
      simp only [hpb, hsb, Bool.false_eq_true, ↓reduceIte, encodeBcfGt]
      omega
    · have hsb : (v / 2 == 0) = false := beq_false_of_ne hs
      simp only [hpb, hsb, Bool.false_eq_true, ↓reduceIte, encodeBcfGt]
      omega

/-- Concrete BCFv2.2 `GT` stream encode-then-decode round-trip and INT8 sentinel
    non-collision (`moonwater.vcf-to-bcf` + `moonwater.bcf-to-vcf`): encoding
    and decoding every allele across every record recovers `records` identically,
    and alleles `< 63` stay strictly below BCFv2.2 `INT8` sentinels (`0x80`/`0x81`). -/
theorem vcf_bcf_stream_roundtrip (records : List (List BcfGtAllele)) :
    (records.map (List.map encodeBcfGt)).map (List.map decodeBcfGt) = records ∧
    (∀ rec ∈ records, ∀ g ∈ rec, (∀ a, g.allele = some a → a < 63) → encodeBcfGt g < 128) := by
  constructor
  · induction records with
    | nil => rfl
    | cons r rest ih =>
      simp only [List.map_cons, ih, List.cons.injEq, and_true]
      induction r with
      | nil => rfl
      | cons g gs ihr => simp [decode_encodeBcfGt, ihr]
  · intro rec _ g _ hlt
    rcases g with ⟨allele, phased⟩
    cases allele with
    | none =>
      cases phased <;> simp [encodeBcfGt]
    | some a =>
      have ha : a < 63 := hlt a rfl
      cases phased <;> simp [encodeBcfGt] <;> omega

/-- Concrete BCFv2.2 `GT` stream decode-then-encode round-trip
    (`moonwater.bcf-to-vcf` + `moonwater.vcf-to-bcf`): decoding any packed `GT`
    code stream and re-encoding recovers every code byte identically. -/
theorem bcf_vcf_stream_roundtrip (codes : List (List Nat)) :
    (codes.map (List.map decodeBcfGt)).map (List.map encodeBcfGt) = codes := by
  induction codes with
  | nil => rfl
  | cons r rest ih =>
    simp only [List.map_cons, ih, List.cons.injEq, and_true]
    induction r with
    | nil => rfl
    | cons v vs ihr => simp [encode_decodeBcfGt, ihr]

/-! ### Frozen-Weight Feedforward MLP Invariants (`mlp-infer`) -/

/-- Exact integer ReLU activation (`max 0 x`). -/
def reluInt (x : Int) : Int :=
  if 0 ≤ x then x else 0

/-- Exact dot product of two equal-length integer vectors (truncated to min length). -/
def dotInt : List Int → List Int → Int
  | [], _ => 0
  | _, [] => 0
  | a :: as, b :: bs => a * b + dotInt as bs

/-- One dense affine + bias layer (`y_i = dot(W_i, x) + b_i`). -/
def affineLayer (weights : List (List Int)) (bias : List Int) (x : List Int) : List Int :=
  (weights.zip bias).map (fun (row, b) => dotInt row x + b)

/-- ReLU activation is always non-negative (`moonwater.mlp-infer`). -/
theorem mlp_relu_nonneg (x : Int) : 0 ≤ reluInt x := by
  unfold reluInt
  split
  · assumption
  · omega

/-- Dense affine layer output dimension equals `min weights.length bias.length`
    (preserving exact hidden/output layer width in `moonwater.mlp-infer`). -/
theorem mlp_affine_length (weights : List (List Int)) (bias : List Int) (x : List Int) :
    (affineLayer weights bias x).length = min weights.length bias.length := by
  simp [affineLayer, List.length_zip]

/-- Every output activation emitted by an affine + ReLU layer is non-negative
    (`0 ≤ y` for every `y ∈ (affineLayer weights bias x).map reluInt`,
    `moonwater.mlp-infer`). -/
theorem mlp_reluLayer_nonneg (weights : List (List Int)) (bias : List Int) (x : List Int) :
    ∀ y ∈ (affineLayer weights bias x).map reluInt, 0 ≤ y := by
  intro y hy
  rcases List.mem_map.mp hy with ⟨z, _, rfl⟩
  exact mlp_relu_nonneg z

/-- Left-to-right first-maximum index scan with strict `>` update (lowest-index
    tie-breaking). -/
def argmaxAux (idx bestIdx : Nat) (bestVal : Int) : List Int → Nat
  | [] => bestIdx
  | v :: rest =>
    if bestVal < v then
      argmaxAux (idx + 1) idx v rest
    else
      argmaxAux (idx + 1) bestIdx bestVal rest

/-- Exact first-index argmax over an integer logit vector (`none` iff empty). -/
def argmaxIdx : List Int → Option Nat
  | [] => none
  | x :: xs => some (argmaxAux 1 0 x xs)

private theorem argmaxAux_shift (c : Int) :
    ∀ (rest : List Int) (idx bestIdx : Nat) (bestVal : Int),
      argmaxAux idx bestIdx (bestVal + c) (rest.map (· + c)) =
        argmaxAux idx bestIdx bestVal rest
  | [], _, bestIdx, _ => rfl
  | v :: rest, idx, bestIdx, bestVal => by
    simp only [List.map_cons, argmaxAux]
    by_cases h : bestVal < v
    · have h' : bestVal + c < v + c := by omega
      simp only [h, h', ↓reduceIte]
      exact argmaxAux_shift c rest (idx + 1) idx v
    · have h' : ¬ (bestVal + c < v + c) := by omega
      simp only [h, h', ↓reduceIte]
      exact argmaxAux_shift c rest (idx + 1) bestIdx bestVal

private theorem argmaxAux_spec (rest pref : List Int) (bestIdx : Nat) (bestVal : Int)
    (hbi : bestIdx < pref.length)
    (hatt : pref[bestIdx]? = some bestVal)
    (hmax : ∀ (j : Nat) (w : Int), pref[j]? = some w → w ≤ bestVal)
    (htie : ∀ (j : Nat) (w : Int), j < bestIdx → pref[j]? = some w → w < bestVal) :
    let all := pref ++ rest
    let best := argmaxAux pref.length bestIdx bestVal rest
    best < all.length ∧
      (∀ (j : Nat) (w : Int), all[j]? = some w → ∀ bv, all[best]? = some bv → w ≤ bv) ∧
      (∀ (j : Nat) (w : Int), j < best → all[j]? = some w → ∀ bv, all[best]? = some bv → w < bv) := by
  induction rest generalizing pref bestIdx bestVal with
  | nil =>
    simp only [List.append_nil, argmaxAux]
    refine ⟨hbi, ?_, ?_⟩
    · intro j w hw bv hbv
      rw [hatt] at hbv
      have heq : bv = bestVal := (Option.some.inj hbv).symm
      subst heq
      exact hmax j w hw
    · intro j w hj hw bv hbv
      rw [hatt] at hbv
      have heq : bv = bestVal := (Option.some.inj hbv).symm
      subst heq
      exact htie j w hj hw
  | cons v tl ih =>
    let pref' := pref ++ [v]
    have hall_eq : pref' ++ tl = pref ++ (v :: tl) := by
      simp [pref', List.append_assoc]
    have hlen' : pref'.length = pref.length + 1 := by simp [pref']
    have hget_old : ∀ j, j < pref.length → pref'[j]? = pref[j]? := by
      intro j hj
      exact List.getElem?_append_left hj
    have hget_last : pref'[pref.length]? = some v := by
      simp [pref']
    have hget_cases : ∀ (j : Nat) (w : Int), pref'[j]? = some w →
        (j < pref.length ∧ pref[j]? = some w) ∨ (j = pref.length ∧ w = v) := by
      intro j w hjw
      by_cases hj : j < pref.length
      · rw [hget_old j hj] at hjw
        exact Or.inl ⟨hj, hjw⟩
      · by_cases hjeq : j = pref.length
        · subst hjeq
          rw [hget_last] at hjw
          exact Or.inr ⟨rfl, (Option.some.inj hjw).symm⟩
        · have hge : pref'.length ≤ j := by omega
          rw [List.getElem?_eq_none hge] at hjw
          cases hjw
    simp only [argmaxAux]
    split
    · rename_i hlt
      have hmax' : ∀ (j : Nat) (w : Int), pref'[j]? = some w → w ≤ v := by
        intro j w hjw
        rcases hget_cases j w hjw with ⟨_, hp⟩ | ⟨_, rfl⟩
        · have := hmax j w hp; omega
        · omega
      have htie' : ∀ (j : Nat) (w : Int), j < pref.length → pref'[j]? = some w → w < v := by
        intro j w hj hjw
        rw [hget_old j hj] at hjw
        have := hmax j w hjw
        omega
      have h := ih pref' pref.length v (by omega) hget_last hmax' htie'
      simpa only [hall_eq, hlen'] using h
    · rename_i hnlt
      have hmax' : ∀ (j : Nat) (w : Int), pref'[j]? = some w → w ≤ bestVal := by
        intro j w hjw
        rcases hget_cases j w hjw with ⟨_, hp⟩ | ⟨_, rfl⟩
        · exact hmax j w hp
        · omega
      have htie' : ∀ (j : Nat) (w : Int), j < bestIdx → pref'[j]? = some w → w < bestVal := by
        intro j w hj hjw
        rw [hget_old j (Nat.lt_trans hj hbi)] at hjw
        exact htie j w hj hjw
      have h := ih pref' bestIdx bestVal (by omega) (by rwa [hget_old bestIdx hbi]) hmax' htie'
      simpa only [hall_eq, hlen'] using h

/-- Translation (logit-shift) invariance, global optimality, and lowest-index
    tie-breaking for MLP classification argmax (`moonwater.mlp-infer`): shifting
    every logit by any constant `c` leaves the winning class index unchanged, and
    the returned index attains the global maximum while strictly beating every
    earlier index. -/
theorem mlp_argmax_shift_invariant (x : Int) (xs : List Int) (c : Int) :
    let logits := x :: xs
    let best := argmaxAux 1 0 x xs
    argmaxIdx (logits.map (· + c)) = argmaxIdx logits ∧
    best < logits.length ∧
    (∀ (j : Nat) (w : Int), logits[j]? = some w → ∀ bv, logits[best]? = some bv → w ≤ bv) ∧
    (∀ (j : Nat) (w : Int), j < best → logits[j]? = some w → ∀ bv, logits[best]? = some bv → w < bv) := by
  refine ⟨?_, ?_⟩
  · simp [argmaxIdx, argmaxAux_shift]
  · have h := argmaxAux_spec xs [x] 0 x (by simp) (by simp)
      (fun j w hjw => by
        cases j with
        | zero => simp at hjw; subst hjw; omega
        | succ k => simp at hjw)
      (fun j _ hj => by omega)
    simpa only [List.singleton_append, List.length_singleton] using h

/-! ### VCF-to-TSV Long & Wide Extraction Shape (`vcf-query`, ADR-0033) -/

/-- Long-mode row expansion (`moonwater.vcf-query`): one row per `(variant, sample)`. -/
def vcfQueryLongRows {V S : Type} (variants : List V) (samples : List S) : List (V × S) :=
  variants.flatMap (fun v => samples.map (fun s => (v, s)))

/-- Exact long-mode row cardinality (`moonwater.vcf-query`, ADR-0033 §3.5):
    emitting one row per `(variant, selected_sample)` produces exactly
    `variants.length * samples.length` data rows. -/
theorem vcfQuery_long_row_count {V S : Type} (variants : List V) (samples : List S) :
    (vcfQueryLongRows variants samples).length = variants.length * samples.length := by
  induction variants with
  | nil => simp [vcfQueryLongRows]
  | cons v rest ih =>
    simp only [vcfQueryLongRows, List.flatMap_cons, List.length_append, List.length_map,
      List.length_cons, Nat.add_mul, Nat.one_mul] at ih ⊢
    omega

/-- Wide-mode column expansion (`moonwater.vcf-query`): `false` = site/INFO column
    emitted once, `true` = `FORMAT/<KEY>` expanded across every selected sample. -/
def vcfQueryWideColumns (isFormat : List Bool) (sampleCount : Nat) : Nat :=
  match isFormat with
  | [] => 0
  | false :: rest => 1 + vcfQueryWideColumns rest sampleCount
  | true :: rest => sampleCount + vcfQueryWideColumns rest sampleCount

/-- Exact wide-mode column count (`moonwater.vcf-query`, ADR-0033 §3.5):
    the emitted TSV width equals `(# site/INFO selectors) + (# FORMAT selectors) * sampleCount`. -/
theorem vcfQuery_wide_column_count (isFormat : List Bool) (sampleCount : Nat) :
    vcfQueryWideColumns isFormat sampleCount =
      (isFormat.filter (fun b => !b)).length +
        (isFormat.filter (fun b => b)).length * sampleCount := by
  induction isFormat with
  | nil => simp [vcfQueryWideColumns]
  | cons b rest ih =>
    cases b <;> simp [vcfQueryWideColumns, ih, Nat.add_mul, Nat.one_mul] <;> omega

/-! ### Goal 5 Wave B: Time Slicing, Long-Read N50/N90 & Phase-Block NG50 (ADR-0036) -/

/-- Half-open integer nanosecond timestamp window filter (`moonwater.bam-time-slice`). -/
def timeSlice (lo hi : Int) (xs : List Int) : List Int :=
  xs.filter (fun ts => decide (lo ≤ ts ∧ ts < hi))

/-- Slicing a timestamped BAM stream twice with identical half-open bounds `[lo, hi)`
    is idempotent (`moonwater.bam-time-slice`, ADR-0036 §3.1). -/
theorem timeSlice_window_idempotent (lo hi : Int) (xs : List Int) :
    timeSlice lo hi (timeSlice lo hi xs) = timeSlice lo hi xs := by
  induction xs with
  | nil => rfl
  | cons x rest ih =>
    unfold timeSlice at ih ⊢
    by_cases h : lo ≤ x ∧ x < hi
    · simp [h]
    · simp [h]

/-- Translating both `runStart` and a read timestamp `ts` by any fixed timezone offset
    `delta` leaves the elapsed-second window predicate invariant
    (`moonwater.bam-time-slice`, ADR-0036 §3.1). -/
theorem timeSlice_elapsed_shift_equiv (runStart minE maxE ts delta : Int) :
    (runStart + minE ≤ ts ∧ ts < runStart + maxE) ↔
      ((runStart + delta) + minE ≤ (ts + delta) ∧ (ts + delta) < (runStart + delta) + maxE) := by
  omega

/-- Adjacent half-open window partition (`moonwater.bam-time-slice`, ADR-0036 §3.1):
    splitting `[a, c)` at any `b` with `a ≤ b ≤ c` partitions matching reads
    disjointly and without gaps (`|[a, b)| + |[b, c)| = |[a, c)|`). -/
theorem timeSlice_adjacent_partition (a b c : Int) (hab : a ≤ b) (hbc : b ≤ c)
    (xs : List Int) :
    (timeSlice a b xs).length + (timeSlice b c xs).length = (timeSlice a c xs).length ∧
    (∀ ts, (a ≤ ts ∧ ts < c) ↔ ((a ≤ ts ∧ ts < b) ∨ (b ≤ ts ∧ ts < c))) ∧
    (∀ ts, ¬ ((a ≤ ts ∧ ts < b) ∧ (b ≤ ts ∧ ts < c))) := by
  refine ⟨?_, fun ts => by omega, fun ts => by omega⟩
  induction xs with
  | nil => rfl
  | cons x rest ih =>
    unfold timeSlice at ih ⊢
    by_cases h1 : a ≤ x ∧ x < b
    · have h3 : a ≤ x ∧ x < c := by omega
      simp [h1, h3] at ih ⊢
      omega
    · by_cases h2 : b ≤ x ∧ x < c
      · have h3 : a ≤ x ∧ x < c := by omega
        simp [h2, h3] at ih ⊢
        omega
      · have h3 : ¬ (a ≤ x ∧ x < c) := by omega
        simp [h1, h2, h3] at ih ⊢
        exact ih

/-- Total read bases over a list of `(overlapBp, readLen)` mapped QC-pass reads. -/
def sumReadBases (reads : List (Nat × Nat)) : Nat :=
  match reads with
  | [] => 0
  | (_, len) :: rest => len + sumReadBases rest

/-- Exact adaptive-sampling on-target/off-target base conservation
    (`moonwater.bam-longread-qc`, ADR-0036 §3.2):
    `onTargetBases + offTargetBases = mappedQcPassBases`. -/
theorem longreadQc_adaptive_partition (minOv : Nat) (reads : List (Nat × Nat)) :
    sumReadBases (reads.filter (fun r => decide (minOv ≤ r.1))) +
      sumReadBases (reads.filter (fun r => !decide (minOv ≤ r.1))) =
        sumReadBases reads := by
  induction reads with
  | nil => rfl
  | cons r rest ih =>
    rcases r with ⟨ov, len⟩
    by_cases h : minOv ≤ ov
    · simp only [List.filter_cons, decide_eq_true h, Bool.not_true, Bool.false_eq_true,
        ite_true, ite_false, sumReadBases]
      omega
    · simp only [List.filter_cons, decide_eq_false h, Bool.not_false, Bool.false_eq_true,
        ite_true, ite_false, sumReadBases]
      omega

/-- Descending-sorted length or span list predicate for N50/N90/NG50 computation. -/
def SortedDesc : List Nat → Prop
  | [] => True
  | [_] => True
  | a :: b :: rest => b ≤ a ∧ SortedDesc (b :: rest)

private theorem SortedDesc.tail {a : Nat} {xs : List Nat} (h : SortedDesc (a :: xs)) :
    SortedDesc xs := by
  cases xs with
  | nil => trivial
  | cons _ _ => exact h.2

private theorem SortedDesc.head_ge :
    ∀ {a : Nat} {xs : List Nat}, SortedDesc (a :: xs) → ∀ y ∈ xs, y ≤ a
  | _, [], _, _, hmem => by cases hmem
  | a, b :: rest, ⟨hab, hrest⟩, y, hmem => by
    cases List.mem_cons.mp hmem with
    | inl heq => subst heq; exact hab
    | inr htail => exact Nat.le_trans (SortedDesc.head_ge hrest y htail) hab

/-- Exact integer sum of read lengths or phase-block spans. -/
def sumNat : List Nat → Nat
  | [] => 0
  | x :: rest => x + sumNat rest

/-- Cumulative descending quantile scan matching `compute_n50_n90` in
    `crates/bam-longread-qc/src/lib.rs` and `compute_nx` in `crates/vcf-phase-stats/src/lib.rs`. -/
def computeNxAux (acc target : Nat) : List Nat → Option Nat
  | [] => none
  | x :: rest =>
    if target ≤ acc + x then
      some x
    else
      computeNxAux (acc + x) target rest

/-- Exact N-statistic lookup for threshold `target` (`none` if `target = 0` or `sumNat xs < target`). -/
def computeNx (xs : List Nat) (target : Nat) : Option Nat :=
  if target == 0 then none else computeNxAux 0 target xs

private theorem computeNxAux_some_of_lt_le (xs : List Nat) (acc target : Nat)
    (hacc : acc < target) (hle : target ≤ acc + sumNat xs) :
    ∃ v, computeNxAux acc target xs = some v ∧ v ∈ xs := by
  induction xs generalizing acc with
  | nil =>
    simp only [sumNat, Nat.add_zero] at hle
    omega
  | cons x rest ih =>
    simp only [computeNxAux]
    split
    · exact ⟨x, rfl, List.mem_cons_self ..⟩
    · rename_i hnle
      have hacc' : acc + x < target := by omega
      have hle' : target ≤ (acc + x) + sumNat rest := by
        simp only [sumNat] at hle
        omega
      obtain ⟨v, hv, hmem⟩ := ih (acc + x) hacc' hle'
      exact ⟨v, hv, List.mem_cons_of_mem x hmem⟩

private theorem computeNxAux_none_of_gt (xs : List Nat) (acc target : Nat)
    (hgt : acc + sumNat xs < target) :
    computeNxAux acc target xs = none := by
  induction xs generalizing acc with
  | nil => rfl
  | cons x rest ih =>
    simp only [computeNxAux]
    have h1 : ¬ (target ≤ acc + x) := by
      simp only [sumNat] at hgt
      omega
    simp only [h1, ↓reduceIte]
    exact ih (acc + x) (by simp only [sumNat] at hgt; omega)

private theorem computeNxAux_mem {xs : List Nat} {acc target v : Nat}
    (h : computeNxAux acc target xs = some v) : v ∈ xs := by
  induction xs generalizing acc with
  | nil => cases h
  | cons x rest ih =>
    simp only [computeNxAux] at h
    split at h
    · exact (Option.some.inj h).symm ▸ List.mem_cons_self ..
    · exact List.mem_cons_of_mem x (ih h)

private theorem computeNxAux_mono_desc {xs : List Nat} (hdesc : SortedDesc xs)
    {acc t1 t2 v1 v2 : Nat} (ht : t1 ≤ t2)
    (h1 : computeNxAux acc t1 xs = some v1)
    (h2 : computeNxAux acc t2 xs = some v2) : v2 ≤ v1 := by
  induction xs generalizing acc with
  | nil => cases h1
  | cons x rest ih =>
    simp only [computeNxAux] at h1 h2
    split at h1
    · have hv1 : v1 = x := (Option.some.inj h1).symm
      subst hv1
      split at h2
      · have hv2 : v2 = v1 := (Option.some.inj h2).symm
        omega
      · exact SortedDesc.head_ge hdesc v2 (computeNxAux_mem h2)
    · rename_i hnot1
      have hnot2 : ¬ (t2 ≤ acc + x) := by omega
      simp only [hnot2, ↓reduceIte] at h2
      exact ih hdesc.tail h1 h2

private theorem computeNx_some_of_le {xs : List Nat} {target : Nat}
    (hpos : 0 < target) (hle : target ≤ sumNat xs) :
    ∃ v, computeNx xs target = some v ∧ v ∈ xs := by
  have hbeq : (target == 0) = false := beq_false_of_ne (by omega)
  simp only [computeNx, hbeq, Bool.false_eq_true, ↓reduceIte]
  exact computeNxAux_some_of_lt_le xs 0 target hpos (by omega)

private theorem computeNx_none_of_gt {xs : List Nat} {target : Nat}
    (hgt : sumNat xs < target) : computeNx xs target = none := by
  unfold computeNx
  split
  · rfl
  · exact computeNxAux_none_of_gt xs 0 target (by omega)

private theorem computeNx_mono_desc {xs : List Nat} (hdesc : SortedDesc xs)
    {t1 t2 v1 v2 : Nat} (ht : t1 ≤ t2)
    (h1 : computeNx xs t1 = some v1)
    (h2 : computeNx xs t2 = some v2) : v2 ≤ v1 := by
  unfold computeNx at h1 h2
  split at h1
  · cases h1
  · split at h2
    · cases h2
    · exact computeNxAux_mono_desc hdesc ht h1 h2

/-- Exact N50 / N90 quantile existence and ordering (`moonwater.bam-longread-qc`,
    ADR-0036 §3.2): for any non-empty descending list of positive read lengths,
    both `n50` (threshold `ceil(total / 2)`) and `n90` (threshold `ceil(0.9 * total)`)
    exist, belong to `xs`, and satisfy `n90 ≤ n50`. -/
theorem longreadQc_n50_n90_order (xs : List Nat)
    (hdesc : SortedDesc xs) (hne : xs ≠ []) (hpos : ∀ x ∈ xs, 0 < x) :
    let total := sumNat xs
    let t50 := (total + 1) / 2
    let t90 := (90 * total + 99) / 100
    ∃ n50 n90,
      computeNx xs t50 = some n50 ∧
      computeNx xs t90 = some n90 ∧
      n90 ≤ n50 ∧
      n50 ∈ xs ∧
      n90 ∈ xs := by
  have htot_pos : 0 < sumNat xs := by
    cases xs with
    | nil => exact absurd rfl hne
    | cons x rest =>
      have hx := hpos x (List.mem_cons_self ..)
      simp only [sumNat]
      omega
  obtain ⟨n50, hn50, hm50⟩ := computeNx_some_of_le (xs := xs) (target := (sumNat xs + 1) / 2)
    (by omega) (by omega)
  obtain ⟨n90, hn90, hm90⟩ := computeNx_some_of_le (xs := xs) (target := (90 * sumNat xs + 99) / 100)
    (by omega) (by omega)
  have hle : n90 ≤ n50 := computeNx_mono_desc hdesc (by omega) hn50 hn90
  exact ⟨n50, n90, hn50, hn90, hle, hm50, hm90⟩

/-- Exact phase-block NG50 ≤ N50 dominance and shortfall `none` guarantee
    (`moonwater.vcf-phase-stats`, ADR-0036 §3.3): whenever total phased span
    satisfies `sumNat spans ≤ genomeLen`, if `NG50` is defined then `N50` is
    defined with `NG50 ≤ N50` (both drawn from `spans`); when total phased span
    falls below `ceil(genomeLen / 2)`, `NG50` returns `none`. -/
theorem vcfPhaseStats_ng50_le_n50 (spans : List Nat) (genomeLen : Nat)
    (hdesc : SortedDesc spans) (hbound : sumNat spans ≤ genomeLen) :
    let tN50 := (sumNat spans + 1) / 2
    let tNG50 := (genomeLen + 1) / 2
    (∀ ng50, computeNx spans tNG50 = some ng50 →
      ∃ n50, computeNx spans tN50 = some n50 ∧ ng50 ≤ n50 ∧ ng50 ∈ spans ∧ n50 ∈ spans) ∧
    (sumNat spans < tNG50 → computeNx spans tNG50 = none) := by
  refine ⟨?_, fun hlt => computeNx_none_of_gt hlt⟩
  intro ng50 hng
  have htng_le : (genomeLen + 1) / 2 ≤ sumNat spans := by
    by_cases h : (genomeLen + 1) / 2 ≤ sumNat spans
    · exact h
    · have hnone := computeNx_none_of_gt (xs := spans) (target := (genomeLen + 1) / 2) (by omega)
      rw [hnone] at hng
      cases hng
  have htng_pos : 0 < (genomeLen + 1) / 2 := by
    by_cases hzero : (genomeLen + 1) / 2 = 0
    · simp [computeNx, hzero] at hng
    · omega
  have hsum_pos : 0 < sumNat spans := by omega
  obtain ⟨n50, hn50, hm50⟩ := computeNx_some_of_le (xs := spans) (target := (sumNat spans + 1) / 2)
    (by omega) (by omega)
  have hmng : ng50 ∈ spans := by
    unfold computeNx at hng
    split at hng
    · cases hng
    · exact computeNxAux_mem hng
  have hle : ng50 ≤ n50 := computeNx_mono_desc hdesc (by omega) hn50 hng
  exact ⟨n50, hn50, hle, hmng, hm50⟩

/-- Monotonicity of phase-block genomic span (`moonwater.vcf-phase-stats`, ADR-0036 §3.3):
    adding a new phased heterozygous variant at position `p` to block `[minPos, maxPos]`
    never shrinks its span `maxPos - minPos`. -/
theorem vcfPhaseStats_blockSpan_nonneg_and_mono (minPos maxPos p : Nat) (h : minPos ≤ maxPos) :
    maxPos - minPos ≤ max maxPos p - min minPos p := by
  omega

/-- Coverage-weighted `(n_mod, n_valid)` pair addition (`moonwater.mod-pileup-to-features`, ADR-0037 §4 #3). -/
def addModCounts (a b : Nat × Nat) : Nat × Nat :=
  (a.1 + b.1, a.2 + b.2)

/-- Associativity of exact integer `(n_mod, n_valid)` summation across `mod-pileup-merge` batches
    (`moonwater.mod-pileup-to-features`, ADR-0037 §4 #3). -/
theorem modPileupToFeatures_weighted_assoc (a b c : Nat × Nat) :
    addModCounts (addModCounts a b) c = addModCounts a (addModCounts b c) := by
  rcases a with ⟨a1, a2⟩
  rcases b with ⟨b1, b2⟩
  rcases c with ⟨c1, c2⟩
  simp only [addModCounts, Nat.add_assoc]

/-- Monotonicity of probe observation mask under tightening `minValidCoverage`
    (`moonwater.mod-pileup-to-features`, ADR-0037 §2.1). -/
theorem modPileupToFeatures_observed_mono (cov m1 m2 : Nat) (h : m1 ≤ m2) :
    m2 ≤ cov → m1 ≤ cov := by
  omega

/-- Exact integer clamping bound for cfDNA fragment midpoints (`moonwater.bam-bin-counts`, ADR-0037 §4 #4):
    clamping any integer coordinate `rawMid` to `[0, contigLen - 1]` stays strictly inside `[0, contigLen)`. -/
theorem bamBinCounts_midpoint_in_bounds (rawMid : Int) (contigLen : Nat) (h : 0 < contigLen) :
    let clamped : Int := min (max rawMid 0) ((contigLen - 1 : Nat) : Int)
    0 ≤ clamped ∧ clamped < (contigLen : Int) := by
  dsimp
  omega

/-- Disjoint short/long cfDNA fragment-length bound (`moonwater.bam-bin-counts`, ADR-0037 §2.2):
    when `shortHi < longLo`, `shortCount + longCount ≤ totalCount`. -/
theorem bamBinCounts_short_long_disjoint_bound
    (shortLo shortHi longLo longHi : Nat) (hDisj : shortHi < longLo) (lens : List Nat) :
    (lens.filter (fun l => decide (shortLo ≤ l ∧ l ≤ shortHi))).length +
      (lens.filter (fun l => decide (longLo ≤ l ∧ l ≤ longHi))).length ≤
        lens.length := by
  induction lens with
  | nil => simp
  | cons l rest ih =>
    by_cases hs : shortLo ≤ l ∧ l ≤ shortHi
    · have hl : ¬ (longLo ≤ l ∧ l ≤ longHi) := by omega
      simp only [List.filter_cons, decide_eq_true hs, decide_eq_false hl,
        Bool.false_eq_true, ite_true, ite_false, List.length_cons]
      omega
    · by_cases hl : longLo ≤ l ∧ l ≤ longHi
      · simp only [List.filter_cons, decide_eq_false hs, decide_eq_true hl,
          Bool.false_eq_true, ite_true, ite_false, List.length_cons]
        omega
      · simp only [List.filter_cons, decide_eq_false hs, decide_eq_false hl,
          Bool.false_eq_true, ite_false, List.length_cons]
        omega

/-- Masked integer linear dot product over `(weight, value, observed)` triples
    (`moonwater.linear-infer`, ADR-0037 §2.3). -/
def maskedDot (terms : List (Int × Int × Bool)) : Int :=
  match terms with
  | [] => 0
  | (w, x, obs) :: rest => (if obs then w * x else 0) + maskedDot rest

/-- Zero-contribution theorem for unobserved features (`moonwater.linear-infer`, ADR-0037 §2.3):
    when every entry has `observed = false`, `maskedDot = 0` regardless of weights or placeholder values. -/
theorem linearInfer_masked_dot_zero_unobserved (pairs : List (Int × Int)) :
    maskedDot (pairs.map (fun p => (p.1, p.2, false))) = 0 := by
  induction pairs with
  | nil => rfl
  | cons p rest ih =>
    simp [maskedDot, ih]

/-- Abstention gate monotonicity (`moonwater.linear-infer`, ADR-0037 §4 #2):
    raising `minObservedFeatures` (`m1 ≤ m2`) never turns an abstaining sample into a non-abstaining call. -/
theorem linearInfer_abstention_mono (obs m1 m2 : Nat) (h : m1 ≤ m2) :
    obs < m1 → obs < m2 := by
  omega

end Moonwater.CodecAndMetrics



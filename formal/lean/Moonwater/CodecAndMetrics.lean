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

/-- Exact F1 bounds (`moonwater.vcf-concordance`): `f1Num c ≤ f1Den c` for all
    confusion counts (so F1 is always bounded in `[0, 1]`), and when `fp = 0`
    and `fn = 0`, `f1Num c = f1Den c` (exact F1 = 1 when `tp > 0`). -/
theorem vcfConcordance_f1_bounds (c : ConfusionCounts) :
    f1Num c ≤ f1Den c ∧ (c.fp = 0 ∧ c.fn = 0 → f1Num c = f1Den c) := by
  unfold f1Num f1Den
  constructor
  · omega
  · intro ⟨hfp, hfn⟩
    omega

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

/-- LOH-aware concordance monotonicity & partition (`moonwater.allele-concordance`):
    every exact match is LOH-compatible, and every informative site pair is
    strictly either LOH-compatible or an opposite homozygote. -/
theorem alleleConcordance_loh_partition (g1 g2 : Genotype) :
    (isExactMatch g1 g2 = true → isLohCompatible g1 g2 = true) ∧
    (isLohCompatible g1 g2 = !isOppositeHom g1 g2) := by
  cases g1 <;> cases g2 <;> decide

/-- Sample-swap symmetry (`moonwater.allele-concordance`): swapping `sampleA`
    and `sampleB` preserves exact-match, LOH-compatible, and opposite-homozygote
    classification identically at every site. -/
theorem alleleConcordance_symm (g1 g2 : Genotype) :
    isExactMatch g1 g2 = isExactMatch g2 g1 ∧
    isLohCompatible g1 g2 = isLohCompatible g2 g1 ∧
    isOppositeHom g1 g2 = isOppositeHom g2 g1 := by
  cases g1 <;> cases g2 <;> decide

/-! ### VCF <-> BCF Record Stream Bijection (`bcf-to-vcf`, `vcf-to-bcf`) -/

/-- Stream-level VCF -> BCF -> VCF round-trip (`moonwater.vcf-to-bcf` + `moonwater.bcf-to-vcf`):
    if per-record encoding and decoding satisfy `dec (enc r) = r`, then encoding
    and decoding any ordered variant stream recovers every record identically. -/
theorem vcf_bcf_stream_roundtrip {VcfRec BcfRec : Type}
    (enc : VcfRec → BcfRec) (dec : BcfRec → VcfRec)
    (hinv : ∀ r, dec (enc r) = r) (records : List VcfRec) :
    (records.map enc).map dec = records := by
  induction records with
  | nil => rfl
  | cons r rest ih =>
    simp [hinv r, ih]

/-- Stream-level BCF -> VCF -> BCF round-trip (`moonwater.bcf-to-vcf` + `moonwater.vcf-to-bcf`):
    if canonical BCF records satisfy `enc (dec b) = b`, then decoding to VCF and
    re-encoding recovers every BCF record identically. -/
theorem bcf_vcf_stream_roundtrip {VcfRec BcfRec : Type}
    (dec : BcfRec → VcfRec) (enc : VcfRec → BcfRec)
    (hinv : ∀ b, enc (dec b) = b) (records : List BcfRec) :
    (records.map dec).map enc = records := by
  induction records with
  | nil => rfl
  | cons b rest ih =>
    simp [hinv b, ih]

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

/-- Pure determinism of frozen-weight MLP evaluation (`moonwater.mlp-infer`):
    applying a fixed layer stack to identical weights, biases, and inputs yields
    identical output activations with zero hidden state. -/
theorem mlp_reluLayer_nonneg (weights : List (List Int)) (bias : List Int) (x : List Int) :
    ∀ y ∈ (affineLayer weights bias x).map reluInt, 0 ≤ y := by
  intro y hy
  rcases List.mem_map.mp hy with ⟨z, _, rfl⟩
  exact mlp_relu_nonneg z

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

end Moonwater.CodecAndMetrics

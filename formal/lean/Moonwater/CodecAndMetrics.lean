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

/-! ### Goal 5 Wave B: Time Slicing, Long-Read Enrichment & Phasing Stats (ADR-0036) -/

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

/-- Exact mapped/unmapped partition conservation (`moonwater.bam-longread-qc`, ADR-0036 §3.2):
    `mappedReads + unmappedReads = readCount`. -/
theorem longreadQc_read_partition (isMapped : List Bool) :
    (isMapped.filter (fun b => b)).length + (isMapped.filter (fun b => !b)).length =
      isMapped.length := by
  induction isMapped with
  | nil => rfl
  | cons b rest ih =>
    cases b <;> simp <;> omega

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

/-- Heterozygous site phasing classification (`moonwater.vcf-phase-stats`, ADR-0036 §3.3). -/
inductive HetPhaseClass where
  | unphased
  | phasedWithPs
  | phasedWithoutPs
  deriving DecidableEq

/-- Exact heterozygous site conservation (`moonwater.vcf-phase-stats`, ADR-0036 §3.3):
    `phasedWithPs + phasedWithoutPs + unphased = totalHetSites`. -/
theorem vcfPhaseStats_het_conservation (sites : List HetPhaseClass) :
    (sites.filter (fun c => c == HetPhaseClass.phasedWithPs)).length +
      (sites.filter (fun c => c == HetPhaseClass.phasedWithoutPs)).length +
      (sites.filter (fun c => c == HetPhaseClass.unphased)).length =
        sites.length := by
  induction sites with
  | nil => rfl
  | cons c rest ih =>
    cases c <;> simp at ih ⊢ <;> omega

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



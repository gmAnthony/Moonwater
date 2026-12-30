/-
  Project Moonwater — Formal Specification Proofs: Sequence, Filter, and Rename Transforms
  Corresponds to contracts:
    - `specs/tools/seq-revcomp-v1.md` (`crates/seq-revcomp/src/lib.rs`)
    - `specs/tools/seq-filter-v1.md` (`crates/seq-filter/src/lib.rs`)
    - `specs/tools/vcf-filter-v1.md` (`crates/vcf-filter/src/lib.rs`)
    - `specs/tools/chrom-rename-v1.md` (`crates/chrom-rename/src/lib.rs`)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove exact algebraic invariants of the core record
  transforms:
    1. Full 16-symbol IUPAC DNA reverse-complement is an exact length-preserving
       involution (`revcomp (revcomp s) = s`).
    2. Record filtering (`seq-filter`, `vcf-filter`) is idempotent and commutes
       with list concatenation (guaranteeing chunked/parallel streaming invariance).
    3. Bijective contig renaming (`chrom-rename`) preserves record count and
       round-trips losslessly under the inverse mapping.
  They do not by themselves verify Rust FASTA/FASTQ/VCF/BED parsing or clinical validity.
-/

namespace Moonwater.SequenceTransforms

/-! ### IUPAC DNA Reverse-Complement (`seq-revcomp`) -/

/-- Complete 16-symbol IUPAC DNA alphabet supported by `moonwater.seq-revcomp`. -/
inductive IupacBase where
  | A | C | G | T
  | R | Y | S | W
  | K | M | B | D
  | H | V | N | Gap
deriving DecidableEq, Repr

/-- Exact IUPAC Watson-Crick base complement matching `crates/seq-revcomp/src/lib.rs`. -/
def complementBase : IupacBase → IupacBase
  | .A => .T
  | .T => .A
  | .C => .G
  | .G => .C
  | .R => .Y
  | .Y => .R
  | .S => .S
  | .W => .W
  | .K => .M
  | .M => .K
  | .B => .V
  | .V => .B
  | .D => .H
  | .H => .D
  | .N => .N
  | .Gap => .Gap

/-- Exact reverse-complement of an IUPAC DNA sequence. -/
def revcomp (s : List IupacBase) : List IupacBase :=
  (s.map complementBase).reverse

/-- Per-base complement is an exact involution across all 16 IUPAC symbols. -/
theorem complementBase_involutive (b : IupacBase) :
    complementBase (complementBase b) = b := by
  cases b <;> rfl

/-- Reverse-complement preserves sequence length identically. -/
theorem revcomp_length (s : List IupacBase) :
    (revcomp s).length = s.length := by
  simp [revcomp]

/-- Reverse-complement is an exact involution: `revcomp (revcomp s) = s`. -/
theorem revcomp_involutive (s : List IupacBase) :
    revcomp (revcomp s) = s := by
  unfold revcomp
  rw [List.map_reverse, List.reverse_reverse, List.map_map]
  have hcomp : complementBase ∘ complementBase = id := by
    funext b
    exact complementBase_involutive b
  simp [hcomp]

/-! ### Record Filtering (`seq-filter`, `vcf-filter`) -/

/-- Filtering commutes with stream concatenation, proving arbitrary chunk
    splitting yields identical filtered output to single-pass execution. -/
theorem filter_append {α : Type} (p : α → Bool) (xs ys : List α) :
    (xs ++ ys).filter p = xs.filter p ++ ys.filter p :=
  List.filter_append xs ys

/-- Filtering with a pure record predicate is idempotent: applying the same
    filter twice yields identical records. -/
theorem filter_idempotent {α : Type} (p : α → Bool) (xs : List α) :
    (xs.filter p).filter p = xs.filter p := by
  induction xs with
  | nil => rfl
  | cons x rest ih =>
    simp only [List.filter_cons]
    cases hp : p x with
    | false => exact ih
    | true => simp [hp, ih]

/-! ### Bijective Contig Renaming (`chrom-rename`) -/

/-- Applying a record-level contig rename preserves record count identically. -/
theorem rename_preserves_length {α β : Type} (f : α → β) (xs : List α) :
    (xs.map f).length = xs.length :=
  List.length_map f

/-- Bijective contig renaming (`∀ x, g (f x) = x`) is lossless and exactly
    invertible across every record in the stream. -/
theorem rename_bijective_roundtrip {α β : Type} (f : α → β) (g : β → α)
    (hinv : ∀ x, g (f x) = x) (xs : List α) :
    (xs.map f).map g = xs := by
  induction xs with
  | nil => rfl
  | cons x rest ih =>
    simp [hinv x, ih]

/-! ### Mott Quality-Trim Suffix Cut (`seq-trim`) -/

/-- Mott quality-trim scan over signed per-base deltas `(cutoff - Q_i)` walking
    from the 3' end: returns `(bestCutLen, bestScore)` where `0` represents keeping
    the full prefix (baseline score `0`). Matches `crates/seq-trim/src/lib.rs`. -/
def mottScan (deltas : List Int) (idx : Nat) (cur best : Int) (bestCut : Nat) : Nat × Int :=
  match deltas with
  | [] => (bestCut, best)
  | d :: rest =>
    let next := cur + d
    if best < next then
      mottScan rest (idx + 1) next next (idx + 1)
    else
      mottScan rest (idx + 1) next best bestCut

private theorem mottScan_bounds (deltas : List Int) (idx : Nat) (cur best : Int) (bestCut : Nat)
    (hcut : bestCut ≤ idx) (hbest : 0 ≤ best) :
    let res := mottScan deltas idx cur best bestCut
    res.1 ≤ idx + deltas.length ∧ 0 ≤ res.2 := by
  induction deltas generalizing idx cur best bestCut with
  | nil =>
    simp only [mottScan, List.length_nil, Nat.add_zero]
    exact ⟨hcut, hbest⟩
  | cons d rest ih =>
    simp only [mottScan, List.length_cons]
    split
    · rename_i hlt
      have h := ih (idx + 1) (cur + d) (cur + d) (idx + 1) (Nat.le_refl _) (by omega)
      simpa [Nat.add_assoc, Nat.add_comm, Nat.add_left_comm] using h
    · have h := ih (idx + 1) (cur + d) best bestCut (by omega) hbest
      simpa [Nat.add_assoc, Nat.add_comm, Nat.add_left_comm] using h

/-- Exact safety and non-negativity of Mott quality trimming (`moonwater.seq-trim`):
    for every quality-delta sequence, the chosen 3' cut length is bounded by
    `deltas.length` and achieves score `≥ 0`. -/
theorem seqTrim_mott_bounds (deltas : List Int) :
    let res := mottScan deltas 0 0 0 0
    res.1 ≤ deltas.length ∧ 0 ≤ res.2 := by
  simpa using mottScan_bounds deltas 0 0 0 0 (Nat.le_refl 0) (Int.le_refl 0)

/-! ### Deterministic Format Classification (`seq-detect`) -/

/-- Sequence file format classification emitted by `moonwater.seq-detect`. -/
inductive SeqFormat where
  | Fasta
  | Fastq
  | Unknown
deriving DecidableEq, Repr

/-- First-byte format classifier (`'>'` = 62 -> FASTA, `'@'` = 64 -> FASTQ). -/
def classifyFirstByte (b : UInt8) : SeqFormat :=
  if b == 62 then .Fasta
  else if b == 64 then .Fastq
  else .Unknown

/-- Totality and mutual exclusivity of `moonwater.seq-detect` format classification:
    every leading byte maps to a unique format class, with `'>'` -> FASTA and
    `'@'` -> FASTQ. -/
theorem seqDetect_classify_exclusive (b : UInt8) :
    (classifyFirstByte b = .Fasta ↔ b = 62) ∧
    (classifyFirstByte b = .Fastq ↔ b = 64) := by
  unfold classifyFirstByte
  constructor
  · by_cases h1 : b = 62
    · subst h1; decide
    · by_cases h2 : b = 64
      · subst h2; decide
      · simp [h1, h2]
  · by_cases h1 : b = 62
    · subst h1; decide
    · by_cases h2 : b = 64
      · subst h2; decide
      · simp [h1, h2]

/-! ### Lockstep Paired-End FASTQ Mate Checking (`fastq-pair-check`) -/

/-- Exact lockstep mate-pair check (`moonwater.fastq-pair-check`): returns `true`
    iff `r1` and `r2` have identical length and matching mate IDs at every position. -/
def pairsMatch {α : Type} [BEq α] : List α → List α → Bool
  | [], [] => true
  | a :: as, b :: bs => (a == b) && pairsMatch as bs
  | _, _ => false

/-- Exact soundness and symmetry of `moonwater.fastq-pair-check`: `pairsMatch r1 r2`
    is `true` iff `r1 = r2` (implying equal record counts and pairwise ID equality). -/
theorem fastqPairCheck_iff_eq {α : Type} [DecidableEq α] (r1 r2 : List α) :
    pairsMatch r1 r2 = true ↔ r1 = r2 := by
  induction r1 generalizing r2 with
  | nil =>
    cases r2 with
    | nil => simp [pairsMatch]
    | cons _ _ => simp [pairsMatch]
  | cons a as ih =>
    cases r2 with
    | nil => simp [pairsMatch]
    | cons b bs =>
      simp only [pairsMatch, Bool.and_eq_true, beq_iff_eq, ih, List.cons.injEq]

/-! ### Deterministic Masking Redaction (`redact`) -/

/-- Constant-mask byte redaction (`moonwater.redact`): preserves record byte
    length and is strictly idempotent (`redact (redact xs) = redact xs`). -/
theorem redact_mask_length_and_idempotent {α : Type} (mask : α) (xs : List α) :
    (xs.map (fun _ => mask)).length = xs.length ∧
    (xs.map (fun _ => mask)).map (fun _ => mask) = xs.map (fun _ => mask) := by
  constructor
  · exact List.length_map _
  · induction xs with
    | nil => rfl
    | cons _ rest ih => simp [ih]

end Moonwater.SequenceTransforms

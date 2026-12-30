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

end Moonwater.SequenceTransforms

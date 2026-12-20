/-
  Project Moonwater — Formal Specification Proofs: Methylation Pileup Monoid
  Corresponds to:
    - `docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md` (ADR-0018)
    - `specs/tools/mod-pileup-merge-v1.md` (`crates/mod-pileup-merge/src/lib.rs`)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove that keyed per-CpG base-modification count tables
  (`(chrom, start, strand) ↦ (modCount, unmodCount)`) form a commutative monoid
  with `validCov = modCount + unmodCount` preservation. Consequently, ANY
  intraoperative Nanopore sequencing batch schedule or merge tree yields the
  exact same site counts as processing the complete end-of-run BAM in one pass.
  They do not by themselves verify Rust I/O code or clinical validity.
-/

namespace Moonwater.ModPileupMonoid

/-- Exact per-site base-modification counts matching `SiteCounts` in
    `crates/mod-pileup-merge/src/lib.rs`. -/
structure SiteCounts where
  modCount : Nat
  unmodCount : Nat
deriving DecidableEq, Repr

/-- Total valid coverage at a site (`validCov = modCount + unmodCount`). -/
def SiteCounts.validCov (c : SiteCounts) : Nat :=
  c.modCount + c.unmodCount

/-- Identity counts for an unobserved CpG site. -/
def SiteCounts.zero : SiteCounts where
  modCount := 0
  unmodCount := 0

/-- Exact additive merge of two observations at the same `(chrom, start, strand)` site. -/
def SiteCounts.add (a b : SiteCounts) : SiteCounts where
  modCount := a.modCount + b.modCount
  unmodCount := a.unmodCount + b.unmodCount

/-- Total keyed pileup table mapping any site key `κ` to its accumulated counts. -/
abbrev PileupTable (κ : Type) := κ → SiteCounts

/-- Empty pileup table (0 observations at every site). -/
def PileupTable.empty {κ : Type} : PileupTable κ :=
  fun _ => SiteCounts.zero

/-- Pointwise commutative-monoid merge of two pileup tables (`moonwater.mod-pileup-merge`). -/
def PileupTable.merge {κ : Type} (a b : PileupTable κ) : PileupTable κ :=
  fun k => (a k).add (b k)

/-- Serial accumulation of an ordered list of intraoperative sequencing batch pileups. -/
def mergeBatches {κ : Type} (batches : List (PileupTable κ)) : PileupTable κ :=
  batches.foldl PileupTable.merge PileupTable.empty

/-- Hierarchical / chunked accumulation over an arbitrary grouping of batch streams. -/
def mergeChunked {κ : Type} (chunks : List (List (PileupTable κ))) : PileupTable κ :=
  chunks.foldl (fun acc chunk => acc.merge (mergeBatches chunk)) PileupTable.empty

/-! ### SiteCounts & PileupTable Commutative Monoid Laws -/

private theorem siteCounts_add_zero_left (c : SiteCounts) :
    SiteCounts.zero.add c = c := by
  cases c
  simp [SiteCounts.add, SiteCounts.zero]

private theorem siteCounts_add_zero_right (c : SiteCounts) :
    c.add SiteCounts.zero = c := by
  cases c
  simp [SiteCounts.add, SiteCounts.zero]

private theorem siteCounts_add_assoc (a b c : SiteCounts) :
    (a.add b).add c = a.add (b.add c) := by
  cases a; cases b; cases c
  simp [SiteCounts.add, Nat.add_assoc]

private theorem siteCounts_add_comm (a b : SiteCounts) :
    a.add b = b.add a := by
  cases a; cases b
  simp [SiteCounts.add, Nat.add_comm]

/-- Left identity: `merge empty a = a`. -/
theorem merge_empty_left {κ : Type} (a : PileupTable κ) :
    PileupTable.empty.merge a = a := by
  funext k
  exact siteCounts_add_zero_left (a k)

/-- Right identity: `merge a empty = a`. -/
theorem merge_empty_right {κ : Type} (a : PileupTable κ) :
    a.merge PileupTable.empty = a := by
  funext k
  exact siteCounts_add_zero_right (a k)

/-- Associativity: `merge (merge a b) c = merge a (merge b c)`. -/
theorem merge_assoc {κ : Type} (a b c : PileupTable κ) :
    (a.merge b).merge c = a.merge (b.merge c) := by
  funext k
  exact siteCounts_add_assoc (a k) (b k) (c k)

/-- Commutativity: `merge a b = merge b a` (batch arrival order cannot alter counts). -/
theorem merge_comm {κ : Type} (a b : PileupTable κ) :
    a.merge b = b.merge a := by
  funext k
  exact siteCounts_add_comm (a k) (b k)

/-- Exact coverage conservation & monotonicity: merging adds `validCov` additively
    and never reduces coverage at any site (`minValidCov` threshold monotonicity). -/
theorem merge_validCov_add {κ : Type} (a b : PileupTable κ) (k : κ) :
    ((a.merge b) k).validCov = (a k).validCov + (b k).validCov := by
  simp only [PileupTable.merge, SiteCounts.add, SiteCounts.validCov]
  omega

/-! ### Intraoperative Batch Partition Invariance -/

private theorem foldl_merge_shift {κ : Type} (batches : List (PileupTable κ))
    (init : PileupTable κ) :
    batches.foldl PileupTable.merge init = init.merge (mergeBatches batches) := by
  induction batches generalizing init with
  | nil =>
    simp [mergeBatches, merge_empty_right]
  | cons b rest ih =>
    simp only [List.foldl_cons, mergeBatches]
    rw [ih (init.merge b)]
    rw [ih (PileupTable.empty.merge b)]
    rw [merge_empty_left, merge_assoc]

/-- Homomorphism over batch stream concatenation:
    `mergeBatches (xs ++ ys) = merge (mergeBatches xs) (mergeBatches ys)`. -/
theorem mergeBatches_append {κ : Type} (xs ys : List (PileupTable κ)) :
    mergeBatches (xs ++ ys) = (mergeBatches xs).merge (mergeBatches ys) := by
  unfold mergeBatches
  rw [List.foldl_append]
  exact foldl_merge_shift ys _

private theorem foldl_chunked_shift {κ : Type} (chunks : List (List (PileupTable κ)))
    (init : PileupTable κ) :
    chunks.foldl (fun acc chunk => acc.merge (mergeBatches chunk)) init =
      init.merge (mergeBatches chunks.flatten) := by
  induction chunks generalizing init with
  | nil =>
    simp [mergeBatches, merge_empty_right]
  | cons c rest ih =>
    simp only [List.foldl_cons, List.flatten_cons]
    rw [ih (init.merge (mergeBatches c)), mergeBatches_append, merge_assoc]

/-- Arbitrary intraoperative batching invariance: splitting a sequencing run into
    ANY sequence of real-time chunks and merging incrementally yields the exact
    same pileup counts as merging the flattened stream at the end of the run. -/
theorem mergeChunked_eq_mergeBatches {κ : Type} (chunks : List (List (PileupTable κ))) :
    mergeChunked chunks = mergeBatches chunks.flatten := by
  unfold mergeChunked
  rw [foldl_chunked_shift, merge_empty_left]

end Moonwater.ModPileupMonoid

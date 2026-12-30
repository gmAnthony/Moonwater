/-
  Project Moonwater — Formal Specification Proofs: Genomic Index Soundness
  Corresponds to:
    - `docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md` (ADR-0017 Pillar 5)
    - `crates/bamio/src/index.rs` (SAMv1 §4.1.1 VirtualOffset & §5.3 / CSIv1 §3 `reg2bin`/`reg2bins`)
    - `packages/moonwater-wasm/src/indexing.ts` (`File.slice()` browser random-access slicing)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove:
    1. SAMv1 §4.1.1 64-bit packed `VirtualOffset` (`coffset << 16 | uoffset`) is
       bijective for valid `uoffset < 65536` and strictly order-preserving with
       respect to lexicographic `(coffset, uoffset)` file order.
    2. CSIv1 §3 / SAMv1 §5.3 hierarchical bin levels have strictly disjoint ID
       ranges (zero cross-level bin collisions).
    3. Every coordinate inside a bounded interval `[beg, end)` lies in its
       assigned `reg2bin` bucket.
    4. Soundness of `reg2bins` region querying: for ANY alignment `[alBeg, alEnd)`
       and query `[qBeg, qEnd)` sharing at least one coordinate `x`, the bin
       `reg2bin alBeg alEnd` is guaranteed to appear in `reg2bins qBeg qEnd`
       (so indexed slicing never silently drops an overlapping record).
  They do not by themselves verify Rust/TypeScript binary parsing or clinical validity.
-/

namespace Moonwater.GenomicIndex

/-! ### SAMv1 §4.1.1 BGZF Virtual Offsets -/

/-- Packed BGZF virtual offset `coffset * 65536 + uoffset` (`coffset << 16 | uoffset`). -/
def packVirtualOffset (coffset uoffset : Nat) : Nat :=
  coffset * 65536 + uoffset

/-- Extract the 48-bit compressed block file offset (`v >> 16`). -/
def voffsetCoffset (v : Nat) : Nat :=
  v / 65536

/-- Extract the 16-bit uncompressed in-block byte offset (`v & 0xFFFF`). -/
def voffsetUoffset (v : Nat) : Nat :=
  v % 65536

/-- Round-trip projection: packing `(coffset, uoffset)` with `uoffset < 65536`
    recovers both components losslessly. -/
theorem virtualOffset_roundtrip (c u : Nat) (hu : u < 65536) :
    voffsetCoffset (packVirtualOffset c u) = c ∧
    voffsetUoffset (packVirtualOffset c u) = u := by
  unfold voffsetCoffset voffsetUoffset packVirtualOffset
  omega

/-- Order isomorphism: comparing packed 64-bit virtual offsets (`v1 < v2`) is
    strictly equivalent to lexicographic `(coffset, uoffset)` file order. -/
theorem virtualOffset_order_lex (c1 u1 c2 u2 : Nat)
    (hu1 : u1 < 65536) (hu2 : u2 < 65536) :
    packVirtualOffset c1 u1 < packVirtualOffset c2 u2 ↔
      c1 < c2 ∨ (c1 = c2 ∧ u1 < u2) := by
  unfold packVirtualOffset
  omega

/-! ### CSIv1 §3 / SAMv1 §5.3 Hierarchical Binning (`reg2bin` & `reg2bins`) -/

/-- Starting bin ID for level `l` in the 8-ary CSIv1/BAI tree:
    `levelOffset 0 = 0`, `levelOffset (l + 1) = levelOffset l + 2^(3 * l)`.
    Matches `t += 1 << (l * 3)` in `crates/bamio/src/index.rs::reg2bins`. -/
def levelOffset : Nat → Nat
  | 0 => 0
  | l + 1 => levelOffset l + 2 ^ (3 * l)

/-- Bit-shift at level `l` (`0 ≤ l ≤ depth`) for parameters `(minShift, depth)`.
    Matches `s = min_shift + 3 * (depth - l)` in `reg2bins`. -/
def levelShift (minShift depth l : Nat) : Nat :=
  minShift + 3 * (depth - l)

/-- Bin ID assigned to coordinate `x` at level `l`. -/
def coordBin (minShift depth l x : Nat) : Nat :=
  levelOffset l + x / 2 ^ (levelShift minShift depth l)

/-- Helper: find the deepest level `l ≤ maxLevel` where `beg` and `endInc` share
    the same bucket (`beg / 2^s = endInc / 2^s`). -/
def deepestSharedLevel (minShift depth : Nat) (beg endInc : Nat) : Nat → Nat
  | 0 => 0
  | l + 1 =>
    let s := levelShift minShift depth (l + 1)
    if beg / 2 ^ s == endInc / 2 ^ s then
      l + 1
    else
      deepestSharedLevel minShift depth beg endInc l

/-- Exact generalized CSIv1 §3 / SAMv1 §5.3 `reg2bin(beg, end, minShift, depth)`
    for a non-empty 0-based half-open interval `[beg, end)` (`endInc = end - 1`). -/
def reg2binLevel (minShift depth beg end_ : Nat) : Nat :=
  deepestSharedLevel minShift depth beg (end_ - 1) depth

/-- Bin ID assigned to `[beg, end)` by CSIv1 `reg2bin`. -/
def reg2bin (minShift depth beg end_ : Nat) : Nat :=
  coordBin minShift depth (reg2binLevel minShift depth beg end_) beg

/-- Specification predicate for membership in `reg2bins(qBeg, qEnd, minShift, depth)`:
    matches `for l in 0..=depth { for b in (t + qBeg>>s)..=(t + (qEnd-1)>>s) }`
    in `crates/bamio/src/index.rs::reg2bins`. -/
def InReg2Bins (minShift depth qBeg qEnd bin : Nat) : Prop :=
  ∃ l, l ≤ depth ∧
    coordBin minShift depth l qBeg ≤ bin ∧
    bin ≤ coordBin minShift depth l (qEnd - 1)

/-! ### Helper Arithmetic Lemmas -/

private theorem levelOffset_mono {l1 l2 : Nat} (h : l1 ≤ l2) :
    levelOffset l1 ≤ levelOffset l2 := by
  induction h with
  | refl => exact Nat.le_refl _
  | step _ ih =>
    simp only [levelOffset]
    exact Nat.le_trans ih (Nat.le_add_right _ _)

/-- Disjointness of CSIv1/BAI bin levels: any valid bucket index `x < 2^(3 * l1)`
    at level `l1` has a strictly smaller bin ID than `levelOffset l2` for all `l1 < l2`. -/
theorem levelOffset_disjoint {l1 l2 x : Nat} (hlt : l1 < l2) (hx : x < 2 ^ (3 * l1)) :
    levelOffset l1 + x < levelOffset l2 := by
  have h1 : levelOffset (l1 + 1) ≤ levelOffset l2 := levelOffset_mono hlt
  simp only [levelOffset] at h1
  omega

private theorem deepestSharedLevel_le (minShift depth beg endInc k : Nat) :
    deepestSharedLevel minShift depth beg endInc k ≤ k := by
  induction k with
  | zero => exact Nat.le_refl 0
  | succ l ih =>
    simp only [deepestSharedLevel]
    split
    · exact Nat.le_refl (l + 1)
    · exact Nat.le_trans ih (Nat.le_succ l)

private theorem deepestSharedLevel_eq_bucket (minShift depth beg endInc k : Nat)
    (hbeg : beg < 2 ^ (minShift + 3 * depth))
    (hend : endInc < 2 ^ (minShift + 3 * depth)) :
    let l := deepestSharedLevel minShift depth beg endInc k
    beg / 2 ^ (levelShift minShift depth l) = endInc / 2 ^ (levelShift minShift depth l) := by
  induction k with
  | zero =>
    simp only [deepestSharedLevel, levelShift, Nat.sub_zero]
    rw [Nat.div_eq_of_lt hbeg, Nat.div_eq_of_lt hend]
  | succ l ih =>
    simp only [deepestSharedLevel]
    split
    · rename_i heq
      exact beq_iff_eq.mp heq
    · exact ih

private theorem div_mono_left {a b d : Nat} (hab : a ≤ b) :
    a / d ≤ b / d :=
  Nat.div_le_div_right hab

/-- Containment lemma: for any non-empty bounded interval `[beg, end)` and any
    coordinate `x ∈ [beg, end)`, `x` maps to the exact same bin at `reg2binLevel`
    as `beg` (i.e., `coordBin ... (reg2binLevel ...) x = reg2bin ... beg end`). -/
theorem reg2bin_covers_interval (minShift depth beg end_ x : Nat)
    (hnonempty : beg < end_)
    (hbound : end_ ≤ 2 ^ (minShift + 3 * depth))
    (hlo : beg ≤ x) (hhi : x < end_) :
    coordBin minShift depth (reg2binLevel minShift depth beg end_) x =
      reg2bin minShift depth beg end_ := by
  have hbeg_lt : beg < 2 ^ (minShift + 3 * depth) := Nat.lt_of_lt_of_le hnonempty hbound
  have hend_lt : end_ - 1 < 2 ^ (minShift + 3 * depth) := by omega
  have heq := deepestSharedLevel_eq_bucket minShift depth beg (end_ - 1) depth hbeg_lt hend_lt
  have hx_le : x ≤ end_ - 1 := by omega
  have h1 : beg / 2 ^ (levelShift minShift depth (reg2binLevel minShift depth beg end_)) ≤
      x / 2 ^ (levelShift minShift depth (reg2binLevel minShift depth beg end_)) :=
    div_mono_left hlo
  have h2 : x / 2 ^ (levelShift minShift depth (reg2binLevel minShift depth beg end_)) ≤
      (end_ - 1) / 2 ^ (levelShift minShift depth (reg2binLevel minShift depth beg end_)) :=
    div_mono_left hx_le
  unfold reg2bin coordBin reg2binLevel at *
  omega

/-- Core CSIv1 / SAMv1 `.bai`/`.tbi`/`.csi` region-query soundness theorem:
    For ANY non-empty alignment `[alBeg, alEnd)` and query `[qBeg, qEnd)` within
    the index span `2^(minShift + 3 * depth)`, if they share at least one base
    coordinate `x` (`alBeg ≤ x < alEnd` and `qBeg ≤ x < qEnd`), then the bin
    `reg2bin minShift depth alBeg alEnd` is guaranteed to lie in
    `InReg2Bins minShift depth qBeg qEnd`. -/
theorem reg2bins_overlap_sound (minShift depth alBeg alEnd qBeg qEnd x : Nat)
    (hal : alBeg < alEnd)
    (halBound : alEnd ≤ 2 ^ (minShift + 3 * depth))
    (hxAlLo : alBeg ≤ x) (hxAlHi : x < alEnd)
    (hxQLo : qBeg ≤ x) (hxQHi : x < qEnd) :
    InReg2Bins minShift depth qBeg qEnd (reg2bin minShift depth alBeg alEnd) := by
  let l := reg2binLevel minShift depth alBeg alEnd
  have hl : l ≤ depth := deepestSharedLevel_le minShift depth alBeg (alEnd - 1) depth
  have hcover : coordBin minShift depth l x = reg2bin minShift depth alBeg alEnd :=
    reg2bin_covers_interval minShift depth alBeg alEnd x hal halBound hxAlLo hxAlHi
  have hxQEnd : x ≤ qEnd - 1 := by omega
  have hlo : coordBin minShift depth l qBeg ≤ coordBin minShift depth l x := by
    unfold coordBin
    exact Nat.add_le_add_left (div_mono_left hxQLo) _
  have hhi : coordBin minShift depth l x ≤ coordBin minShift depth l (qEnd - 1) := by
    unfold coordBin
    exact Nat.add_le_add_left (div_mono_left hxQEnd) _
  refine ⟨l, hl, ?_, ?_⟩
  · rw [← hcover]; exact hlo
  · rw [← hcover]; exact hhi

/-! ### SAMv1 §5.2 Linear Index Coverage (`bam-index`) & Multi-Batch Concatenation (`bam-cat`) -/

/-- SAMv1 §5.2 16 KiB linear-index window size (`1 << 14 = 16384`). -/
def LINEAR_WINDOW_SIZE : Nat := 16384

/-- Linear-index window coverage (`moonwater.bam-index`): if an alignment
    `[alBeg, alEnd)` overlaps any coordinate `x` in 16 KiB window `w`
    (`w = x / 16384`), then `w` lies in `[alBeg / 16384, (alEnd - 1) / 16384]`,
    guaranteeing the SAMv1 linear index records a virtual offset at or before
    this alignment. -/
theorem linearIndex_window_covers (alBeg alEnd x : Nat)
    (hlo : alBeg ≤ x) (hhi : x < alEnd) :
    alBeg / LINEAR_WINDOW_SIZE ≤ x / LINEAR_WINDOW_SIZE ∧
    x / LINEAR_WINDOW_SIZE ≤ (alEnd - 1) / LINEAR_WINDOW_SIZE := by
  exact ⟨div_mono_left hlo, div_mono_left (by omega)⟩

/-- Multi-batch BAM concatenation associativity (`moonwater.bam-cat`):
    grouping input BAM record streams into arbitrary sequential batches
    produces the exact same ordered record stream. -/
theorem bamCat_records_assoc {Rec : Type} (batches : List (List (List Rec))) :
    (batches.map List.flatten).flatten = batches.flatten.flatten := by
  induction batches with
  | nil => rfl
  | cons b rest ih =>
    simp only [List.map_cons, List.flatten_cons, List.flatten_append, ih]

end Moonwater.GenomicIndex

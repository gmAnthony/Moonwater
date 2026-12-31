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

/-- Exact signed integer sum of a quality-delta slice. -/
def sumInt : List Int → Int
  | [] => 0
  | d :: ds => d + sumInt ds

private theorem sumInt_append (xs ys : List Int) :
    sumInt (xs ++ ys) = sumInt xs + sumInt ys := by
  induction xs with
  | nil => simp [sumInt]
  | cons x rest ih =>
    simp only [List.cons_append, sumInt, ih]
    omega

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

private theorem mottScan_spec (rest pref : List Int) (best : Int) (bestCut : Nat)
    (hcut : bestCut ≤ pref.length)
    (hatt : sumInt (pref.take bestCut) = best)
    (hmax : ∀ k, k ≤ pref.length → sumInt (pref.take k) ≤ best)
    (htie : ∀ k, k < bestCut → sumInt (pref.take k) < best) :
    let all := pref ++ rest
    let res := mottScan rest pref.length (sumInt pref) best bestCut
    res.1 ≤ all.length ∧
      sumInt (all.take res.1) = res.2 ∧
      (∀ k, k ≤ all.length → sumInt (all.take k) ≤ res.2) ∧
      (∀ k, k < res.1 → sumInt (all.take k) < res.2) := by
  induction rest generalizing pref best bestCut with
  | nil =>
    simp only [List.append_nil, mottScan]
    exact ⟨hcut, hatt, hmax, htie⟩
  | cons d tl ih =>
    let pref' := pref ++ [d]
    have hall_eq : pref' ++ tl = pref ++ (d :: tl) := by
      simp [pref', List.append_assoc]
    have hlen' : pref'.length = pref.length + 1 := by
      simp [pref']
    have hsum' : sumInt pref' = sumInt pref + d := by
      simp [pref', sumInt_append, sumInt]
    have htake_old : ∀ k, k ≤ pref.length → pref'.take k = pref.take k := by
      intro k hk
      exact List.take_append_of_le_length hk
    have htake_full : pref'.take pref'.length = pref' := List.take_length
    simp only [mottScan]
    split
    · rename_i hlt
      have hbest'_eq : sumInt (pref'.take pref'.length) = sumInt pref + d := by
        rw [htake_full, hsum']
      have hmax' : ∀ k, k ≤ pref'.length → sumInt (pref'.take k) ≤ sumInt pref + d := by
        intro k hk
        by_cases hkle : k ≤ pref.length
        · rw [htake_old k hkle]
          have := hmax k hkle
          omega
        · have hkeq : k = pref'.length := by omega
          subst hkeq
          rw [hbest'_eq]
          omega
      have htie' : ∀ k, k < pref'.length → sumInt (pref'.take k) < sumInt pref + d := by
        intro k hk
        have hkle : k ≤ pref.length := by omega
        rw [htake_old k hkle]
        have := hmax k hkle
        omega
      have h := ih pref' (sumInt pref + d) pref'.length (Nat.le_refl _) hbest'_eq hmax' htie'
      simpa only [hall_eq, hlen', hsum'] using h
    · rename_i hnlt
      have hcut' : bestCut ≤ pref'.length := by omega
      have hatt' : sumInt (pref'.take bestCut) = best := by
        rw [htake_old bestCut hcut, hatt]
      have hmax' : ∀ k, k ≤ pref'.length → sumInt (pref'.take k) ≤ best := by
        intro k hk
        by_cases hkle : k ≤ pref.length
        · rw [htake_old k hkle]
          exact hmax k hkle
        · have hkeq : k = pref'.length := by omega
          subst hkeq
          rw [htake_full, hsum']
          omega
      have htie' : ∀ k, k < bestCut → sumInt (pref'.take k) < best := by
        intro k hk
        rw [htake_old k (by omega)]
        exact htie k hk
      have h := ih pref' best bestCut hcut' hatt' hmax' htie'
      simpa only [hall_eq, hlen', hsum'] using h

/-- Exact safety, global optimality, and smallest-cut tie-breaking of Mott quality
    trimming (`moonwater.seq-trim`): for every quality-delta sequence, `mottScan`
    selects a valid cut index achieving a non-negative global maximum prefix sum
    over all cuts `0 ≤ k ≤ deltas.length`, strictly beating every smaller cut. -/
theorem seqTrim_mott_bounds (deltas : List Int) :
    let res := mottScan deltas 0 0 0 0
    res.1 ≤ deltas.length ∧
      sumInt (deltas.take res.1) = res.2 ∧
      0 ≤ res.2 ∧
      (∀ k, k ≤ deltas.length → sumInt (deltas.take k) ≤ res.2) ∧
      (∀ k, k < res.1 → sumInt (deltas.take k) < res.2) := by
  have h := mottScan_spec deltas [] 0 0 (Nat.le_refl 0) rfl
    (fun _ _ => by simp [sumInt])
    (fun k hk => by omega)
  dsimp only [List.nil_append, List.length_nil, sumInt] at h
  refine ⟨h.1, h.2.1, ?_, h.2.2.1, h.2.2.2⟩
  have h0 := h.2.2.1 0 (Nat.zero_le _)
  simpa [sumInt] using h0

/-! ### Deterministic Multi-Byte Format Classification (`seq-detect`) -/

/-- Compressed container codecs recognized strictly at byte offset 0. -/
inductive CompressionCodec where
  | Gzip
  | Bzip2
  | Zstd
  | Xz
deriving DecidableEq, Repr

/-- Sequence file format classification emitted by `moonwater.seq-detect`. -/
inductive SeqFormat where
  | Empty
  | Compressed (codec : CompressionCodec)
  | Fasta
  | Fastq
  | Unknown
deriving DecidableEq, Repr

/-- Skip leading LF (`10`) and CR (`13`) bytes after offset-0 magic checks. -/
def skipLeadingNewlines : List UInt8 → List UInt8
  | 10 :: rest => skipLeadingNewlines rest
  | 13 :: rest => skipLeadingNewlines rest
  | xs => xs

/-- Multi-byte format detector matching `crates/seq-detect/src/lib.rs`:
    compressed magic bytes are checked strictly at byte offset 0; otherwise
    leading LF/CR blank lines are skipped before checking `'>'` (62) or `'@'` (64). -/
def detectBytes : List UInt8 → SeqFormat
  | [] => .Empty
  | 0x1f :: rest =>
    match rest with
    | 0x8b :: _ => .Compressed .Gzip
    | _ => .Unknown
  | 0x42 :: rest =>
    match rest with
    | 0x5a :: 0x68 :: _ => .Compressed .Bzip2
    | _ => .Unknown
  | 0x28 :: rest =>
    match rest with
    | 0xb5 :: 0x2f :: 0xfd :: _ => .Compressed .Zstd
    | _ => .Unknown
  | 0xfd :: rest =>
    match rest with
    | 0x37 :: 0x7a :: 0x58 :: 0x5a :: 0x00 :: _ => .Compressed .Xz
    | _ => .Unknown
  | xs =>
    match skipLeadingNewlines xs with
    | [] => .Empty
    | 62 :: _ => .Fasta
    | 64 :: _ => .Fastq
    | _ => .Unknown

private theorem skipLeadingNewlines_blanks_append :
    ∀ (blanks tail : List UInt8),
      (∀ b ∈ blanks, b = 10 ∨ b = 13) →
      skipLeadingNewlines (blanks ++ tail) = skipLeadingNewlines tail
  | [], _, _ => rfl
  | b :: rest, tail, hbl => by
    have hb := hbl b (List.mem_cons_self ..)
    have hrest : ∀ c ∈ rest, c = 10 ∨ c = 13 := fun c hc => hbl c (List.mem_cons_of_mem b hc)
    cases hb with
    | inl h10 =>
      subst h10
      simp only [List.cons_append, skipLeadingNewlines]
      exact skipLeadingNewlines_blanks_append rest tail hrest
    | inr h13 =>
      subst h13
      simp only [List.cons_append, skipLeadingNewlines]
      exact skipLeadingNewlines_blanks_append rest tail hrest

private theorem detectBytes_blanks_append :
    ∀ (blanks tail : List UInt8),
      (∀ b ∈ blanks, b = 10 ∨ b = 13) →
      (match blanks with
       | [] => True
       | b :: _ => b = 10 ∨ b = 13) →
      detectBytes (blanks ++ tail) =
        match blanks with
        | [] => detectBytes tail
        | _ :: _ =>
          match skipLeadingNewlines tail with
          | [] => .Empty
          | 62 :: _ => .Fasta
          | 64 :: _ => .Fastq
          | _ => .Unknown
  | [], tail, _, _ => rfl
  | b :: rest, tail, hbl, _ => by
    have hb := hbl b (List.mem_cons_self ..)
    have hrest : ∀ c ∈ rest, c = 10 ∨ c = 13 := fun c hc => hbl c (List.mem_cons_of_mem b hc)
    cases hb with
    | inl h10 =>
      subst h10
      change (match skipLeadingNewlines (10 :: (rest ++ tail)) with
        | [] => SeqFormat.Empty | 62 :: _ => SeqFormat.Fasta | 64 :: _ => SeqFormat.Fastq | _ => SeqFormat.Unknown) = _
      simp only [skipLeadingNewlines]
      rw [skipLeadingNewlines_blanks_append rest tail hrest]
    | inr h13 =>
      subst h13
      change (match skipLeadingNewlines (13 :: (rest ++ tail)) with
        | [] => SeqFormat.Empty | 62 :: _ => SeqFormat.Fasta | 64 :: _ => SeqFormat.Fastq | _ => SeqFormat.Unknown) = _
      simp only [skipLeadingNewlines]
      rw [skipLeadingNewlines_blanks_append rest tail hrest]

/-- Exact multi-byte classification, offset-0 compressed magic strictness,
    leading-blank-line invariance, and mutual exclusivity (`moonwater.seq-detect`). -/
theorem seqDetect_classify_exclusive (blanks rest : List UInt8)
    (hbl : ∀ b ∈ blanks, b = 10 ∨ b = 13) :
    detectBytes (0x1f :: 0x8b :: rest) = .Compressed .Gzip ∧
    detectBytes (0x42 :: 0x5a :: 0x68 :: rest) = .Compressed .Bzip2 ∧
    detectBytes (0x28 :: 0xb5 :: 0x2f :: 0xfd :: rest) = .Compressed .Zstd ∧
    detectBytes (0xfd :: 0x37 :: 0x7a :: 0x58 :: 0x5a :: 0x00 :: rest) = .Compressed .Xz ∧
    detectBytes (blanks ++ 62 :: rest) = .Fasta ∧
    detectBytes (blanks ++ 64 :: rest) = .Fastq ∧
    detectBytes blanks = .Empty ∧
    detectBytes (10 :: 0x1f :: 0x8b :: rest) = .Unknown ∧
    (∀ b, b = 0x1f ∨ b = 0x42 ∨ b = 0x28 ∨ b = 0xfd →
      detectBytes (b :: rest) ≠ .Fasta ∧
      detectBytes (b :: rest) ≠ .Fastq ∧
      detectBytes (b :: rest) ≠ .Empty) := by
  refine ⟨rfl, rfl, rfl, rfl, ?_, ?_, ?_, rfl, ?_⟩
  · cases blanks with
    | nil => rfl
    | cons b bs =>
      have h := detectBytes_blanks_append (b :: bs) (62 :: rest) hbl (hbl b (List.mem_cons_self ..))
      simpa [skipLeadingNewlines] using h
  · cases blanks with
    | nil => rfl
    | cons b bs =>
      have h := detectBytes_blanks_append (b :: bs) (64 :: rest) hbl (hbl b (List.mem_cons_self ..))
      simpa [skipLeadingNewlines] using h
  · cases blanks with
    | nil => rfl
    | cons b bs =>
      have h := detectBytes_blanks_append (b :: bs) [] hbl (hbl b (List.mem_cons_self ..))
      simpa [skipLeadingNewlines] using h
  · intro b hb
    rcases hb with rfl | rfl | rfl | rfl <;>
      simp only [detectBytes] <;> split <;> decide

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

/-! ### Deterministic Masking & Header Non-Interference Redaction (`redact`) -/

/-- Minimal sequence record carrying an arbitrary (possibly PHI-bearing) header. -/
structure SeqRec (α : Type) where
  header : List α
  seq : List α
  qual : List α
deriving DecidableEq, Repr

/-- Record-level redaction replacing `header` with a canonical alias and applying
    a deterministic sequence transformation `maskSeq`. -/
def redactRec {α : Type} (canonicalHeader : List α) (maskSeq : List α → List α)
    (r : SeqRec α) : SeqRec α :=
  { header := canonicalHeader, seq := maskSeq r.seq, qual := r.qual }

/-- Redaction invariants (`moonwater.redact`): constant-mask replacement preserves
    length and is idempotent; record-level redaction satisfies exact header
    non-interference (two records differing only in PHI-bearing headers produce
    identical output) and preserves sequence and quality lengths whenever `maskSeq`
    is length-preserving. -/
theorem redact_mask_length_and_idempotent {α : Type} (mask : α) (xs : List α)
    (canonicalHeader : List α) (maskSeq : List α → List α)
    (hlen : ∀ s, (maskSeq s).length = s.length)
    (r1 r2 : SeqRec α) (hseq : r1.seq = r2.seq) (hqual : r1.qual = r2.qual) :
    (xs.map (fun _ => mask)).length = xs.length ∧
    (xs.map (fun _ => mask)).map (fun _ => mask) = xs.map (fun _ => mask) ∧
    redactRec canonicalHeader maskSeq r1 = redactRec canonicalHeader maskSeq r2 ∧
    (redactRec canonicalHeader maskSeq r1).seq.length = r1.seq.length ∧
    (redactRec canonicalHeader maskSeq r1).qual.length = r1.qual.length := by
  refine ⟨List.length_map _, ?_, ?_, hlen r1.seq, rfl⟩
  · induction xs with
    | nil => rfl
    | cons _ rest ih => simp [ih]
  · simp [redactRec, hseq, hqual]

end Moonwater.SequenceTransforms

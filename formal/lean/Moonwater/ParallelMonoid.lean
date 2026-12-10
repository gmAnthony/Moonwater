/-
  Project Moonwater — Formal Specification Proofs: Deterministic Parallel Monoid
  Corresponds to:
    - `docs/decisions/0006-deterministic-parallelism-boundary.md` (ADR-0006)
    - `specs/tools/seq-stats-v1.md` (`crates/seq-stats/src/lib.rs`)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove that the `SeqStatsAcc` reduction algebra forms a
  commutative monoid, so ANY chunking or worker partition (`--threads N`) yields
  the exact same summary accumulator as single-threaded execution (`--threads 1`).
  They do not by themselves verify Rust thread-pool/channel code or clinical validity.
-/

namespace Moonwater.ParallelMonoid

/-- Per-record summary projection extracted from a single FASTA/FASTQ sequence. -/
structure SeqRecord where
  len : Nat
  gc : Nat
  nBases : Nat
deriving DecidableEq, Repr

/-- Exact integer summary accumulator matching `Accumulator` in `crates/seq-stats/src/lib.rs`. -/
structure SeqStatsAcc where
  recordCount : Nat
  totalBases : Nat
  minLen : Option Nat
  maxLen : Option Nat
  gcBases : Nat
  nBases : Nat
  emptyRecordCount : Nat
deriving DecidableEq, Repr

/-- Minimum of two optional lengths (`none` is the identity element). -/
def optMin : Option Nat → Option Nat → Option Nat
  | none, b => b
  | a, none => a
  | some a, some b => some (min a b)

/-- Maximum of two optional lengths (`none` is the identity element). -/
def optMax : Option Nat → Option Nat → Option Nat
  | none, b => b
  | a, none => a
  | some a, some b => some (max a b)

/-- Identity accumulator (0 records). -/
def SeqStatsAcc.empty : SeqStatsAcc where
  recordCount := 0
  totalBases := 0
  minLen := none
  maxLen := none
  gcBases := 0
  nBases := 0
  emptyRecordCount := 0

/-- Singleton accumulator for a single sequence record. -/
def SeqStatsAcc.ofRecord (r : SeqRecord) : SeqStatsAcc where
  recordCount := 1
  totalBases := r.len
  minLen := some r.len
  maxLen := some r.len
  gcBases := r.gc
  nBases := r.nBases
  emptyRecordCount := if r.len == 0 then 1 else 0

/-- Associative and commutative accumulator merge (`Accumulator::merge_from`). -/
def SeqStatsAcc.combine (a b : SeqStatsAcc) : SeqStatsAcc where
  recordCount := a.recordCount + b.recordCount
  totalBases := a.totalBases + b.totalBases
  minLen := optMin a.minLen b.minLen
  maxLen := optMax a.maxLen b.maxLen
  gcBases := a.gcBases + b.gcBases
  nBases := a.nBases + b.nBases
  emptyRecordCount := a.emptyRecordCount + b.emptyRecordCount

/-- Serial single-threaded reduction (`--threads 1`). -/
def reduceSerial (rs : List SeqRecord) : SeqStatsAcc :=
  rs.foldl (fun acc r => acc.combine (SeqStatsAcc.ofRecord r)) SeqStatsAcc.empty

/-- Chunked parallel-style reduction (`--threads N`) over an arbitrary partition
    of records into worker chunks. -/
def reduceChunked (chunks : List (List SeqRecord)) : SeqStatsAcc :=
  chunks.foldl (fun acc chunk => acc.combine (reduceSerial chunk)) SeqStatsAcc.empty

/-! ### Monoid & Commutativity Proofs -/

private theorem optMin_none_left (a : Option Nat) : optMin none a = a := rfl

private theorem optMin_none_right : ∀ (a : Option Nat), optMin a none = a
  | none => rfl
  | some _ => rfl

private theorem optMin_assoc : ∀ (a b c : Option Nat),
    optMin (optMin a b) c = optMin a (optMin b c)
  | none, _, _ => rfl
  | some _, none, _ => rfl
  | some _, some _, none => rfl
  | some a, some b, some c => by
    simp only [optMin, Option.some.injEq]
    omega

private theorem optMin_comm : ∀ (a b : Option Nat), optMin a b = optMin b a
  | none, none => rfl
  | none, some _ => rfl
  | some _, none => rfl
  | some a, some b => by
    simp only [optMin, Option.some.injEq]
    omega

private theorem optMax_none_left (a : Option Nat) : optMax none a = a := rfl

private theorem optMax_none_right : ∀ (a : Option Nat), optMax a none = a
  | none => rfl
  | some _ => rfl

private theorem optMax_assoc : ∀ (a b c : Option Nat),
    optMax (optMax a b) c = optMax a (optMax b c)
  | none, _, _ => rfl
  | some _, none, _ => rfl
  | some _, some _, none => rfl
  | some a, some b, some c => by
    simp only [optMax, Option.some.injEq]
    omega

private theorem optMax_comm : ∀ (a b : Option Nat), optMax a b = optMax b a
  | none, none => rfl
  | none, some _ => rfl
  | some _, none => rfl
  | some a, some b => by
    simp only [optMax, Option.some.injEq]
    omega

/-- Left identity: `empty.combine a = a`. -/
theorem combine_empty_left (a : SeqStatsAcc) :
    SeqStatsAcc.empty.combine a = a := by
  cases a
  simp [SeqStatsAcc.combine, SeqStatsAcc.empty, optMin_none_left, optMax_none_left]

/-- Right identity: `a.combine empty = a`. -/
theorem combine_empty_right (a : SeqStatsAcc) :
    a.combine SeqStatsAcc.empty = a := by
  cases a
  simp [SeqStatsAcc.combine, SeqStatsAcc.empty, optMin_none_right, optMax_none_right]

/-- Associativity: `(a.combine b).combine c = a.combine (b.combine c)`. -/
theorem combine_assoc (a b c : SeqStatsAcc) :
    (a.combine b).combine c = a.combine (b.combine c) := by
  cases a; cases b; cases c
  simp [SeqStatsAcc.combine, Nat.add_assoc, optMin_assoc, optMax_assoc]

/-- Commutativity: `a.combine b = b.combine a` (proving worker completion order
    cannot affect the combined statistics). -/
theorem combine_comm (a b : SeqStatsAcc) :
    a.combine b = b.combine a := by
  cases a; cases b
  simp [SeqStatsAcc.combine, Nat.add_comm, optMin_comm, optMax_comm]

/-! ### Homomorphism & Chunk-Invariance Proofs -/

private theorem foldl_combine_shift (rs : List SeqRecord) (init : SeqStatsAcc) :
    rs.foldl (fun acc r => acc.combine (SeqStatsAcc.ofRecord r)) init =
      init.combine (reduceSerial rs) := by
  induction rs generalizing init with
  | nil =>
    simp [reduceSerial, combine_empty_right]
  | cons r rest ih =>
    simp only [List.foldl_cons, reduceSerial]
    rw [ih (init.combine (SeqStatsAcc.ofRecord r))]
    rw [ih (SeqStatsAcc.empty.combine (SeqStatsAcc.ofRecord r))]
    rw [combine_empty_left, combine_assoc]

/-- `reduceSerial` is a monoid homomorphism from `(List SeqRecord, ++)` to
    `(SeqStatsAcc, combine)`. -/
theorem reduceSerial_append (xs ys : List SeqRecord) :
    reduceSerial (xs ++ ys) = (reduceSerial xs).combine (reduceSerial ys) := by
  unfold reduceSerial
  rw [List.foldl_append]
  exact foldl_combine_shift ys _

private theorem foldl_chunked_shift (chunks : List (List SeqRecord)) (init : SeqStatsAcc) :
    chunks.foldl (fun acc chunk => acc.combine (reduceSerial chunk)) init =
      init.combine (reduceSerial chunks.flatten) := by
  induction chunks generalizing init with
  | nil =>
    simp [reduceSerial, combine_empty_right]
  | cons c rest ih =>
    simp only [List.foldl_cons, List.flatten_cons]
    rw [ih (init.combine (reduceSerial c)), reduceSerial_append, combine_assoc]

/-- Exact `--threads N` vs `--threads 1` invariance: for EVERY partition of a
    record stream into chunks, `reduceChunked chunks = reduceSerial chunks.flatten`. -/
theorem reduceChunked_eq_reduceSerial (chunks : List (List SeqRecord)) :
    reduceChunked chunks = reduceSerial chunks.flatten := by
  unfold reduceChunked
  rw [foldl_chunked_shift, combine_empty_left]

end Moonwater.ParallelMonoid

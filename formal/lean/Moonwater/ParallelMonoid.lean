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

/-! ### Generic Commutative Monoid Chunk-Invariance (`seq-qual`, `vcf-stats`, `bam-stats`, `bam-depth`, `gff-stats`, `seq-kmer`) -/

/-- Commutative monoid algebra guaranteeing exact `--threads N == --threads 1`
    chunk-partition invariance for any Moonwater parallel summary accumulator. -/
structure CommMonoid (α : Type) where
  empty : α
  combine : α → α → α
  empty_left : ∀ a, combine empty a = a
  empty_right : ∀ a, combine a empty = a
  assoc : ∀ a b c, combine (combine a b) c = combine a (combine b c)
  comm : ∀ a b, combine a b = combine b a

/-- Serial reduction over an arbitrary commutative monoid `M`. -/
def reduceSerialGen {α ρ : Type} (M : CommMonoid α) (proj : ρ → α) (rs : List ρ) : α :=
  rs.foldl (fun acc r => M.combine acc (proj r)) M.empty

/-- Chunked parallel-style reduction over an arbitrary commutative monoid `M`. -/
def reduceChunkedGen {α ρ : Type} (M : CommMonoid α) (proj : ρ → α) (chunks : List (List ρ)) : α :=
  chunks.foldl (fun acc chunk => M.combine acc (reduceSerialGen M proj chunk)) M.empty

private theorem foldl_gen_shift {α ρ : Type} (M : CommMonoid α) (proj : ρ → α)
    (rs : List ρ) (init : α) :
    rs.foldl (fun acc r => M.combine acc (proj r)) init =
      M.combine init (reduceSerialGen M proj rs) := by
  induction rs generalizing init with
  | nil => simp [reduceSerialGen, M.empty_right]
  | cons r rest ih =>
    simp only [List.foldl_cons, reduceSerialGen]
    rw [ih (M.combine init (proj r))]
    rw [ih (M.combine M.empty (proj r))]
    rw [M.empty_left, M.assoc]

private theorem reduceSerialGen_append {α ρ : Type} (M : CommMonoid α) (proj : ρ → α)
    (xs ys : List ρ) :
    reduceSerialGen M proj (xs ++ ys) =
      M.combine (reduceSerialGen M proj xs) (reduceSerialGen M proj ys) := by
  unfold reduceSerialGen
  rw [List.foldl_append]
  exact foldl_gen_shift M proj ys _

private theorem foldl_chunkedGen_shift {α ρ : Type} (M : CommMonoid α) (proj : ρ → α)
    (chunks : List (List ρ)) (init : α) :
    chunks.foldl (fun acc chunk => M.combine acc (reduceSerialGen M proj chunk)) init =
      M.combine init (reduceSerialGen M proj chunks.flatten) := by
  induction chunks generalizing init with
  | nil => simp [reduceSerialGen, M.empty_right]
  | cons c rest ih =>
    simp only [List.foldl_cons, List.flatten_cons]
    rw [ih (M.combine init (reduceSerialGen M proj c)), reduceSerialGen_append, M.assoc]

/-- Universal chunk-partition invariance: for ANY commutative monoid `M` and ANY
    record projection `proj`, chunked parallel reduction equals serial reduction. -/
theorem reduceChunkedGen_eq_reduceSerialGen {α ρ : Type} (M : CommMonoid α) (proj : ρ → α)
    (chunks : List (List ρ)) :
    reduceChunkedGen M proj chunks = reduceSerialGen M proj chunks.flatten := by
  unfold reduceChunkedGen
  rw [foldl_chunkedGen_shift, M.empty_left]

/-- Pointwise `Nat` frequency-table monoid (`κ → Nat`), modeling:
    - `moonwater.seq-qual` (Phred quality histogram bins)
    - `moonwater.seq-kmer` (canonical/strand-specific k-mer counts)
    - `moonwater.bam-depth` (per-coordinate depth counts) -/
def natMapMonoid (κ : Type) : CommMonoid (κ → Nat) where
  empty := fun _ => 0
  combine := fun a b k => a k + b k
  empty_left := fun _ => by funext k; exact Nat.zero_add _
  empty_right := fun _ => by funext k; exact Nat.add_zero _
  assoc := fun _ _ _ => by funext k; exact Nat.add_assoc _ _ _
  comm := fun _ _ => by funext k; exact Nat.add_comm _ _

/-- Exact chunk-invariance for keyed `Nat` frequency tables (`seq-qual`, `seq-kmer`, `bam-depth`). -/
theorem natMap_chunked_eq_serial {κ ρ : Type} (proj : ρ → κ → Nat)
    (chunks : List (List ρ)) :
    reduceChunkedGen (natMapMonoid κ) proj chunks =
      reduceSerialGen (natMapMonoid κ) proj chunks.flatten :=
  reduceChunkedGen_eq_reduceSerialGen (natMapMonoid κ) proj chunks

/-- Fixed-width counter-vector monoid (`Fin n → Nat`), modeling:
    - `moonwater.vcf-stats` (record/SNP/indel/pass/filter/Ti/Tv counters)
    - `moonwater.bam-stats` (16-field QC-pass/QC-fail flagstat counters) -/
def countVecMonoid (n : Nat) : CommMonoid (Fin n → Nat) :=
  natMapMonoid (Fin n)

/-- Exact chunk-invariance for fixed-width counter vectors (`vcf-stats`, `bam-stats`). -/
theorem countVec_chunked_eq_serial {n : Nat} {ρ : Type} (proj : ρ → Fin n → Nat)
    (chunks : List (List ρ)) :
    reduceChunkedGen (countVecMonoid n) proj chunks =
      reduceSerialGen (countVecMonoid n) proj chunks.flatten :=
  reduceChunkedGen_eq_reduceSerialGen (countVecMonoid n) proj chunks

/-- Exact GFF3/GTF annotation summary accumulator matching `crates/gff-stats/src/lib.rs`. -/
structure GffStatsAcc where
  recordCount : Nat
  totalSpanBases : Nat
  minLength : Option Nat
  maxLength : Option Nat
  plusCount : Nat
  minusCount : Nat
  unknownStrandCount : Nat
  unstrandedCount : Nat
deriving DecidableEq, Repr

/-- Commutative monoid instance for `GffStatsAcc` (`moonwater.gff-stats`). -/
def gffStatsMonoid : CommMonoid GffStatsAcc where
  empty := ⟨0, 0, none, none, 0, 0, 0, 0⟩
  combine := fun a b =>
    { recordCount := a.recordCount + b.recordCount
      totalSpanBases := a.totalSpanBases + b.totalSpanBases
      minLength := optMin a.minLength b.minLength
      maxLength := optMax a.maxLength b.maxLength
      plusCount := a.plusCount + b.plusCount
      minusCount := a.minusCount + b.minusCount
      unknownStrandCount := a.unknownStrandCount + b.unknownStrandCount
      unstrandedCount := a.unstrandedCount + b.unstrandedCount }
  empty_left := fun a => by
    cases a; simp [optMin_none_left, optMax_none_left]
  empty_right := fun a => by
    cases a; simp [optMin_none_right, optMax_none_right]
  assoc := fun a b c => by
    cases a; cases b; cases c
    simp [Nat.add_assoc, optMin_assoc, optMax_assoc]
  comm := fun a b => by
    cases a; cases b
    simp [Nat.add_comm, optMin_comm, optMax_comm]

/-- Exact chunk-invariance for `GffStatsAcc` (`moonwater.gff-stats`). -/
theorem gffStats_chunked_eq_serial {ρ : Type} (proj : ρ → GffStatsAcc)
    (chunks : List (List ρ)) :
    reduceChunkedGen gffStatsMonoid proj chunks =
      reduceSerialGen gffStatsMonoid proj chunks.flatten :=
  reduceChunkedGen_eq_reduceSerialGen gffStatsMonoid proj chunks

/-! ### Oncology & Alignment Per-Site / Per-Family Commutative Monoids (`bam-allele-counts`, `bam-umi-stats`, `bam-chimeric`, `bam-mod-pileup`) -/

/-- Exact two-strand count pair `(fwd, rev)` used for:
    - `moonwater.bam-chimeric` (forward/reverse chimeric split-read breakpoint support)
    - `moonwater.bam-mod-pileup` (per-CpG `(modCount, unmodCount)` accumulation)
    - `moonwater.bam-umi-stats` (per-family `(alphaCount, betaCount)` duplex counts)
    - `moonwater.bam-allele-counts` (per-site `(refCount, altCount)` strand/allele counts) -/
structure PairCounts where
  first : Nat
  second : Nat
deriving DecidableEq, Repr

/-- Keyed `PairCounts` table monoid (`κ → PairCounts`). -/
def pairCountMapMonoid (κ : Type) : CommMonoid (κ → PairCounts) where
  empty := fun _ => ⟨0, 0⟩
  combine := fun a b k => ⟨(a k).first + (b k).first, (a k).second + (b k).second⟩
  empty_left := fun a => by
    funext k
    cases h : a k
    simp
  empty_right := fun a => by
    funext k
    cases h : a k
    simp
  assoc := fun a b c => by
    funext k
    simp [Nat.add_assoc]
  comm := fun a b => by
    funext k
    simp [Nat.add_comm]

/-- Exact chunk-invariance for keyed `PairCounts` accumulators (`bam-allele-counts`,
    `bam-umi-stats`, `bam-chimeric`, `bam-mod-pileup`). -/
theorem pairCountMap_chunked_eq_serial {κ ρ : Type} (proj : ρ → κ → PairCounts)
    (chunks : List (List ρ)) :
    reduceChunkedGen (pairCountMapMonoid κ) proj chunks =
      reduceSerialGen (pairCountMapMonoid κ) proj chunks.flatten :=
  reduceChunkedGen_eq_reduceSerialGen (pairCountMapMonoid κ) proj chunks

end Moonwater.ParallelMonoid

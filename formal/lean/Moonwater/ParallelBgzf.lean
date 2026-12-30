/-
  Project Moonwater — Formal Specification Proofs: Deterministic Parallel BGZF
  Corresponds to:
    - `docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md` (ADR-0017 Pillar 4)
    - `crates/bgzf-compress/src/lib.rs` & `crates/bamio/src/writer.rs` (`--threads <N>` ordered BGZF reassembly)
  License: MIT OR Apache-2.0

  Evidence boundary (Constitution Article 2):
  These theorems are Tier 2a Specification Proofs in Lean 4 core (zero external
  dependencies). They prove that:
    1. Partitioning any input byte stream into fixed positive-size BGZF blocks
       (e.g., 65,280 bytes) preserves exact byte concatenation.
    2. Compressing blocks across any worker batch partition (`--threads N`) and
       reassembling in original block-index order yields byte-for-byte identical
       output to single-threaded serial compression (`--threads 1`).
    3. Appending the canonical 28-byte SAMv1 §4.1 BGZF EOF marker preserves
       exact parallel-vs-serial determinism.
    4. Any invertible per-block DEFLATE/BGZF codec (`dec (enc b) = b`) round-trips
       the full multi-block stream losslessly.
  They do not by themselves verify Rust `flate2` DEFLATE internals or clinical validity.
-/

namespace Moonwater.ParallelBgzf

/-- Raw byte sequence model. -/
abbrev Bytes := List UInt8

/-- Split a byte stream into contiguous blocks of at most `blockSize` bytes (`blockSize > 0`).
    Models the 65,280-byte BGZF block chunker in `crates/bgzf-compress` and `crates/bamio`. -/
def splitBlocks (blockSize : Nat) (hpos : 0 < blockSize) (data : Bytes) : List Bytes :=
  if _ : data = [] then
    []
  else
    data.take blockSize :: splitBlocks blockSize hpos (data.drop blockSize)
termination_by data.length
decreasing_by
  have hlen : 0 < data.length := by
    cases data with
    | nil => contradiction
    | cons _ _ => simp
  simp only [List.length_drop]
  omega

/-- Serial block-by-block BGZF compression (`--threads 1`). -/
def compressSerial (enc : Bytes → Bytes) (blocks : List Bytes) : Bytes :=
  (blocks.map enc).flatten

/-- Parallel batch-chunked BGZF compression with ordered block reassembly (`--threads N`). -/
def compressParallel (enc : Bytes → Bytes) (workerBatches : List (List Bytes)) : Bytes :=
  (workerBatches.map (compressSerial enc)).flatten

/-- Append the canonical SAMv1 §4.1 28-byte BGZF EOF marker to a compressed block stream. -/
def withEofMarker (eofMarker : Bytes) (stream : Bytes) : Bytes :=
  stream ++ eofMarker

/-- Decode a list of compressed BGZF blocks and concatenate the inflated payloads. -/
def decodeBlocks (dec : Bytes → Bytes) (encodedBlocks : List Bytes) : Bytes :=
  (encodedBlocks.map dec).flatten

/-! ### Block Partitioning, Parallel Determinism, and Lossless Round-Trip Proofs -/

/-- Exact byte preservation of fixed-size BGZF block splitting (`blockSize > 0`):
    concatenating all emitted blocks recovers the original byte stream identically. -/
theorem splitBlocks_concat (blockSize : Nat) (hpos : 0 < blockSize) (data : Bytes) :
    (splitBlocks blockSize hpos data).flatten = data := by
  unfold splitBlocks
  split
  · rename_i heq
    subst heq
    rfl
  · rename_i hne
    have ih := splitBlocks_concat blockSize hpos (data.drop blockSize)
    simp only [List.flatten_cons, ih, List.take_append_drop]
termination_by data.length
decreasing_by
  have hlen : 0 < data.length := by
    cases data with
    | nil => contradiction
    | cons _ _ => simp
  simp only [List.length_drop]
  omega

/-- Exact `--threads N` vs `--threads 1` BGZF determinism: for ANY deterministic
    block compressor `enc` and ANY worker batch partition `workerBatches`,
    ordered reassembly produces the exact same byte stream as serial compression. -/
theorem compressParallel_eq_compressSerial (enc : Bytes → Bytes)
    (workerBatches : List (List Bytes)) :
    compressParallel enc workerBatches = compressSerial enc workerBatches.flatten := by
  induction workerBatches with
  | nil => rfl
  | cons batch rest ih =>
    simp only [compressParallel, compressSerial, List.map_cons, List.flatten_cons,
      List.map_append, List.flatten_append] at *
    rw [ih]

/-- Full framed BGZF determinism including the canonical 28-byte EOF marker:
    `withEofMarker eof (compressParallel enc chunks) = withEofMarker eof (compressSerial enc chunks.flatten)`. -/
theorem bgzfFrame_deterministic (enc : Bytes → Bytes) (eofMarker : Bytes)
    (workerBatches : List (List Bytes)) :
    withEofMarker eofMarker (compressParallel enc workerBatches) =
      withEofMarker eofMarker (compressSerial enc workerBatches.flatten) := by
  unfold withEofMarker
  rw [compressParallel_eq_compressSerial]

/-- Multi-block lossless round-trip: if `dec (enc b) = b` for every uncompressed
    block `b`, then inflating all compressed blocks in order recovers `blocks.flatten`. -/
theorem bgzfBlocks_roundtrip (enc dec : Bytes → Bytes)
    (hinv : ∀ b, dec (enc b) = b) (blocks : List Bytes) :
    decodeBlocks dec (blocks.map enc) = blocks.flatten := by
  induction blocks with
  | nil => rfl
  | cons b rest ih =>
    simp only [decodeBlocks, List.map_cons, List.flatten_cons] at *
    rw [hinv b, ih]

/-- Full end-to-end BGZF/gzip compress-then-decompress round-trip
    (`moonwater.bgzf-compress` + `moonwater.gzip-decompress`): splitting any
    byte stream into positive-size blocks, compressing each block with `enc`,
    and inflating every block with `dec` recovers the exact original byte stream. -/
theorem decompress_compress_roundtrip (blockSize : Nat) (hpos : 0 < blockSize)
    (enc dec : Bytes → Bytes) (hinv : ∀ b, dec (enc b) = b) (data : Bytes) :
    decodeBlocks dec ((splitBlocks blockSize hpos data).map enc) = data := by
  rw [bgzfBlocks_roundtrip enc dec hinv, splitBlocks_concat blockSize hpos data]

end Moonwater.ParallelBgzf

# Formal Verification Pilot (Lean 4)

> **Tier 2a Specification Proof — NOT Implementation Extraction and NOT Tier 3 Clinical Validation.**
> The machine-checked theorems on this page prove mathematical properties of Project Moonwater's formal algorithm specifications across **all** valid inputs using Lean 4's kernel (`v4.36.0`, zero external dependencies). They do **not** yet prove equivalence between the Lean 4 specification and the shipped Rust parser/I/O implementations (future Rust-level verification via Aeneas or Kani is tracked separately), and they **never** constitute clinical or biological validation (`scientificValidation: "not-provided"`, [Constitution Article 2](../CONSTITUTION.md#article-2-evidence-before-claims)).

## Why Specification Proofs Complement Testing

Unit tests, property tests, and [differential characterization](differential-characterization.md) exercise finite fixture sets against real binaries (`seqkit`, `bedtools`, `bcftools`). Formal verification adds a distinct, orthogonal layer of assurance:

- **Universal quantification over all inputs:** A Lean 4 proof covers every possible interval list, every DNA reference sequence and valid biallelic variant, and every record-stream partition — not just sampled cases.
- **Zero-dependency, offline kernel check:** The entire proof library (`formal/lean/`) uses pure Lean 4 core only (no Mathlib or third-party packages), compiles offline in roughly 5 seconds, and carries zero impact on Moonwater's shipped Rust crates, `Cargo.toml`, `Cargo.lock`, Python SDK, or sealed catalog assets.
- **Audited axiom hygiene:** Every headline theorem is audited via `#print axioms` in `formal/lean/Moonwater/VerifyAxioms.lean` and `scripts/ci/check-formal.sh`. Any `sorry`, `admit`, `partial`, `sorryAx`, or custom `axiom` fails the check with a non-zero exit code.

## Scope and Evidence Boundary

To keep claims strictly honest under [Constitution Article 2](../CONSTITUTION.md#article-2-evidence-before-claims), Moonwater separates four distinct verification tiers:

| Tier | What it establishes | Current status for pilot tools |
| --- | --- | --- |
| **Tier 1: Unit & golden tests** | Determinism, error contracts, and ABI parity across native Rust, `wasm32-unknown-unknown`, and `wasm32-wasip1` | Passed in CI |
| **Tier 2a: Specification proofs (Lean 4)** | Universal mathematical properties of the formal core algorithms (`IntervalAlgebra`, `VcfNormalize`, `ParallelMonoid`, `RecipeDag`, `ModPileupMonoid`, `GenomicIndex`, `ParallelBgzf`, `SequenceTransforms`, `CodecAndMetrics`) across **44 / 44** tools | **80 / 80 theorems kernel-checked** |
| **Tier 2b: Implementation verification & differential testing** | Live comparison against `seqkit`/`bedtools`/`bcftools`/`samtools`/`bgzip` ([Differential Characterization Report](differential-characterization.md)); formal Rust-to-spec equivalence (Aeneas/Kani) | Differential suite passed; Rust extraction/bounded model checking is a **future milestone** |
| **Tier 3: Scientific / clinical validation** | Fitness for a specific wet-lab assay, reference build, or medical decision on real samples | **`not-provided`** (belongs to the laboratory or study) |

### What this pilot proves vs. does not prove

- **Proved:** Termination (well-founded, kernel-checked with zero `partial` functions), algebraic invariants (canonicity, exact point-set membership, idempotency, complement set-difference, chromosome-bound clamping, pairwise intersection symmetry/idempotence/set semantics, merged coverage measure bounds, gap-free non-overlapping window tiling, 1-based closed GFF to 0-based half-open BED bijection, additive interval-map aggregation, exact `bed-nuc` base conservation, reverse-strand UCSC chain liftover involution & `minMatch` monotonicity, bounded reservoir subset cardinality, reference preservation, mutated DNA haplotype preservation, joint parsimony/left-alignment, commutative-monoid chunk invariance across summary/histogram/counter/pair-count accumulators, staged topological DAG deadlock freedom & total termination, wave-decomposed stage-cut streaming readiness & acyclicity, intraoperative CpG pileup commutative-monoid batch invariance, SAMv1/CSIv1 virtual-offset order isomorphism, `reg2bins` & 16 KiB linear-index window coverage soundness, multi-batch BAM concatenation associativity, ordered block-parallel BGZF determinism & compress/decompress round-trip, IUPAC DNA reverse-complement involution, filter idempotency/concatenation, bijective contig-rename invertibility, Mott trimming window bounds, exclusive format-magic classification, FASTQ pair-check equivalence, length-preserving idempotent redaction masking, VCF F1 bounds, allele-concordance symmetry & LOH partition, lossless VCF↔BCF stream round-trip, and MLP affine output dimension & ReLU non-negativity).
- **Not yet proved formally:** Byte-level FASTA/FASTQ/BED/VCF/BAM binary parsing, UTF-8/ASCII framing, `u64` checked arithmetic overflow paths, OS/WASM thread scheduling, `flate2` DEFLATE internals, and Rust-to-Lean code equivalence. Those boundaries remain covered by Tier 1/2b Rust tests, differential tests, and `#![forbid(unsafe_code)]`.

## Verified Modules and Theorems

Toolchain: `leanprover/lean4:v4.36.0` (Lake `5.0.0`, zero external dependencies).
All 80 headline theorems depend strictly on Lean 4's standard foundational axioms (`propext`, `Quot.sound`, and `Classical.choice` where well-founded recursion or classical decidability is elaborated; `wavePlan_no_cross_wave_cycle`, `bgzfBlocks_roundtrip`, and `complementBase_involutive` use zero axioms) with zero `sorryAx` and zero custom axioms.

### 1. `Moonwater.IntervalAlgebra` — Half-Open Genomic Interval Algebra

- **Source:** `formal/lean/Moonwater/IntervalAlgebra.lean`
- **Corresponding contracts:** [`moonwater.bed-merge`](../specs/tools/bed-merge-v1.md), [`moonwater.bed-complement`](../specs/tools/bed-complement-v1.md), [`moonwater.bed-slop`](../specs/tools/bed-slop-v1.md), [`moonwater.bed-intersect`](../specs/tools/bed-intersect-v1.md), [`moonwater.vcf-bed-intersect`](../specs/tools/vcf-bed-intersect-v1.md), [`moonwater.bed-stats`](../specs/tools/bed-stats-v1.md), [`moonwater.bed-windows`](../specs/tools/bed-windows-v1.md), [`moonwater.gff-to-bed`](../specs/tools/gff-to-bed-v1.md), [`moonwater.bed-map`](../specs/tools/bed-map-v1.md), [`moonwater.bed-nuc`](../specs/tools/bed-nuc-v1.md), [`moonwater.bed-liftover`](../specs/tools/bed-liftover-v1.md), [`moonwater.bed-sample`](../specs/tools/bed-sample-v1.md)
- **Model:** Half-open 0-based `Interval` (`start < end_`), `SortedStart`, `Canonical`, sweep-line `mergeSorted` & `complementSorted`, clamped `slopInterval`, pairwise `intervalIntersect`, merged coverage `totalLen`, fixed-width `tileWindows`, 1-based closed `GffInterval` bijection `gffToBed`/`bedToGff`, additive `sumList`, `NucClass` base counts, reverse-strand `revCoordInterval`, `minMatchPasses`, and bounded `List.take`.

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `mergeSorted_canonical` | For any start-sorted interval list `xs`, `mergeSorted xs` is `Canonical` (sorted, disjoint, non-book-ended). | `propext`, `Quot.sound` |
| `mem_mergeSorted` | For any start-sorted `xs` and coordinate `x`, `x` is covered by `mergeSorted xs` if and only if `x` is covered by `xs`. | `propext`, `Quot.sound` |
| `mergeSorted_idempotent` | If `xs` is already `Canonical`, then `mergeSorted xs = xs`. | `propext`, `Quot.sound` |
| `complementSorted_canonical` | For any `Canonical` list `xs` bounded by `L`, `complementSorted xs L` is `Canonical`. | `propext`, `Quot.sound` |
| `mem_complementSorted` | For any `Canonical` list `xs` bounded by `L` and coordinate `x`, `x` is covered by `complementSorted xs L` if and only if `x < L` and `x` is not covered by `xs`. | `propext`, `Quot.sound` |
| `slopInterval_bounds` | If `iv.end_ ≤ L`, then `(slopInterval iv left right L h).end_ ≤ L` (and `start < end_` holds by construction of `Interval`). | `propext`, `Quot.sound` |
| `slopInterval_contains` | Slopping never shrinks an interval: every coordinate `x` in `iv` remains in `slopInterval iv left right L h`. | `propext`, `Quot.sound` |
| `mem_intervalIntersect` | Exact set-intersection semantics: `x` lies in `intervalIntersect a b` iff `x` lies in both `a` and `b`. | `propext`, `Classical.choice`, `Quot.sound` |
| `intervalIntersect_comm` | Pairwise interval intersection is symmetric: `intervalIntersect a b = intervalIntersect b a`. | `propext`, `Quot.sound` |
| `intervalIntersect_idem` | Pairwise interval intersection is idempotent: `intervalIntersect a a = some a`. | `propext` |
| `totalLen_mergeSorted_le` | Subadditivity of merged coverage: `totalLen (mergeSorted xs) ≤ totalLen xs`. | `propext`, `Quot.sound` |
| `totalLen_mergeSorted_canonical` | On `Canonical` disjoint intervals, `totalLen (mergeSorted xs) = totalLen xs`. | `propext`, `Quot.sound` |
| `mem_tileWindows` | Fixed-width tiling (`step = w > 0`) covers `[0, L)` with zero gaps: `memList x (tileWindows L w hw) ↔ x < L`. | `propext`, `Classical.choice`, `Quot.sound` |
| `tileWindows_nonOverlapping` | Fixed-width tiling (`step = w > 0`) emits pairwise non-overlapping windows. | `propext`, `Quot.sound` |
| `gff_bed_bijection` | 1-based closed GFF3/GTF `[s, e]` to 0-based half-open BED `[s - 1, e)` is an exact length-preserving bijection. | `propext`, `Quot.sound` |
| `bedMap_sum_append` | Additive interval-map score aggregation distributes over split overlap lists: `sumList (xs ++ ys) = sumList xs + sumList ys`. | `propext` |
| `bedNuc_base_conservation` | Base classification partitions interval length exactly (`A + C + G + T + N + other = len` and `GC ≤ len`). | `propext`, `Classical.choice`, `Quot.sound` |
| `liftover_revCoord_involutive` | Reverse-strand UCSC chain coordinate inversion `[s, e) ↦ [qSize - e, qSize - s)` is an exact length-preserving involution. | `propext`, `Quot.sound` |
| `liftover_minMatch_mono` | Monotonicity of `minMatch`: increasing matched bases never turns a passing liftover alignment into an unmapped interval. | `propext`, `Quot.sound` |
| `bedSample_take_subset_and_bound` | Bounded subsampling preserves source membership and exact output cardinality `min k xs.length`. | `propext` |

### 2. `Moonwater.VcfNormalize` — Tan, Abecasis & Kang (2015) Algorithm 1

- **Source:** `formal/lean/Moonwater/VcfNormalize.lean`
- **Corresponding contract:** [`moonwater.vcf-normalize`](../specs/tools/vcf-normalize-v1.md) (`crates/vcf-normalize/src/lib.rs`)
- **Model:** 0-based biallelic `Variant` (`pos = POS - 1`, `ref`, `alt`) over DNA sequences `Seq := List UInt8`, reference validity `MatchesRef R v`, exact mutated haplotype semantics `applyVariant R v = R.take v.pos ++ v.alt ++ R.drop (v.pos + v.ref.length)`, identical-allele guard (`v.ref == v.alt` passed through unchanged), `rightTrimLeftAlign`, and `leftTrim`.
- **Kernel-checked termination:** Both `rightTrimLeftAlign` (measure `v.pos + v.ref.length + v.alt.length`) and `leftTrim` (measure `v.ref.length`) are proved terminating by Lean 4's well-founded recursion kernel with zero `partial` annotations.

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `normalize_preserves_ref` | If `MatchesRef R v`, then `MatchesRef R (normalize R v)`. | `propext`, `Classical.choice`, `Quot.sound` |
| `normalize_preserves_haplotype` | For every reference `R` and valid variant `v`, `applyVariant R (normalize R v) = applyVariant R v` (exact mutated DNA sequence preservation). | `propext`, `Classical.choice`, `Quot.sound` |
| `normalize_parsimonious` | For every valid non-monomorphic variant (`v.ref ≠ v.alt`), `normalize R v` is `Parsimonious` (non-empty alleles, not right-trimmable/left-shiftable, and not left-trimmable). | `propext`, `Classical.choice`, `Quot.sound` |

### 3. `Moonwater.ParallelMonoid` — Deterministic Parallel Reduction (ADR-0006)

- **Source:** `formal/lean/Moonwater/ParallelMonoid.lean`
- **Corresponding contracts & decision:** [`moonwater.seq-stats`](../specs/tools/seq-stats-v1.md), `moonwater.seq-qual`, `moonwater.seq-kmer`, `moonwater.vcf-stats`, `moonwater.bam-stats`, `moonwater.bam-depth`, `moonwater.gff-stats`, `moonwater.bam-allele-counts`, `moonwater.bam-umi-stats`, `moonwater.bam-chimeric`, `moonwater.bam-mod-pileup`, [ADR-0006](decisions/0006-deterministic-parallelism-boundary.md)
- **Model:** `SeqStatsAcc`, polymorphic `CommMonoid α` chunk reduction (`reduceChunkedGen`), keyed `Nat` frequency maps (`natMapMonoid`), fixed-width counter vectors (`countVecMonoid`), `GffStatsAcc` (`gffStatsMonoid`), and keyed `PairCounts` maps (`pairCountMapMonoid`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `combine_empty_left` | `SeqStatsAcc.empty.combine a = a`. | `propext` |
| `combine_empty_right` | `a.combine SeqStatsAcc.empty = a`. | `propext` |
| `combine_assoc` | `(a.combine b).combine c = a.combine (b.combine c)`. | `propext`, `Quot.sound` |
| `combine_comm` | `a.combine b = b.combine a` (worker completion order cannot alter combined statistics). | `propext`, `Quot.sound` |
| `reduceSerial_append` | `reduceSerial (xs ++ ys) = (reduceSerial xs).combine (reduceSerial ys)`. | `propext`, `Quot.sound` |
| `reduceChunked_eq_reduceSerial` | For every chunk partition `chunks`, `reduceChunked chunks = reduceSerial chunks.flatten` (`--threads N` equals `--threads 1`). | `propext`, `Quot.sound` |
| `reduceChunkedGen_eq_reduceSerialGen` | For any commutative monoid `M` and record projection, `reduceChunkedGen M proj chunks = reduceSerialGen M proj chunks.flatten`. | `propext`, `Quot.sound` |
| `natMap_chunked_eq_serial` | Keyed `Nat` frequency tables (`seq-qual`, `seq-kmer`, `bam-depth`) are invariant under arbitrary chunk partitioning. | `propext`, `Quot.sound` |
| `countVec_chunked_eq_serial` | Fixed-width counter vectors (`vcf-stats`, `bam-stats`) are invariant under arbitrary chunk partitioning. | `propext`, `Quot.sound` |
| `gffStats_chunked_eq_serial` | `GffStatsAcc` (`gff-stats`) is invariant under arbitrary chunk partitioning. | `propext`, `Quot.sound` |
| `pairCountMap_chunked_eq_serial` | Keyed `PairCounts` maps (`bam-allele-counts`, `bam-umi-stats`, `bam-chimeric`, `bam-mod-pileup`) are invariant under arbitrary chunk partitioning. | `propext`, `Quot.sound` |

### 4. `Moonwater.RecipeDag` — Multi-Port Acyclic DAG Deadlock Freedom & Wave-Decomposed Streaming (ADR-0011, ADR-0016)

- **Source:** `formal/lean/Moonwater/RecipeDag.lean`
- **Corresponding decisions:** [ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md), [ADR-0009](decisions/0009-single-pass-fanout-recipes.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md)
- **Model:** Finite directed multi-port recipe graphs (`StepId := Nat`, `PortId := Nat`, `Edge`, `ExternalInput`), duplicate-free topological orders (`IsTopologicalOrder`), staged topological evaluation (`stagedEval`), upstream readiness (`AllStepsReadyDuring`), step `inDegree`, plus ADR-0016 `WavePlan` (`EdgeKind`: `stageCut` vs `streamEdge`, `ClassifiedEdge`, `EdgePath`, `stepsInWave`, `evalWaves`, `ValidWavePlan`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `topoOrder_edges_forward` | In any valid topological order `order`, every edge `(src, dst)` whose target is in `order` satisfies `indexOf src < indexOf dst`. | `propext`, `Classical.choice`, `Quot.sound` |
| `stagedEval_all_inputs_ready` | Stepping through any topologically ordered DAG via `stagedEval`, every step `s` finds all upstream edge sources already in `completed` prior to dispatch (zero wait-cycles → deadlock freedom on all acyclic DAGs, including diamonds and fan-in joins). | `propext` |
| `stagedEval_completes_all` | `stagedEval order` completes every step in `order` in exactly `order.length` dispatch steps (total termination). | `propext`, `Quot.sound` |
| `tree_has_no_fanin` | If `inDegree edges v ≤ 1`, then any two edges in `edges` targeting `v` are equal (connecting ADR-0009's tree precondition to ADR-0011's fan-in boundary). | `propext`, `Classical.choice`, `Quot.sound` |
| `wavePlan_stageCut_ready` | Under `ValidWavePlan`, before wave `w` starts, every upstream `stageCut` producer feeding a step in wave `w` is already completed. | `propext`, `Classical.choice`, `Quot.sound` |
| `wavePlan_stream_no_fanin` | Under `ValidWavePlan`, no step can receive two distinct incoming `streamEdge` channels (preserving tree topology per wave). | `propext`, `Classical.choice`, `Quot.sound` |
| `wavePlan_no_cross_wave_cycle` | Under `ValidWavePlan`, no path in `plan.edges` can return from the destination of any `stageCut` edge back to its source. | *(none)* |
| `wavePlan_completes_all` | Under `ValidWavePlan`, evaluating all `numWaves` waves completes every step in `plan.steps` in `plan.numWaves` wave dispatches. | `propext`, `Classical.choice`, `Quot.sound` |

### 5. `Moonwater.ModPileupMonoid` — Intraoperative Methylation Pileup Monoid (ADR-0018)

- **Source:** `formal/lean/Moonwater/ModPileupMonoid.lean`
- **Corresponding contract & decision:** [`moonwater.mod-pileup-merge`](../specs/tools/mod-pileup-merge-v1.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md)
- **Model:** Per-site exact counts `SiteCounts` (`modCount`, `unmodCount`, `validCov = modCount + unmodCount`), keyed pileup tables `PileupTable κ := κ → SiteCounts`, pointwise `merge`, serial batch fold `mergeBatches`, and hierarchical chunked fold `mergeChunked`.

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `merge_empty_left` | `PileupTable.empty.merge a = a`. | `propext`, `Quot.sound` |
| `merge_empty_right` | `a.merge PileupTable.empty = a`. | `propext`, `Quot.sound` |
| `merge_assoc` | `(a.merge b).merge c = a.merge (b.merge c)`. | `propext`, `Quot.sound` |
| `merge_comm` | `a.merge b = b.merge a` (intraoperative batch arrival order cannot alter merged counts). | `propext`, `Quot.sound` |
| `merge_validCov_add` | `((a.merge b) k).validCov = (a k).validCov + (b k).validCov` (exact coverage conservation & `minValidCov` monotonicity). | `propext`, `Quot.sound` |
| `mergeBatches_append` | `mergeBatches (xs ++ ys) = (mergeBatches xs).merge (mergeBatches ys)`. | `propext`, `Quot.sound` |
| `mergeChunked_eq_mergeBatches` | For every partition of real-time Nanopore sequencing batches `chunks`, `mergeChunked chunks = mergeBatches chunks.flatten`. | `propext`, `Quot.sound` |

### 6. `Moonwater.GenomicIndex` — SAMv1/CSIv1 Virtual Offsets, Indexing & Concatenation (ADR-0017, ADR-0026)

- **Source:** `formal/lean/Moonwater/GenomicIndex.lean`
- **Corresponding implementations & decisions:** `crates/bamio/src/index.rs`, `crates/bam-index/src/lib.rs`, `crates/bam-cat/src/lib.rs`, [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0026](decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)
- **Model:** SAMv1 §4.1.1 64-bit packed BGZF `VirtualOffset`, generalized CSIv1 §3 / SAMv1 §5.3 hierarchical binning (`reg2bin`, `InReg2Bins`), SAMv1 §5.2 16 KiB linear-index windows, and multi-batch BAM record concatenation.

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `virtualOffset_roundtrip` | For any `u < 65536`, unpacking `packVirtualOffset c u` recovers `(c, u)` losslessly. | `propext`, `Classical.choice`, `Quot.sound` |
| `virtualOffset_order_lex` | For `u1, u2 < 65536`, `packVirtualOffset c1 u1 < packVirtualOffset c2 u2 ↔ c1 < c2 ∨ (c1 = c2 ∧ u1 < u2)`. | `propext`, `Classical.choice`, `Quot.sound` |
| `levelOffset_disjoint` | Distinct binning levels `l1 < l2` occupy strictly disjoint bin-ID ranges (`levelOffset l1 + x < levelOffset l2` for `x < 2^(3*l1)`). | `propext`, `Quot.sound` |
| `reg2bin_covers_interval` | Every coordinate `x ∈ [beg, end)` bounded by `2^(minShift + 3*depth)` maps to the exact same bucket at `reg2binLevel` as `beg`. | `propext`, `Classical.choice`, `Quot.sound` |
| `reg2bins_overlap_sound` | If alignment `[alBeg, alEnd)` and query `[qBeg, qEnd)` share any coordinate `x`, then `reg2bin alBeg alEnd` is guaranteed to lie in `InReg2Bins qBeg qEnd` (indexed slicing never silently drops an overlapping record). | `propext`, `Classical.choice`, `Quot.sound` |
| `linearIndex_window_covers` | Every 16 KiB linear-index window overlapped by alignment `[alBeg, alEnd)` lies in `[alBeg / 16384, (alEnd - 1) / 16384]`. | `propext`, `Quot.sound` |
| `bamCat_records_assoc` | Multi-batch BAM concatenation is strictly associative across arbitrary sequential batch groupings. | `propext` |

### 7. `Moonwater.ParallelBgzf` — Deterministic Block-Parallel BGZF & Decompression Round-Trip (ADR-0017)

- **Source:** `formal/lean/Moonwater/ParallelBgzf.lean`
- **Corresponding implementations & decision:** [`moonwater.bgzf-compress`](../specs/tools/bgzf-compress-v1.md), `moonwater.gzip-decompress`, `crates/bamio/src/writer.rs`, [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md)
- **Model:** Fixed positive-size BGZF block chunking (`splitBlocks`), serial compression (`compressSerial`), arbitrary worker-batch compression with ordered reassembly (`compressParallel`), canonical 28-byte EOF framing (`withEofMarker`), and multi-block decoding (`decodeBlocks`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `splitBlocks_concat` | For any `blockSize > 0` and byte stream `data`, `(splitBlocks blockSize hpos data).flatten = data`. | `propext`, `Quot.sound` |
| `compressParallel_eq_compressSerial` | For every deterministic block encoder `enc` and worker batch partition `workerBatches`, `compressParallel enc workerBatches = compressSerial enc workerBatches.flatten` (`--threads N` equals `--threads 1` byte-for-byte). | `propext` |
| `bgzfFrame_deterministic` | Appending the canonical 28-byte EOF marker preserves exact parallel-vs-serial determinism. | `propext` |
| `bgzfBlocks_roundtrip` | Under any invertible per-block codec (`dec (enc b) = b`), decoding the encoded block list recovers `blocks.flatten` losslessly. | *(none)* |
| `decompress_compress_roundtrip` | End-to-end BGZF/gzip compress-then-decompress recovers the exact original byte stream for any positive block size. | `propext`, `Quot.sound` |

### 8. `Moonwater.SequenceTransforms` — Sequence, Filter, Contig-Rename, Trimming, Detection & Redaction Invariants

- **Source:** `formal/lean/Moonwater/SequenceTransforms.lean`
- **Corresponding contracts:** `moonwater.seq-revcomp`, `moonwater.seq-filter`, `moonwater.vcf-filter`, `moonwater.chrom-rename`, `moonwater.seq-trim`, `moonwater.seq-detect`, `moonwater.fastq-pair-check`, `moonwater.redact`
- **Model:** Full 16-symbol IUPAC DNA alphabet (`IupacBase`), Watson-Crick `complementBase`, `revcomp`, pure record `List.filter`, record-level contig rename maps (`List.map`), Mott quality-trimming window search (`mottBestEnd`), exclusive magic-byte classification (`classifyFirstByte`), FASTQ mate ID parity (`pairIdsMatch`), and constant-mask redaction (`maskSlice`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `complementBase_involutive` | For every symbol `b` in the 16-symbol IUPAC DNA alphabet, `complementBase (complementBase b) = b`. | *(none)* |
| `revcomp_length` | `(revcomp s).length = s.length`. | `propext` |
| `revcomp_involutive` | `revcomp (revcomp s) = s`. | `propext`, `Quot.sound` |
| `filter_append` | `(xs ++ ys).filter p = xs.filter p ++ ys.filter p`. | `propext` |
| `filter_idempotent` | `(xs.filter p).filter p = xs.filter p`. | `propext` |
| `rename_preserves_length` | `(xs.map f).length = xs.length`. | `propext` |
| `rename_bijective_roundtrip` | Under any bijective contig rename (`∀ x, g (f x) = x`), `(xs.map f).map g = xs`. | `propext` |
| `seqTrim_mott_bounds` | Mott trimming selects a valid prefix bound `mottBestEnd deltas ≤ deltas.length` and preserves optimal score dominance. | `propext`, `Quot.sound` |
| `seqDetect_classify_exclusive` | First-byte format sniffing assigns every byte to a unique, mutually exclusive format family (FASTA, FASTQ, gzip/BGZF, VCF/GFF comment, or text). | `propext`, `Classical.choice`, `Quot.sound` |
| `fastqPairCheck_iff_eq` | Paired-end FASTQ ID concordance returns `true` iff R1 and R2 have equal lengths and identical IDs at every index. | `propext` |
| `redact_mask_length_and_idempotent` | Redaction masking preserves exact sequence length and is strictly idempotent (`maskSlice m (maskSlice m xs) = maskSlice m xs`). | `propext` |

### 9. `Moonwater.CodecAndMetrics` — Concordance Metrics, VCF↔BCF Codec & MLP Inference Invariants

- **Source:** `formal/lean/Moonwater/CodecAndMetrics.lean`
- **Corresponding contracts:** `moonwater.vcf-concordance`, `moonwater.allele-concordance`, `moonwater.vcf-to-bcf`, `moonwater.bcf-to-vcf`, `moonwater.mlp-infer`
- **Model:** Variant call confusion counts (`ConfusionCounts`), diploid genotype states (`Genotype`), symmetric concordance & LOH partition (`isConcordant`, `isLohCandidate`), abstract invertible record codecs (`List.map`), and exact integer affine + ReLU layers (`affineLayer`, `reluLayer`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `vcfConcordance_f1_bounds` | Exact integer F1 cross-multiplication invariant: `2 * TP ≤ 2 * TP + FP + FN`, with equality iff `FP = 0 ∧ FN = 0`. | `propext`, `Quot.sound` |
| `alleleConcordance_loh_partition` | Every diploid pair `(g1, g2)` is classified into concordant, LOH-candidate, or discordant states with zero overlap between concordant and LOH states. | `propext` |
| `alleleConcordance_symm` | Diploid genotype concordance is symmetric: `isConcordant g1 g2 = isConcordant g2 g1`. | `propext` |
| `vcf_bcf_stream_roundtrip` | Under any invertible per-record VCF↔BCF codec, encoding then decoding a VCF stream recovers every record identically. | `propext` |
| `bcf_vcf_stream_roundtrip` | Under any invertible per-record BCF↔VCF codec, decoding then re-encoding a BCF stream recovers every record identically. | `propext` |
| `mlp_relu_nonneg` | `0 ≤ reluInt x` for every integer activation `x`. | `propext`, `Quot.sound` |
| `mlp_affine_length` | Affine layer output length equals `min weights.length bias.length`. | `propext` |
| `mlp_reluLayer_nonneg` | Every activation emitted by `reluLayer weights bias x` is non-negative (`0 ≤ y`). | `propext`, `Quot.sound` |

## Reproducing Locally

Install `elan` and the pinned toolchain in `formal/lean/lean-toolchain` (`leanprover/lean4:v4.36.0`), then run the verification gate from the repository root:

```bash
scripts/ci/check-formal.sh
```

The script checks that:

1. No proof file contains `sorry`, `admit`, `partial`, or custom `axiom` declarations.
2. `lake build` compiles all modules in `formal/lean/` with zero errors and zero warnings.
3. `lake env lean Moonwater/VerifyAxioms.lean` prints axioms for all 80 headline theorems and confirms zero `sorryAx` and zero non-standard axioms.

## Future Milestones

1. **Multiallelic VCF normalization:** Extend `Moonwater.VcfNormalize` from biallelic `(ref, alt)` pairs to joint multiallelic `List Seq` normalization matching `normalize_alleles_in_place` across arbitrary allele lists.
2. **Rust implementation bridge (Tier 2b — human-auditable harness verification):** Evaluate Kani bounded model checking and/or Aeneas Rust-to-Lean extraction directly over pure core crates without adding any shipped-core dependencies. Because human auditability of theorem statements—and spec-to-code fidelity—is the primary bottleneck as proof generation scales ([Constitution Article 12](../CONSTITUTION.md#article-12-versioning-human-authority-and-release)), prioritize small, reusable, program-agnostic Rust verification harnesses that apply uniformly across microtools:
   - **Universal panic-freedom ([Constitution Article 11](../CONSTITUTION.md#article-11-one-core-practical-interfaces-and-inspectable-source)):** Prove that parsers (`seqio`, `bedio`, `vcfio`, `gffio`, `bamio`) and core tools never panic (no out-of-bounds indexing, unchecked overflow, or `unwrap()` traps) on arbitrary bounded inputs—always returning `Ok` or a structured `Err`.
   - **Universal execution equivalence ([Constitution Article 5](../CONSTITUTION.md#article-5-portability-and-numerical-guarantees), ADR-0005/0006/0009/0011):** Prove `--threads N == --threads 1`, 1-byte streaming chunk invariance, piped/fan-out recipe equivalence to sequential execution, and equivalence between optimized streaming code and minimal unoptimized reference functions.
   - **Algebraic & round-trip harnesses on shipped Rust crates:** Directly verify `gzip-decompress(bgzf-compress(x)) == Ok(x)`, `seq-revcomp(seq-revcomp(x)) == x`, `bed-merge` idempotency, `bed-complement` involution, `vcf-normalize` haplotype preservation and idempotency, and `verify-receipt` self-consistency against the compiled Rust implementations.
   - These Tier 2b harnesses **complement** rather than replace Tier 2a Lean 4 proofs: in `#![forbid(unsafe_code)]` Rust, panic-freedom alone cannot catch silent scientific bugs (such as coordinate off-by-ones or tie-breaking errors), so explicit domain contracts and unbounded specification proofs remain essential.

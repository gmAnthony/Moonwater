# Formal Verification (Lean 4)

> **Tier 2a Specification Proofs — NOT Implementation Extraction and NOT Tier 3 Clinical Validation.**
> The machine-checked theorems on this page prove mathematical properties of Project Moonwater's formal algorithm specifications across **all** valid inputs using Lean 4's kernel (`v4.36.0`, zero external dependencies). They do **not** yet prove equivalence between the Lean 4 specification and the shipped Rust parser/I/O implementations (future Rust-level verification via Aeneas or Kani is tracked separately), and they **never** constitute clinical or biological validation (`scientificValidation: "not-provided"`, [Constitution Article 2](../CONSTITUTION.md#article-2-evidence-before-claims)).

## Why Specification Proofs Complement Testing

Unit tests, property tests, and [differential characterization](differential-characterization.md) exercise finite fixture sets against real binaries (`seqkit`, `bedtools`, `bcftools`, `samtools`, `bgzip`, `tabix`, `gzip`, `jellyfish`, `cutadapt`, `fastp`, `gffread`). Formal verification adds a distinct, orthogonal layer of assurance:

- **Universal quantification over all inputs:** A Lean 4 proof covers every possible interval list, every DNA reference sequence and valid biallelic variant, every Algorithm R reservoir draw schedule, every quality-delta array, every BCFv2.2 `GT` code stream, and every record-stream partition — not just sampled cases.
- **Zero-dependency, offline kernel check:** The entire proof library (`formal/lean/`) uses pure Lean 4 core only (no Mathlib or third-party packages), compiles offline in roughly 5 seconds, and carries zero impact on Moonwater's shipped Rust crates, `Cargo.toml`, `Cargo.lock`, Python SDK, or sealed catalog assets.
- **Audited axiom hygiene:** Every headline theorem is audited via `#print axioms` in `formal/lean/Moonwater/VerifyAxioms.lean` and `scripts/ci/check-formal.sh`. Any `sorry`, `admit`, `partial`, `sorryAx`, or custom `axiom` fails the check with a non-zero exit code.

## Scope and Evidence Boundary

To keep claims strictly honest under [Constitution Article 2](../CONSTITUTION.md#article-2-evidence-before-claims), Moonwater separates four distinct verification tiers:

| Tier | What it establishes | Current status |
| --- | --- | --- |
| **Tier 1: Unit & golden tests** | Determinism, error contracts, and ABI parity across native Rust, `wasm32-unknown-unknown`, and `wasm32-wasip1` | Passed in CI |
| **Tier 2a: Specification proofs (Lean 4)** | Universal mathematical properties of the formal core algorithms (`IntervalAlgebra`, `VcfNormalize`, `ParallelMonoid`, `RecipeDag`, `ModPileupMonoid`, `GenomicIndex`, `ParallelBgzf`, `SequenceTransforms`, `CodecAndMetrics`) across **55 / 55** catalog tools | **103 / 103 theorems kernel-checked** |
| **Tier 2b: Implementation verification & differential testing** | Live comparison against community reference binaries ([Differential Characterization Report](differential-characterization.md)); formal Rust-to-spec equivalence (Aeneas/Kani) | Differential suite passed (`97/97`, `14,500` fuzz checks pre-merge + `290/290` post-merge smoke, `38/38` gauntlet); Rust extraction/bounded model checking is a **future milestone** |
| **Tier 3: Scientific / clinical validation** | Fitness for a specific wet-lab assay, reference build, or medical decision on real samples | **`not-provided`** (belongs to the laboratory or study) |

### Model Scope & Proof Strength Boundary

To keep proof claims exact and auditable:

- **Concrete algorithmic specifications (model specific Moonwater rules):** sweep-line `bed-merge`/`bed-complement`/`bed-subtract` interval algebra, clamped `bed-slop`, pairwise intersection, `bed-windows` tiling, GFF↔BED bijection, `bed-map` score sums and bounds, `bed-nuc` base conservation, `bed-liftover` reverse-strand involution and `minMatch` monotonicity, Algorithm R `bed-sample` reservoir sampling, Tan et al. (2015) biallelic `vcf-normalize` (with kernel-checked well-founded termination), commutative-monoid parallel accumulators (`seq-stats`, `seq-qual`, `seq-kmer`, `vcf-stats`, `bam-stats`, `bam-depth`, `gff-stats`, `bam-allele-counts`, `bam-umi-stats`, `bam-chimeric`, `bam-mod-pileup`, `mod-pileup-merge`), staged DAG and ADR-0016 wave-plan scheduling, SAMv1/CSIv1 `VirtualOffset`/`reg2bins`/16 KiB linear index, `.fai` byte-offset monotonicity, tabix symbolic `INFO/END` span validity, monotonic `vcf-concat` boundaries, 16-symbol IUPAC `seq-revcomp`, Cutadapt right-to-left global argmax Mott trimming (`seq-trim`), multi-byte offset-0 `seq-detect` format classification, `fastq-pair-check` ID matching, `redact` masking + header non-interference, `vcf-concordance` F1/precision/recall bounds, `allele-concordance` exact/LOH/opposite-hom site & list partition, concrete BCFv2.2 §6.3.3 `GT` bit-packing round-trips & INT8 sentinel non-collision (`vcf-to-bcf`, `bcf-to-vcf`), integer `mlp-infer` affine width / ReLU non-negativity / first-index logit-shift argmax invariance, `vcf-query` long/wide shapes, `bam-time-slice` half-open idempotency / shift invariance / adjacent partition, `bam-longread-qc` N50/N90 ordering & adaptive-sampling conservation, `vcf-phase-stats` NG50 ≤ N50 dominance & span monotonicity, `mod-pileup-to-features` weighted count associativity & coverage-mask monotonicity, `bam-bin-counts` midpoint clamping & disjoint short/long fragment bounds, and `linear-infer` masked-dot zeroing & abstention monotonicity.
- **Parametric lifting lemmas (assume a caller-supplied property):** `filter_append` and `filter_idempotent` (pure record predicate), `rename_preserves_length` and `rename_bijective_roundtrip` (assumed inverse `g (f x) = x`), `bgzfBlocks_roundtrip` and `decompress_compress_roundtrip` (assumed invertible block codec `dec (enc b) = b`), and `bamCat_records_assoc` (list flattening associativity). These lift a per-element/per-block property to streams and do not prove properties of `flate2` DEFLATE or arbitrary user-supplied rename maps.
- **Not yet proved formally:** Byte-level FASTA/FASTQ/BED/VCF/BAM/BCF binary parsing beyond BCF `GT` bit-packing, UTF-8/ASCII framing, `u64` checked arithmetic overflow paths, IEEE-754 floating-point rounding inside `mlp-infer` and `linear-infer` (softmax/LayerNorm/calibration/dot products), OS/WASM thread scheduling, `flate2` DEFLATE internals, and Rust-to-Lean code equivalence. Those boundaries remain covered by Tier 1/2b Rust tests, differential/fuzzing suites, and `#![forbid(unsafe_code)]`.

## Verified Modules and Theorems

Toolchain: `leanprover/lean4:v4.36.0` (Lake `5.0.0`, zero external dependencies).
All **103** headline theorems depend strictly on Lean 4's standard foundational axioms (`propext`, `Classical.choice`, and `Quot.sound`; `subtract_minOverlap_mono`, `wavePlan_no_cross_wave_cycle`, `vcfConcat_monotonic_boundary`, `bgzfBlocks_roundtrip`, and `complementBase_involutive` use zero axioms) with zero `sorryAx` and zero custom axioms.

### 1. `Moonwater.IntervalAlgebra` — Half-Open Genomic Interval Algebra (24 theorems)

- **Source:** `formal/lean/Moonwater/IntervalAlgebra.lean`
- **Corresponding contracts:** [`moonwater.bed-merge`](../specs/tools/bed-merge-v1.md), [`moonwater.bed-complement`](../specs/tools/bed-complement-v1.md), [`moonwater.bed-slop`](../specs/tools/bed-slop-v1.md), [`moonwater.bed-intersect`](../specs/tools/bed-intersect-v1.md), [`moonwater.vcf-bed-intersect`](../specs/tools/vcf-bed-intersect-v1.md), [`moonwater.bed-stats`](../specs/tools/bed-stats-v1.md), [`moonwater.bed-windows`](../specs/tools/bed-windows-v1.md), [`moonwater.gff-to-bed`](../specs/tools/gff-to-bed-v1.md), [`moonwater.bed-map`](../specs/tools/bed-map-v1.md), [`moonwater.bed-nuc`](../specs/tools/bed-nuc-v1.md), [`moonwater.bed-liftover`](../specs/tools/bed-liftover-v1.md), [`moonwater.bed-sample`](../specs/tools/bed-sample-v1.md), [`moonwater.bed-subtract`](../specs/tools/bed-subtract-v1.md)
- **Model:** Half-open 0-based `Interval` (`start < end_`), `SortedStart`, `Canonical`, sweep-line `mergeSorted`, `complementSorted`, & `subtractSorted`, clamped `slopInterval`, pairwise `intervalIntersect`, merged coverage `totalLen`, fixed-width `tileWindows`, 1-based closed `GffInterval` bijection `gffToBed`/`bedToGff`, additive `sumScores`, `NucClass` base counts, reverse-strand `revCoordInterval`, `minMatchPasses`, and stateful Algorithm R `reservoirSample` matching `ReservoirSampler::observe_line`.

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
| `bedMap_sum_append` | Additive interval-map score aggregation distributes over split overlap lists: `sumScores (xs ++ ys) = sumScores xs + sumScores ys`. | `propext` |
| `bedMap_agg_bounds` | If every overlapping score lies in `[lo, hi]`, then `xs.length * lo ≤ sumScores xs ≤ xs.length * hi`. | `propext`, `Classical.choice`, `Quot.sound` |
| `bedNuc_base_conservation` | Base classification partitions interval length exactly (`A + C + G + T + N + other = len` and `GC ≤ len`). | `propext`, `Classical.choice`, `Quot.sound` |
| `liftover_revCoord_involutive` | Reverse-strand UCSC chain coordinate inversion `[s, e) ↦ [qSize - e, qSize - s)` is an exact length-preserving involution. | `propext`, `Quot.sound` |
| `liftover_minMatch_mono` | Monotonicity of `minMatch`: increasing matched bases never turns a passing liftover alignment into an unmapped interval. | `propext`, `Quot.sound` |
| `bedSample_reservoir_invariants` | Algorithm R `reservoirSample k rng xs` emits exact cardinality `min k xs.length`, maps every entry to its exact source index and element in `xs`, and emits pairwise distinct input indices. | `propext`, `Classical.choice`, `Quot.sound` |
| `subtractSorted_canonical` | Sweep-line subtraction `subtractSorted a bs` emits `Canonical` (strictly sorted, disjoint, non-book-ended) surviving fragments. | `propext`, `Quot.sound` |
| `mem_subtractSorted` | Exact set-difference semantics for `bed-subtract`: `memList x (subtractSorted a bs) ↔ a.mem x ∧ ¬ memList x bs`. | `propext`, `Classical.choice`, `Quot.sound` |
| `subtract_minOverlap_mono` | Exact cross-multiplication monotonicity for union `minOverlapFraction`: `ov1 ≤ ov2` preserves `aLen * num ≤ ov * den`. | *(none)* |

### 2. `Moonwater.VcfNormalize` — Tan, Abecasis & Kang (2015) Algorithm 1 (3 theorems)

- **Source:** `formal/lean/Moonwater/VcfNormalize.lean`
- **Corresponding contract:** [`moonwater.vcf-normalize`](../specs/tools/vcf-normalize-v1.md) (`crates/vcf-normalize/src/lib.rs`)
- **Model:** 0-based biallelic `Variant` (`pos = POS - 1`, `ref`, `alt`) over DNA sequences `Seq := List UInt8`, reference validity `MatchesRef R v`, exact mutated haplotype semantics `applyVariant R v = R.take v.pos ++ v.alt ++ R.drop (v.pos + v.ref.length)`, identical-allele guard (`v.ref == v.alt` passed through unchanged), `rightTrimLeftAlign`, and `leftTrim`.
- **Kernel-checked termination:** Both `rightTrimLeftAlign` (measure `v.pos + v.ref.length + v.alt.length`) and `leftTrim` (measure `v.ref.length`) are proved terminating by Lean 4's well-founded recursion kernel with zero `partial` annotations.

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `normalize_preserves_ref` | If `MatchesRef R v`, then `MatchesRef R (normalize R v)`. | `propext`, `Classical.choice`, `Quot.sound` |
| `normalize_preserves_haplotype` | For every reference `R` and valid variant `v`, `applyVariant R (normalize R v) = applyVariant R v` (exact mutated DNA sequence preservation). | `propext`, `Classical.choice`, `Quot.sound` |
| `normalize_parsimonious` | For every valid non-monomorphic variant (`v.ref ≠ v.alt`), `normalize R v` is `Parsimonious` (non-empty alleles, not right-trimmable/left-shiftable, and not left-trimmable). | `propext`, `Classical.choice`, `Quot.sound` |

### 3. `Moonwater.ParallelMonoid` — Deterministic Parallel Reduction (ADR-0006, 11 theorems)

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

### 4. `Moonwater.RecipeDag` — Multi-Port Acyclic DAG Deadlock Freedom & Wave-Decomposed Streaming (ADR-0011, ADR-0016, 8 theorems)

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

### 5. `Moonwater.ModPileupMonoid` — Intraoperative Methylation Pileup Monoid (ADR-0018, 7 theorems)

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

### 6. `Moonwater.GenomicIndex` — SAMv1/CSIv1 Virtual Offsets, Indexing & Concatenation (ADR-0017, ADR-0026, ADR-0033, 10 theorems)

- **Source:** `formal/lean/Moonwater/GenomicIndex.lean`
- **Corresponding implementations & decisions:** `crates/bamio/src/index.rs`, `crates/bam-index/src/lib.rs`, `crates/bam-cat/src/lib.rs`, `crates/fasta-index/src/lib.rs`, `crates/tabix-index/src/lib.rs`, `crates/vcf-concat/src/lib.rs`, [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0026](decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md), [ADR-0033](decisions/0033-goal-5-wave-a-indexing-and-interval-vcf-glue.md)
- **Model:** SAMv1 §4.1.1 64-bit packed BGZF `VirtualOffset`, generalized CSIv1 §3 / SAMv1 §5.3 hierarchical binning (`reg2bin`, `InReg2Bins`), SAMv1 §5.2 16 KiB linear-index windows, multi-batch BAM record concatenation, `.fai` line-width byte-offset arithmetic (`faiByteOffset`), tabix symbolic `INFO/END` spans, and non-decreasing shard concatenation (`NonDecreasing`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `virtualOffset_roundtrip` | For any `u < 65536`, unpacking `packVirtualOffset c u` recovers `(c, u)` losslessly. | `propext`, `Classical.choice`, `Quot.sound` |
| `virtualOffset_order_lex` | For `u1, u2 < 65536`, `packVirtualOffset c1 u1 < packVirtualOffset c2 u2 ↔ c1 < c2 ∨ (c1 = c2 ∧ u1 < u2)`. | `propext`, `Classical.choice`, `Quot.sound` |
| `levelOffset_disjoint` | Distinct binning levels `l1 < l2` occupy strictly disjoint bin-ID ranges (`levelOffset l1 + x < levelOffset l2` for `x < 2^(3*l1)`). | `propext`, `Quot.sound` |
| `reg2bin_covers_interval` | Every coordinate `x ∈ [beg, end)` bounded by `2^(minShift + 3*depth)` maps to the exact same bucket at `reg2binLevel` as `beg`. | `propext`, `Classical.choice`, `Quot.sound` |
| `reg2bins_overlap_sound` | If alignment `[alBeg, alEnd)` and query `[qBeg, qEnd)` share any coordinate `x`, then `reg2bin alBeg alEnd` is guaranteed to lie in `InReg2Bins qBeg qEnd` (indexed slicing never silently drops an overlapping record). | `propext`, `Classical.choice`, `Quot.sound` |
| `linearIndex_window_covers` | Every 16 KiB linear-index window overlapped by alignment `[alBeg, alEnd)` lies in `[alBeg / 16384, (alEnd - 1) / 16384]`. | `propext`, `Quot.sound` |
| `bamCat_records_assoc` | Multi-batch BAM concatenation is strictly associative across arbitrary sequential batch groupings. | `propext` |
| `faiOffset_strict_mono` | SAMtools `.fai` byte-offset arithmetic `offset + (pos / lineBases) * lineWidth + (pos % lineBases)` is strictly monotone and injective whenever `0 < lineBases ≤ lineWidth`. | `propext`, `Quot.sound` |
| `tabix_vcf_symbolic_end_valid` | Symbolic VCF `INFO/END` intervals with `1 ≤ POS ≤ END` map to non-empty 0-based half-open `[POS - 1, END)` covering every 1-based base in `[POS, END]`. | `propext`, `Quot.sound` |
| `vcfConcat_monotonic_boundary` | Concatenating two non-decreasing VCF shards whose boundary satisfies `∀ x ∈ s1, ∀ y ∈ s2, x ≤ y` preserves global non-decreasing order. | *(none)* |

### 7. `Moonwater.ParallelBgzf` — Deterministic Block-Parallel BGZF & Decompression Round-Trip (ADR-0017, 5 theorems)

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

### 8. `Moonwater.SequenceTransforms` — Sequence, Filter, Contig-Rename, Trimming, Detection & Redaction Invariants (11 theorems)

- **Source:** `formal/lean/Moonwater/SequenceTransforms.lean`
- **Corresponding contracts:** `moonwater.seq-revcomp`, `moonwater.seq-filter`, `moonwater.vcf-filter`, `moonwater.chrom-rename`, `moonwater.seq-trim`, `moonwater.seq-detect`, `moonwater.fastq-pair-check`, `moonwater.redact`
- **Model:** Full 16-symbol IUPAC DNA alphabet (`IupacBase`), Watson-Crick `complementBase`, `revcomp`, pure record `List.filter`, record-level contig rename maps (`List.map`), Cutadapt right-to-left global argmax Mott scan (`mottScan` with `sumInt`), multi-byte offset-0 format detector (`detectBytes` with `CompressionCodec`, `SeqFormat`, and `skipLeadingNewlines`), FASTQ mate ID parity (`pairsMatch`), and record-level redaction (`SeqRec`, `redactRec`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `complementBase_involutive` | For every symbol `b` in the 16-symbol IUPAC DNA alphabet, `complementBase (complementBase b) = b`. | *(none)* |
| `revcomp_length` | `(revcomp s).length = s.length`. | `propext` |
| `revcomp_involutive` | `revcomp (revcomp s) = s`. | `propext`, `Quot.sound` |
| `filter_append` | `(xs ++ ys).filter p = xs.filter p ++ ys.filter p` *(parametric lifting lemma)*. | `propext` |
| `filter_idempotent` | `(xs.filter p).filter p = xs.filter p`. | `propext` |
| `rename_preserves_length` | `(xs.map f).length = xs.length`. | `propext` |
| `rename_bijective_roundtrip` | Under any bijective contig rename (`∀ x, g (f x) = x`), `(xs.map f).map g = xs` *(parametric lifting lemma)*. | `propext` |
| `seqTrim_mott_bounds` | `mottScan deltas 0 0 0 0` returns a cut `≤ deltas.length` attaining a non-negative global maximum `sumInt (deltas.take cut)` across all `k ≤ deltas.length`, strictly beating every smaller cut `k < cut`. | `propext`, `Classical.choice`, `Quot.sound` |
| `seqDetect_classify_exclusive` | `detectBytes` classifies gzip/bzip2/zstd/xz strictly at offset 0, skips leading LF/CR before FASTA/FASTQ/Empty, rejects offset-1 gzip magic (`10 :: 0x1f :: 0x8b :: rest = .Unknown`), and ensures the four compressed opening bytes never classify as `.Fasta`, `.Fastq`, or `.Empty`. | `propext`, `Quot.sound` |
| `fastqPairCheck_iff_eq` | Paired-end FASTQ ID concordance returns `true` iff `r1 = r2` (equal lengths and identical IDs at every index). | `propext` |
| `redact_mask_length_and_idempotent` | Constant-mask replacement preserves length and is idempotent; `redactRec` satisfies header non-interference (records differing only in arbitrary PHI-bearing headers produce identical output) and preserves `seq`/`qual` lengths for any length-preserving `maskSeq`. | `propext` |

### 9. `Moonwater.CodecAndMetrics` — Concordance Metrics, BCFv2.2 `GT` Codec, MLP, VCF Query, Time Slicing, Long-Read N50/N90, Phase-Block NG50 & Goal 6 Oncology Primitives (24 theorems)

- **Source:** `formal/lean/Moonwater/CodecAndMetrics.lean`
- **Corresponding contracts:** `moonwater.vcf-concordance`, `moonwater.allele-concordance`, `moonwater.vcf-to-bcf`, `moonwater.bcf-to-vcf`, `moonwater.mlp-infer`, `moonwater.vcf-query`, `moonwater.bam-time-slice`, `moonwater.bam-longread-qc`, `moonwater.vcf-phase-stats`, `moonwater.mod-pileup-to-features`, `moonwater.bam-bin-counts`, `moonwater.linear-infer`
- **Model:** Variant call confusion counts (`ConfusionCounts`), diploid genotype states (`Genotype`, `isExactMatch`, `isLohCompatible`, `isOppositeHom`, `exactCount`, `lohCompatibleCount`, `oppositeHomCount`), concrete BCFv2.2 §6.3.3 `GT` bit-packing (`BcfGtAllele`, `encodeBcfGt`, `decodeBcfGt`), exact integer MLP layers (`affineLayer`, `reluInt`, `argmaxIdx`), VCF long/wide shape models (`vcfQueryLongRows`, `vcfQueryWideColumns`), half-open timestamp slicing (`timeSlice`), adaptive-sampling `sumReadBases`, descending cumulative quantile lookup (`SortedDesc`, `sumNat`, `computeNx`), exact integer `(n_mod, n_valid)` batch sums (`addModCounts`), clamped cfDNA midpoints, and masked integer dot products (`maskedDot`).

| Theorem | Mathematical statement | Axioms |
| --- | --- | --- |
| `vcfConcordance_f1_bounds` | `f1Num c ≤ f1Den c`, `f1Num c = f1Den c ↔ c.fp = 0 ∧ c.fn = 0`, `c.tp ≤ c.tp + c.fp`, and `c.tp ≤ c.tp + c.fn`. | `propext`, `Classical.choice`, `Quot.sound` |
| `alleleConcordance_loh_partition` | At every site, `isExactMatch g1 g2 = true → isLohCompatible g1 g2 = true` and `isLohCompatible g1 g2 = !isOppositeHom g1 g2`; over any site list, `exactCount ≤ lohCompatibleCount` and `lohCompatibleCount + oppositeHomCount = sites.length`. | `propext`, `Classical.choice`, `Quot.sound` |
| `alleleConcordance_symm` | Swapping `sampleA` and `sampleB` preserves `isExactMatch`, `isLohCompatible`, and `isOppositeHom` identically. | `propext` |
| `vcf_bcf_stream_roundtrip` | Concrete BCFv2.2 §6.3.3 `GT` bit-packing `encodeBcfGt`→`decodeBcfGt` recovers every allele stream identically and keeps alleles `< 63` strictly below `INT8` sentinels (`0x80`/`0x81`). | `propext`, `Classical.choice`, `Quot.sound` |
| `bcf_vcf_stream_roundtrip` | Concrete BCFv2.2 §6.3.3 `GT` bit-packing `decodeBcfGt`→`encodeBcfGt` recovers every packed `GT` code stream identically. | `propext`, `Classical.choice`, `Quot.sound` |
| `mlp_relu_nonneg` | `0 ≤ reluInt x` for every integer activation `x`. | `propext`, `Quot.sound` |
| `mlp_affine_length` | Affine layer output length equals `min weights.length bias.length`. | `propext` |
| `mlp_reluLayer_nonneg` | Every output activation emitted by `(affineLayer weights bias x).map reluInt` is non-negative (`0 ≤ y`). | `propext`, `Quot.sound` |
| `mlp_argmax_shift_invariant` | Adding any integer constant `c` to every logit leaves first-index `argmaxIdx` unchanged; the returned index attains the global maximum and strictly beats every earlier index. | `propext`, `Quot.sound` |
| `vcfQuery_long_row_count` | Long-mode VCF→TSV extraction emits exactly `variants.length * samples.length` data rows. | `propext`, `Quot.sound` |
| `vcfQuery_wide_column_count` | Wide-mode VCF→TSV extraction emits exactly `(# site/INFO columns) + (# FORMAT columns) * sampleCount` columns. | `propext`, `Quot.sound` |
| `timeSlice_window_idempotent` | Slicing a timestamped BAM stream twice with identical half-open `[lo, hi)` bounds is idempotent. | `propext`, `Quot.sound` |
| `timeSlice_elapsed_shift_equiv` | Translating both `runStart` and read timestamp by any fixed UTC offset `delta` leaves elapsed-window membership invariant. | `propext`, `Classical.choice`, `Quot.sound` |
| `timeSlice_adjacent_partition` | Splitting `[a, c)` at any `b` with `a ≤ b ≤ c` partitions timestamped reads disjointly and without gaps (`count([a, b)) + count([b, c)) = count([a, c))`). | `propext`, `Classical.choice`, `Quot.sound` |
| `longreadQc_n50_n90_order` | For any non-empty descending list of positive read lengths, both `N50` and `N90` exist, belong to `xs`, and satisfy `N90 ≤ N50`. | `propext`, `Classical.choice`, `Quot.sound` |
| `longreadQc_adaptive_partition` | Partitioning mapped QC-pass reads into `onTarget` and `offTarget` sets preserves exact total base yield. | `propext`, `Quot.sound` |
| `vcfPhaseStats_ng50_le_n50` | Whenever `sumNat spans ≤ genomeLen`, defined `NG50` implies defined `N50` with `NG50 ≤ N50` (both drawn from `spans`), and shortfall below `ceil(genomeLen / 2)` yields `none`. | `propext`, `Classical.choice`, `Quot.sound` |
| `vcfPhaseStats_blockSpan_nonneg_and_mono` | Extending a phase block `[minPos, maxPos]` with a new variant at `p` never shrinks its span `maxPos - minPos`. | `propext`, `Quot.sound` |
| `modPileupToFeatures_weighted_assoc` | Coverage-weighted `(n_mod, n_valid)` integer summation across `mod-pileup-merge` batches is strictly associative. | `propext` |
| `modPileupToFeatures_observed_mono` | Tightening `minValidCoverage` (`m1 ≤ m2`) monotonically shrinks or preserves the observed probe mask. | `propext`, `Quot.sound` |
| `bamBinCounts_midpoint_in_bounds` | Clamping any proper-pair fragment midpoint `rawMid` to `[0, contigLen - 1]` stays strictly inside `[0, contigLen)`. | `propext`, `Classical.choice`, `Quot.sound` |
| `bamBinCounts_short_long_disjoint_bound` | When `shortHi < longLo`, short and long cfDNA fragment intervals are disjoint so `shortCount + longCount ≤ totalCount`. | `propext`, `Quot.sound` |
| `linearInfer_masked_dot_zero_unobserved` | When every entry has `observed = false`, `maskedDot = 0` regardless of weights or placeholder values. | `propext` |
| `linearInfer_abstention_mono` | Raising `minObservedFeatures` (`m1 ≤ m2`) never turns an abstaining sample into a non-abstaining call. | `propext`, `Quot.sound` |

## Reproducing Locally

Install `elan` and the pinned toolchain in `formal/lean/lean-toolchain` (`leanprover/lean4:v4.36.0`), then run the verification gate from the repository root:

```bash
scripts/ci/check-formal.sh
```

The script checks that:

1. No proof file contains `sorry`, `admit`, `partial`, or custom `axiom` declarations.
2. `lake build` compiles all modules in `formal/lean/` with zero errors and zero warnings.
3. `lake env lean Moonwater/VerifyAxioms.lean` prints axioms for all **103** headline theorems and confirms zero `sorryAx` and zero non-standard axioms.

## Future Milestones

1. **Multiallelic VCF normalization:** Extend `Moonwater.VcfNormalize` from biallelic `(ref, alt)` pairs to joint multiallelic `List Seq` normalization matching `normalize_alleles_in_place` across arbitrary allele lists.
2. **Rust implementation bridge (Tier 2b — human-auditable harness verification):** Evaluate Kani bounded model checking and/or Aeneas Rust-to-Lean extraction directly over pure core crates without adding any shipped-core dependencies. Because human auditability of theorem statements—and spec-to-code fidelity—is the primary bottleneck as proof generation scales ([Constitution Article 12](../CONSTITUTION.md#article-12-versioning-human-authority-and-release)), prioritize small, reusable, program-agnostic Rust verification harnesses that apply uniformly across microtools:
   - **Universal panic-freedom ([Constitution Article 11](../CONSTITUTION.md#article-11-one-core-practical-interfaces-and-inspectable-source)):** Prove that parsers (`seqio`, `bedio`, `vcfio`, `gffio`, `bamio`) and core tools never panic (no out-of-bounds indexing, unchecked overflow, or `unwrap()` traps) on arbitrary bounded inputs—always returning `Ok` or a structured `Err`.
   - **Universal execution equivalence ([Constitution Article 5](../CONSTITUTION.md#article-5-portability-and-numerical-guarantees), ADR-0005/0006/0009/0011):** Prove `--threads N == --threads 1`, 1-byte streaming chunk invariance, piped/fan-out recipe equivalence to sequential execution, and equivalence between optimized streaming code and minimal unoptimized reference functions.
   - **Algebraic & round-trip harnesses on shipped Rust crates:** Directly verify `gzip-decompress(bgzf-compress(x)) == Ok(x)`, `seq-revcomp(seq-revcomp(x)) == x`, `bed-merge` idempotency, `bed-complement` involution, `vcf-normalize` haplotype preservation and idempotency, and `verify-receipt` self-consistency against the compiled Rust implementations.
   - These Tier 2b harnesses **complement** rather than replace Tier 2a Lean 4 proofs: in `#![forbid(unsafe_code)]` Rust, panic-freedom alone cannot catch silent scientific bugs (such as coordinate off-by-ones or tie-breaking errors), so explicit domain contracts and unbounded specification proofs remain essential.

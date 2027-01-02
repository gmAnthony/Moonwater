import codecAndMetricsSource from '../../../formal/lean/Moonwater/CodecAndMetrics.lean?raw';
import externalSortMergeSource from '../../../formal/lean/Moonwater/ExternalSortMerge.lean?raw';
import genomicIndexSource from '../../../formal/lean/Moonwater/GenomicIndex.lean?raw';
import intervalAlgebraSource from '../../../formal/lean/Moonwater/IntervalAlgebra.lean?raw';
import modPileupMonoidSource from '../../../formal/lean/Moonwater/ModPileupMonoid.lean?raw';
import parallelBgzfSource from '../../../formal/lean/Moonwater/ParallelBgzf.lean?raw';
import parallelMonoidSource from '../../../formal/lean/Moonwater/ParallelMonoid.lean?raw';
import recipeDagSource from '../../../formal/lean/Moonwater/RecipeDag.lean?raw';
import sequenceTransformsSource from '../../../formal/lean/Moonwater/SequenceTransforms.lean?raw';
import treeInferenceSource from '../../../formal/lean/Moonwater/TreeInference.lean?raw';
import vcfNormalizeSource from '../../../formal/lean/Moonwater/VcfNormalize.lean?raw';
import verifyAxiomsSource from '../../../formal/lean/Moonwater/VerifyAxioms.lean?raw';
import leanToolchainRaw from '../../../formal/lean/lean-toolchain?raw';

export type FormalTheorem = {
  readonly name: string;
  readonly summary: string;
  readonly axioms: readonly string[];
};

export type FormalModuleId =
  | 'VcfNormalize'
  | 'IntervalAlgebra'
  | 'ParallelMonoid'
  | 'RecipeDag'
  | 'ModPileupMonoid'
  | 'GenomicIndex'
  | 'ParallelBgzf'
  | 'SequenceTransforms'
  | 'CodecAndMetrics'
  | 'ExternalSortMerge'
  | 'TreeInference'
  | 'VerifyAxioms';

export type FormalModule = {
  readonly id: FormalModuleId;
  readonly filename: string;
  readonly repoPath: string;
  readonly summary: string;
  readonly source: string;
  readonly lineCount: number;
  readonly tools: readonly string[];
  readonly theorems: readonly FormalTheorem[];
};

export type ToolFormalProof = {
  readonly module: FormalModule;
  readonly theorems: readonly FormalTheorem[];
  readonly toolchain: string;
};

export const LEAN_TOOLCHAIN = leanToolchainRaw.trim();

export const LEAN_VERSION_LABEL = (() => {
  const match = /:v?(.+)$/.exec(LEAN_TOOLCHAIN);
  return match?.[1] ? `lean ${match[1]}` : LEAN_TOOLCHAIN;
})();

function countLines(source: string): number {
  const normalized = source.replaceAll('\r\n', '\n').replace(/\n$/, '');
  return normalized.length === 0 ? 0 : normalized.split('\n').length;
}

const VCF_NORMALIZE_MODULE: FormalModule = {
  id: 'VcfNormalize',
  filename: 'VcfNormalize.lean',
  repoPath: 'formal/lean/Moonwater/VcfNormalize.lean',
  summary:
    'Tan, Abecasis & Kang (2015) Algorithm 1 biallelic VCF normalization: kernel-checked termination, reference preservation, exact mutated haplotype preservation, and parsimony/left-alignment.',
  source: vcfNormalizeSource,
  lineCount: countLines(vcfNormalizeSource),
  tools: ['moonwater.vcf-normalize'],
  theorems: [
    {
      name: 'normalize_preserves_ref',
      summary: 'If MatchesRef R v, then MatchesRef R (normalize R v).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'normalize_preserves_haplotype',
      summary:
        'For every reference R and valid variant v, applyVariant R (normalize R v) = applyVariant R v (exact mutated DNA sequence preservation).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'normalize_parsimonious',
      summary:
        'For every valid non-monomorphic variant (v.ref ≠ v.alt), normalize R v is Parsimonious (non-empty alleles, not right-trimmable/left-shiftable, and not left-trimmable).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
  ],
};

const INTERVAL_ALGEBRA_MODULE: FormalModule = {
  id: 'IntervalAlgebra',
  filename: 'IntervalAlgebra.lean',
  repoPath: 'formal/lean/Moonwater/IntervalAlgebra.lean',
  summary:
    'Half-open 0-based genomic interval algebra: sweep-line merge canonicity, point membership, idempotency, and coverage measure; sweep-line complement canonicity and set-difference; clamped slop bounds and containment; pairwise intersection symmetry/idempotence/set semantics; fixed-width window tiling; 1-based closed GFF to 0-based half-open BED bijection; additive map aggregation and bounds (bed-map); base-count conservation (bed-nuc); chain liftover reverse-strand involution and minMatch monotonicity (bed-liftover); Algorithm R reservoir sampling invariants (bed-sample); and sweep-line subtraction (bed-subtract).',
  source: intervalAlgebraSource,
  lineCount: countLines(intervalAlgebraSource),
  tools: [
    'moonwater.bed-merge',
    'moonwater.bed-complement',
    'moonwater.bed-slop',
    'moonwater.bed-intersect',
    'moonwater.vcf-bed-intersect',
    'moonwater.bed-stats',
    'moonwater.bed-windows',
    'moonwater.gff-to-bed',
    'moonwater.bed-map',
    'moonwater.bed-nuc',
    'moonwater.bed-liftover',
    'moonwater.bed-sample',
    'moonwater.bed-subtract',
  ],
  theorems: [
    {
      name: 'mergeSorted_canonical',
      summary: 'For any start-sorted interval list xs, mergeSorted xs is Canonical (sorted, disjoint, non-book-ended).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mem_mergeSorted',
      summary: 'For any start-sorted xs and coordinate x, x is covered by mergeSorted xs if and only if x is covered by xs.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mergeSorted_idempotent',
      summary: 'If xs is already Canonical, then mergeSorted xs = xs.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'complementSorted_canonical',
      summary: 'For any Canonical list xs bounded by L, complementSorted xs L is Canonical.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mem_complementSorted',
      summary:
        'For any Canonical list xs bounded by L and coordinate x, x is covered by complementSorted xs L if and only if x < L and x is not covered by xs.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'slopInterval_bounds',
      summary:
        'If iv.end_ ≤ L, then (slopInterval iv left right L h).end_ ≤ L (and start < end_ holds by construction of Interval).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'slopInterval_contains',
      summary: 'Slopping never shrinks an interval: every coordinate x in iv remains in slopInterval iv left right L h.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mem_intervalIntersect',
      summary: 'Exact set-intersection semantics: x lies in intervalIntersect a b iff x lies in both a and b.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'intervalIntersect_comm',
      summary: 'Pairwise interval intersection is symmetric: intervalIntersect a b = intervalIntersect b a.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'intervalIntersect_idem',
      summary: 'Pairwise interval intersection is idempotent: intervalIntersect a a = some a.',
      axioms: ['propext'],
    },
    {
      name: 'totalLen_mergeSorted_le',
      summary: 'Subadditivity of merged coverage: totalLen (mergeSorted xs) ≤ totalLen xs.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'totalLen_mergeSorted_canonical',
      summary: 'On Canonical disjoint intervals, merged union coverage equals totalLen xs exactly.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mem_tileWindows',
      summary: 'Fixed-width bed-windows tiling (step = w > 0) covers [0, L) with zero gaps: memList x (tileWindows L w hw) ↔ x < L.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'tileWindows_nonOverlapping',
      summary: 'Fixed-width bed-windows tiling (step = w > 0) emits pairwise non-overlapping windows.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'gff_bed_bijection',
      summary: '1-based closed GFF3/GTF [s, e] to 0-based half-open BED [s - 1, e) is an exact length-preserving bijection.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'bedMap_sum_append',
      summary: 'Additive interval-map score aggregation distributes over split overlap lists: sumScores (xs ++ ys) = sumScores xs + sumScores ys.',
      axioms: ['propext'],
    },
    {
      name: 'bedMap_agg_bounds',
      summary: 'If every overlapping bed-map score lies in [lo, hi], then xs.length * lo ≤ sumScores xs ≤ xs.length * hi.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'bedNuc_base_conservation',
      summary: 'Base classification in bed-nuc partitions interval length exactly (A + C + G + T + N + other = len and GC ≤ len).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'liftover_revCoord_involutive',
      summary: 'Reverse-strand UCSC chain coordinate inversion [s, e) ↦ [qSize - e, qSize - s) is a length-preserving involution.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'liftover_minMatch_mono',
      summary: 'Increasing matched bases in chain liftover never turns a passing minMatch interval into an unmapped interval.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'bedSample_reservoir_invariants',
      summary: 'Algorithm R reservoir sampling emits exact cardinality min k xs.length, exact index-to-source records from xs, and pairwise distinct input indices.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'subtractSorted_canonical',
      summary: 'Sweep-line subtraction subtractSorted a bs always emits Canonical (strictly sorted, disjoint, non-book-ended) surviving fragments.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mem_subtractSorted',
      summary: 'Exact set-difference semantics for bed-subtract: x ∈ a \\ bs iff x ∈ a and x ∉ bs.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'subtract_minOverlap_mono',
      summary: 'Exact cross-multiplication monotonicity for union minOverlapFraction: ov1 ≤ ov2 preserves aLen * num ≤ ov * den.',
      axioms: [],
    },
  ],
};

const PARALLEL_MONOID_MODULE: FormalModule = {
  id: 'ParallelMonoid',
  filename: 'ParallelMonoid.lean',
  repoPath: 'formal/lean/Moonwater/ParallelMonoid.lean',
  summary:
    'ADR-0006 deterministic parallel reduction: SeqStatsAcc, keyed Nat frequency maps (seq-qual, seq-kmer, bam-depth), fixed-width counter vectors (vcf-stats, bam-stats), GffStatsAcc (gff-stats), and keyed PairCounts maps (bam-allele-counts, bam-umi-stats, bam-chimeric, bam-mod-pileup) all form commutative monoids, so any chunking or worker partition (--threads N) yields the exact same summary as single-threaded execution (--threads 1).',
  source: parallelMonoidSource,
  lineCount: countLines(parallelMonoidSource),
  tools: [
    'moonwater.seq-stats',
    'moonwater.seq-qual',
    'moonwater.seq-kmer',
    'moonwater.vcf-stats',
    'moonwater.bam-stats',
    'moonwater.bam-depth',
    'moonwater.gff-stats',
    'moonwater.bam-allele-counts',
    'moonwater.bam-umi-stats',
    'moonwater.bam-chimeric',
    'moonwater.bam-mod-pileup',
  ],
  theorems: [
    {
      name: 'combine_empty_left',
      summary: 'SeqStatsAcc.empty.combine a = a.',
      axioms: ['propext'],
    },
    {
      name: 'combine_empty_right',
      summary: 'a.combine SeqStatsAcc.empty = a.',
      axioms: ['propext'],
    },
    {
      name: 'combine_assoc',
      summary: '(a.combine b).combine c = a.combine (b.combine c).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'combine_comm',
      summary: 'a.combine b = b.combine a (worker completion order cannot alter combined statistics).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'reduceSerial_append',
      summary: 'reduceSerial (xs ++ ys) = (reduceSerial xs).combine (reduceSerial ys).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'reduceChunked_eq_reduceSerial',
      summary: 'For every chunk partition chunks, reduceChunked chunks = reduceSerial chunks.flatten (--threads N equals --threads 1).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'reduceChunkedGen_eq_reduceSerialGen',
      summary: 'For any commutative monoid M and record projection, chunked parallel reduction equals serial reduction.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'natMap_chunked_eq_serial',
      summary: 'Keyed Nat frequency tables (seq-qual Phred bins, seq-kmer counts, bam-depth coverage) are invariant under arbitrary chunk partitioning.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'countVec_chunked_eq_serial',
      summary: 'Fixed-width counter vectors (vcf-stats, bam-stats flagstat counters) are invariant under arbitrary chunk partitioning.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'gffStats_chunked_eq_serial',
      summary: 'GffStatsAcc (record count, total span, strand counts, min/max length) is invariant under arbitrary chunk partitioning.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'pairCountMap_chunked_eq_serial',
      summary: 'Keyed PairCounts maps (bam-allele-counts, bam-umi-stats, bam-chimeric, bam-mod-pileup) are invariant under arbitrary chunk partitioning.',
      axioms: ['propext', 'Quot.sound'],
    },
  ],
};

const RECIPE_DAG_MODULE: FormalModule = {
  id: 'RecipeDag',
  filename: 'RecipeDag.lean',
  repoPath: 'formal/lean/Moonwater/RecipeDag.lean',
  summary:
    'ADR-0011 multi-port recipe DAG execution and ADR-0016 wave-decomposed stage-cut streaming: forward-edge topological order, staged evaluation readiness, total termination, ADR-0009 tree in-degree <= 1, stage-cut wave readiness, intra-wave streaming no-fan-in, cross-wave acyclicity, and wave completion.',
  source: recipeDagSource,
  lineCount: countLines(recipeDagSource),
  tools: ['moonwater.vcf-bed-intersect', 'moonwater.bed-intersect'],
  theorems: [
    {
      name: 'topoOrder_edges_forward',
      summary: 'In any valid topological ordering order, every edge (src, dst) targeting a step in order satisfies indexOf src < indexOf dst.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'stagedEval_all_inputs_ready',
      summary: 'Walking any topologically ordered DAG via stagedEval, every step s finds all upstream edge sources already in completed prior to dispatch (deadlock freedom on all acyclic DAGs).',
      axioms: ['propext'],
    },
    {
      name: 'stagedEval_completes_all',
      summary: 'stagedEval order completes every step in order in exactly order.length dispatch steps (total termination).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'tree_has_no_fanin',
      summary: 'If inDegree edges v <= 1, no two distinct edges in edges can target v (formalizing the ADR-0009 streaming-tree precondition).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'wavePlan_stageCut_ready',
      summary: 'Under ValidWavePlan, before wave w begins every upstream stageCut producer feeding wave w is already completed.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'wavePlan_stream_no_fanin',
      summary: 'Under ValidWavePlan, no step can receive two distinct incoming intra-wave streamEdge channels (preserving tree topology per wave).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'wavePlan_no_cross_wave_cycle',
      summary: 'Under ValidWavePlan, no directed edge path can return from the destination of any stageCut edge back to its source.',
      axioms: [],
    },
    {
      name: 'wavePlan_completes_all',
      summary: 'Under ValidWavePlan, sequential wave evaluation completes every step in plan.steps across numWaves wave dispatches.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
  ],
};

const MOD_PILEUP_MONOID_MODULE: FormalModule = {
  id: 'ModPileupMonoid',
  filename: 'ModPileupMonoid.lean',
  repoPath: 'formal/lean/Moonwater/ModPileupMonoid.lean',
  summary:
    'ADR-0018 intraoperative methylation pileup commutative monoid: keyed per-CpG (modCount, unmodCount) tables satisfy identity, associativity, commutativity, validCov conservation, and arbitrary batch-partition invariance.',
  source: modPileupMonoidSource,
  lineCount: countLines(modPileupMonoidSource),
  tools: ['moonwater.mod-pileup-merge'],
  theorems: [
    {
      name: 'merge_empty_left',
      summary: 'PileupTable.empty.merge a = a.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'merge_empty_right',
      summary: 'a.merge PileupTable.empty = a.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'merge_assoc',
      summary: '(a.merge b).merge c = a.merge (b.merge c).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'merge_comm',
      summary: 'a.merge b = b.merge a (intraoperative batch arrival order cannot alter merged counts).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'merge_validCov_add',
      summary: '((a.merge b) k).validCov = (a k).validCov + (b k).validCov (exact coverage conservation & minValidCov monotonicity).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mergeBatches_append',
      summary: 'mergeBatches (xs ++ ys) = (mergeBatches xs).merge (mergeBatches ys).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mergeChunked_eq_mergeBatches',
      summary: 'For every partition of real-time Nanopore sequencing batches chunks, mergeChunked chunks = mergeBatches chunks.flatten.',
      axioms: ['propext', 'Quot.sound'],
    },
  ],
};

const GENOMIC_INDEX_MODULE: FormalModule = {
  id: 'GenomicIndex',
  filename: 'GenomicIndex.lean',
  repoPath: 'formal/lean/Moonwater/GenomicIndex.lean',
  summary:
    'ADR-0017 Pillar 5 & ADR-0026 SAMv1/CSIv1 genomic index soundness: 64-bit BGZF VirtualOffset round-trip and lexicographic order isomorphism, disjoint CSIv1/BAI bin levels, interval containment, reg2bins overlap soundness, SAMv1 16 KiB linear-index window coverage (bam-index), and multi-batch BAM record concatenation associativity (bam-cat).',
  source: genomicIndexSource,
  lineCount: countLines(genomicIndexSource),
  tools: [
    'moonwater.bam-index',
    'moonwater.bam-cat',
    'moonwater.bam-stats',
    'moonwater.bam-depth',
    'moonwater.bam-filter',
    'moonwater.fasta-index',
    'moonwater.tabix-index',
    'moonwater.vcf-concat',
  ],
  theorems: [
    {
      name: 'virtualOffset_roundtrip',
      summary: 'For any u < 65536, unpacking packVirtualOffset c u recovers (c, u) losslessly.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'virtualOffset_order_lex',
      summary: 'For u1, u2 < 65536, packVirtualOffset c1 u1 < packVirtualOffset c2 u2 iff c1 < c2 or (c1 = c2 and u1 < u2).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'levelOffset_disjoint',
      summary: 'Distinct binning levels l1 < l2 occupy strictly disjoint bin-ID ranges (levelOffset l1 + x < levelOffset l2 for x < 2^(3*l1)).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'reg2bin_covers_interval',
      summary: 'Every coordinate x in [beg, end) bounded by 2^(minShift + 3*depth) maps to the same bin at reg2binLevel as beg.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'reg2bins_overlap_sound',
      summary: 'If alignment [alBeg, alEnd) and query [qBeg, qEnd) share any coordinate x, then reg2bin alBeg alEnd lies in InReg2Bins qBeg qEnd.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'linearIndex_window_covers',
      summary: 'Every 16 KiB linear-index window overlapped by alignment [alBeg, alEnd) lies in [alBeg / 16384, (alEnd - 1) / 16384].',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'bamCat_records_assoc',
      summary: 'Multi-batch BAM concatenation is strictly associative across arbitrary sequential batch groupings.',
      axioms: ['propext'],
    },
    {
      name: 'faiOffset_strict_mono',
      summary: 'SAMtools .fai byte-offset arithmetic offset + (pos / lineBases) * lineWidth + (pos % lineBases) is strictly monotone and injective whenever 0 < lineBases ≤ lineWidth.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'tabix_vcf_symbolic_end_valid',
      summary: 'Symbolic VCF INFO/END intervals with 1 ≤ POS ≤ END map to non-empty 0-based half-open [POS - 1, END) covering every 1-based base in [POS, END].',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'vcfConcat_monotonic_boundary',
      summary: 'Concatenating two non-decreasing VCF shards whose boundary satisfies ∀ x ∈ s1, ∀ y ∈ s2, x ≤ y preserves global non-decreasing order.',
      axioms: [],
    },
  ],
};

const PARALLEL_BGZF_MODULE: FormalModule = {
  id: 'ParallelBgzf',
  filename: 'ParallelBgzf.lean',
  repoPath: 'formal/lean/Moonwater/ParallelBgzf.lean',
  summary:
    'ADR-0017 Pillar 4 deterministic block-parallel BGZF compression and gzip decompression round-trip: positive-size block splitting preserves byte concatenation, ordered worker-batch reassembly matches single-threaded compression byte-for-byte (--threads N == --threads 1) including the 28-byte EOF marker, and compress-then-decompress recovers the original byte stream losslessly.',
  source: parallelBgzfSource,
  lineCount: countLines(parallelBgzfSource),
  tools: [
    'moonwater.bgzf-compress',
    'moonwater.gzip-decompress',
    'moonwater.bam-redact',
    'moonwater.bam-filter',
  ],
  theorems: [
    {
      name: 'splitBlocks_concat',
      summary: 'For any blockSize > 0 and byte stream data, (splitBlocks blockSize hpos data).flatten = data.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'compressParallel_eq_compressSerial',
      summary: 'For every deterministic block encoder enc and worker batch partition, compressParallel enc workerBatches = compressSerial enc workerBatches.flatten.',
      axioms: ['propext'],
    },
    {
      name: 'bgzfFrame_deterministic',
      summary: 'Appending the canonical 28-byte SAMv1 §4.1 BGZF EOF marker preserves exact parallel-vs-serial determinism.',
      axioms: ['propext'],
    },
    {
      name: 'bgzfBlocks_roundtrip',
      summary: 'Under any invertible per-block codec (dec (enc b) = b), decoding the encoded blocks recovers blocks.flatten losslessly.',
      axioms: [],
    },
    {
      name: 'decompress_compress_roundtrip',
      summary: 'End-to-end BGZF/gzip compress-then-decompress recovers the exact original byte stream for any positive block size.',
      axioms: ['propext', 'Quot.sound'],
    },
  ],
};

const SEQUENCE_TRANSFORMS_MODULE: FormalModule = {
  id: 'SequenceTransforms',
  filename: 'SequenceTransforms.lean',
  repoPath: 'formal/lean/Moonwater/SequenceTransforms.lean',
  summary:
    'Exact algebraic invariants for record-level transforms: full 16-symbol IUPAC DNA reverse-complement is a length-preserving involution (seq-revcomp), pure record filtering is idempotent and chunk-commuting (seq-filter, vcf-filter), bijective contig renaming is count-preserving and lossless (chrom-rename), Mott trimming achieves global maximum prefix score with smallest-cut tie-breaking (seq-trim), multi-byte magic sniffing is offset-0 strict and mutually exclusive (seq-detect), paired-end ID matching is exact (fastq-pair-check), and redaction masking satisfies length preservation, idempotence, and header non-interference (redact).',
  source: sequenceTransformsSource,
  lineCount: countLines(sequenceTransformsSource),
  tools: [
    'moonwater.seq-revcomp',
    'moonwater.seq-filter',
    'moonwater.vcf-filter',
    'moonwater.chrom-rename',
    'moonwater.seq-trim',
    'moonwater.seq-detect',
    'moonwater.fastq-pair-check',
    'moonwater.redact',
  ],
  theorems: [
    {
      name: 'complementBase_involutive',
      summary: 'For every symbol b in the 16-symbol IUPAC DNA alphabet, complementBase (complementBase b) = b.',
      axioms: [],
    },
    {
      name: 'revcomp_length',
      summary: 'Reverse-complement preserves exact sequence length: (revcomp s).length = s.length.',
      axioms: ['propext'],
    },
    {
      name: 'revcomp_involutive',
      summary: 'Reverse-complement is an exact involution: revcomp (revcomp s) = s.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'filter_append',
      summary: 'Record filtering commutes with concatenation: (xs ++ ys).filter p = xs.filter p ++ ys.filter p.',
      axioms: ['propext'],
    },
    {
      name: 'filter_idempotent',
      summary: 'Pure record filtering is idempotent: (xs.filter p).filter p = xs.filter p.',
      axioms: ['propext'],
    },
    {
      name: 'rename_preserves_length',
      summary: 'Applying a contig rename map preserves exact record count: (xs.map f).length = xs.length.',
      axioms: ['propext'],
    },
    {
      name: 'rename_bijective_roundtrip',
      summary: 'Under any bijective contig rename (g (f x) = x), renaming then applying the inverse recovers every record identically.',
      axioms: ['propext'],
    },
    {
      name: 'seqTrim_mott_bounds',
      summary: 'Mott quality trimming (mottScan) selects a cut index ≤ deltas.length achieving a non-negative global maximum prefix sum sumInt (deltas.take cut), strictly beating every smaller cut.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'seqDetect_classify_exclusive',
      summary: 'Multi-byte format detection classifies gzip/bzip2/zstd/xz strictly at offset 0, skips leading LF/CR before FASTA/FASTQ/Empty, rejects offset-1 compressed magic, and keeps compressed opening bytes disjoint from FASTA/FASTQ/Empty.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'fastqPairCheck_iff_eq',
      summary: 'Paired-end FASTQ ID concordance returns true iff R1 and R2 have equal lengths and matching IDs at every index.',
      axioms: ['propext'],
    },
    {
      name: 'redact_mask_length_and_idempotent',
      summary: 'Constant-mask replacement preserves length and is idempotent; record-level redaction satisfies header non-interference (zero PHI-header leakage) and preserves sequence and quality lengths.',
      axioms: ['propext'],
    },
  ],
};

const CODEC_AND_METRICS_MODULE: FormalModule = {
  id: 'CodecAndMetrics',
  filename: 'CodecAndMetrics.lean',
  repoPath: 'formal/lean/Moonwater/CodecAndMetrics.lean',
  summary:
    'Exact algebraic invariants for concordance metrics, binary BCFv2.2 codecs, neural layers, VCF extraction, time slicing, long-read N50/N90, and phase-block NG50: VCF concordance F1/precision/recall bounds (vcf-concordance), diploid genotype symmetry, LOH partition & count monotonicity (allele-concordance), concrete BCFv2.2 §6.3.3 GT bit-packing stream round-trips & INT8 sentinel non-collision (vcf-to-bcf, bcf-to-vcf), MLP affine dimensions, ReLU non-negativity & logit-shift argmax invariance (mlp-infer), VCF→TSV shape (vcf-query), half-open time-slice idempotency, shift invariance & adjacent partition (bam-time-slice), N50/N90 ordering & adaptive-sampling base conservation (bam-longread-qc), and NG50 ≤ N50 dominance & span monotonicity (vcf-phase-stats).',
  source: codecAndMetricsSource,
  lineCount: countLines(codecAndMetricsSource),
  tools: [
    'moonwater.vcf-concordance',
    'moonwater.allele-concordance',
    'moonwater.vcf-to-bcf',
    'moonwater.bcf-to-vcf',
    'moonwater.mlp-infer',
    'moonwater.vcf-query',
    'moonwater.bam-time-slice',
    'moonwater.bam-longread-qc',
    'moonwater.vcf-phase-stats',
    'moonwater.mod-pileup-to-features',
    'moonwater.bam-bin-counts',
    'moonwater.linear-infer',
  ],
  theorems: [
    {
      name: 'vcfConcordance_f1_bounds',
      summary: 'Exact integer F1/precision/recall bounds: 2 * TP ≤ 2 * TP + FP + FN, equality ↔ (FP = 0 ∧ FN = 0), TP ≤ TP + FP, and TP ≤ TP + FN.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'alleleConcordance_loh_partition',
      summary: 'Every exact match is LOH-compatible, LOH-compatible = ¬oppositeHom at every site, and across any site list exactCount ≤ lohCompatibleCount and lohCompatibleCount + oppositeHomCount = sites.length.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'alleleConcordance_symm',
      summary: 'Swapping sampleA and sampleB preserves isExactMatch, isLohCompatible, and isOppositeHom identically.',
      axioms: ['propext'],
    },
    {
      name: 'vcf_bcf_stream_roundtrip',
      summary: 'Concrete BCFv2.2 §6.3.3 GT bit-packing encode→decode recovers every allele stream identically and keeps alleles < 63 strictly below INT8 sentinels (0x80/0x81).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'bcf_vcf_stream_roundtrip',
      summary: 'Concrete BCFv2.2 §6.3.3 GT bit-packing decode→encode recovers every packed GT code stream identically.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'mlp_relu_nonneg',
      summary: 'ReLU activation is everywhere non-negative: 0 ≤ reluInt x.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mlp_affine_length',
      summary: 'Affine layer output dimension equals min weights.length bias.length.',
      axioms: ['propext'],
    },
    {
      name: 'mlp_reluLayer_nonneg',
      summary: 'Every output activation emitted by an affine + ReLU layer is non-negative (0 ≤ y).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mlp_argmax_shift_invariant',
      summary: 'Shifting every logit by any integer constant leaves first-index argmaxIdx unchanged, and the winning index attains the global maximum while strictly beating every earlier index.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'vcfQuery_long_row_count',
      summary: 'Long-mode VCF→TSV extraction emits exactly variants.length * samples.length data rows.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'vcfQuery_wide_column_count',
      summary: 'Wide-mode VCF→TSV extraction emits exactly (# site/INFO columns) + (# FORMAT columns) * sampleCount columns.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'timeSlice_window_idempotent',
      summary: 'Slicing a timestamped BAM stream twice with identical half-open [lo, hi) bounds is idempotent.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'timeSlice_elapsed_shift_equiv',
      summary: 'Translating both runStart and read timestamp by any fixed UTC offset delta leaves elapsed-window membership invariant.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'timeSlice_adjacent_partition',
      summary: 'Splitting [a, c) at any b (a ≤ b ≤ c) partitions timestamped reads disjointly and without gaps: |[a, b)| + |[b, c)| = |[a, c)|.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'longreadQc_n50_n90_order',
      summary: 'For any non-empty descending list of positive read lengths, both N50 and N90 exist, belong to the input list, and satisfy N90 ≤ N50.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'longreadQc_adaptive_partition',
      summary: 'Partitioning mapped QC-pass reads into onTarget and offTarget sets preserves exact total base yield.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'vcfPhaseStats_ng50_le_n50',
      summary: 'When total phased span ≤ genomeLen, defined NG50 implies defined N50 with NG50 ≤ N50 (both drawn from spans), and shortfall below ceil(genomeLen / 2) returns none.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'vcfPhaseStats_blockSpan_nonneg_and_mono',
      summary: 'Extending a phase block [minPos, maxPos] with a new variant at p never shrinks its span.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'modPileupToFeatures_weighted_assoc',
      summary: 'Coverage-weighted (n_mod, n_valid) integer summation across mod-pileup-merge batches is strictly associative.',
      axioms: ['propext'],
    },
    {
      name: 'modPileupToFeatures_observed_mono',
      summary: 'Tightening minValidCoverage (m1 ≤ m2) monotonically shrinks or preserves the observed probe mask.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'bamBinCounts_midpoint_in_bounds',
      summary: 'Clamping any proper-pair fragment midpoint rawMid to [0, contigLen - 1] keeps the coordinate strictly inside [0, contigLen).',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'bamBinCounts_short_long_disjoint_bound',
      summary: 'When shortHi < longLo, short and long cfDNA fragment intervals are disjoint so shortCount + longCount ≤ totalCount.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'linearInfer_masked_dot_zero_unobserved',
      summary: 'When every feature has observed = false, maskedDot evaluates to 0 identically regardless of weights or placeholder values.',
      axioms: ['propext'],
    },
    {
      name: 'linearInfer_abstention_mono',
      summary: 'Raising minObservedFeatures (m1 ≤ m2) never turns an abstaining sample into a non-abstaining call.',
      axioms: ['propext', 'Quot.sound'],
    },
  ],
};

const EXTERNAL_SORT_MERGE_MODULE: FormalModule = {
  id: 'ExternalSortMerge',
  filename: 'ExternalSortMerge.lean',
  repoPath: 'formal/lean/Moonwater/ExternalSortMerge.lean',
  summary:
    'Deterministic k-way BAM merge and bounded-spill external merge-sort (ADR-0038): adjacent monotonicity equivalence, SAMv1 §1.3 unplaced-after-mapped ordering, stable two-way & k-way merge sortedness/permutation/associativity, multi-pass fan-in equivalence, and spill-budget / fan-in / thread invariance.',
  source: externalSortMergeSource,
  lineCount: countLines(externalSortMergeSource),
  tools: ['moonwater.bam-merge', 'moonwater.bam-sort'],
  theorems: [
    {
      name: 'isSorted_iff_Sorted',
      summary: 'Streaming adjacent-pair monotonicity check (prev_key ≤ curr_key) is equivalent to global Sorted.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'bamCoord_unplaced_after',
      summary: 'SAMv1 §1.3 coordinate preorder places unplaced unmapped records (refId = none) strictly after all placed records.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'mergeTwo_perm',
      summary: 'Two-way merge conserves exact multiset multiplicity (List.Perm (mergeTwo le xs ys) (xs ++ ys)).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mergeTwo_sorted',
      summary: 'Two-way merge of two sorted lists under any TotalPreorder outputs a globally Sorted list.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'mergeTwo_assoc',
      summary: 'Stable two-way merge is strictly associative under any TotalPreorder.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'kwayMerge_sorted',
      summary: 'k-way merge of individually sorted shards outputs a globally Sorted list.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'kwayMerge_perm',
      summary: 'k-way merge preserves exact record multiplicity across all shards (List.Perm (kwayMerge ord shards) shards.flatten).',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'kwayMerge_stable',
      summary: 'k-way merge preserves exact (shard_index, in_shard_ordinal) stability within equal-key classes.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'multiPassMerge_eq_kwayMerge',
      summary: 'Contiguous-group multi-pass merge with any fan-in F ≥ 2 is propositionally equal to single-pass kwayMerge.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'externalSort_correct',
      summary: 'External merge-sort over any contiguous run partition and stable run sorter yields a sorted stable permutation.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'externalSort_spill_fanin_eq',
      summary: 'Spill-budget, fan-in, and 1T == NT invariance: any two contiguous run partitions and fan-ins F₁, F₂ ≥ 2 produce propositionally equal output lists.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
  ],
};

const TREE_INFERENCE_MODULE: FormalModule = {
  id: 'TreeInference',
  filename: 'TreeInference.lean',
  repoPath: 'formal/lean/Moonwater/TreeInference.lean',
  summary:
    'Frozen axis-aligned decision-tree ensemble inference (ADR-0039): exact x = threshold le/lt boundary semantics, topological acyclicity termination and bounds safety, default_left missing-value routing, unreferenced-feature invariance, and 5-gate abstention monotonicity.',
  source: treeInferenceSource,
  lineCount: countLines(treeInferenceSource),
  tools: ['moonwater.tree-infer'],
  theorems: [
    {
      name: 'splitOp_boundary_eq',
      summary: 'Exact x = threshold predicate semantics: le routes left, lt routes right.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'topo_traverse_reaches_leaf',
      summary: 'Every TopoWellFormed node array (u < left < n, u < right < n) reaches an in-bounds leaf in < n steps.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'traverseFuel_sufficient_eq',
      summary: 'Traversal output is invariant once step fuel ≥ nodes.size - u.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'missing_feature_routes_default',
      summary: 'Unobserved features deterministically follow defaultLeft and increment missingSplitsTraversed.',
      axioms: ['propext'],
    },
    {
      name: 'traverseTree_unreferenced_feature_invariant',
      summary: 'Single-tree leaf index and counters are invariant to modifying any feature unreferenced by the tree.',
      axioms: [],
    },
    {
      name: 'ensemble_eval_terminates_in_bounds',
      summary: 'Whole-ensemble evaluation terminates with in-bounds leaves and missingSplits ≤ totalSplits ≤ n_trees * n_nodes.',
      axioms: ['propext', 'Quot.sound'],
    },
    {
      name: 'ensemble_unreferenced_feature_invariant',
      summary: 'Whole-ensemble output is propositionally identical when modifying any feature outside referenced split features.',
      axioms: [],
    },
    {
      name: 'abstention_monotone',
      summary: 'Tightening any of the 5 abstention thresholds (minObservedFeatures, minObservedFraction, maxMissingSplitsFraction, minTopProbability, minTopMargin) preserves abstain = true.',
      axioms: ['propext', 'Classical.choice', 'Quot.sound'],
    },
    {
      name: 'abstention_all_missing_triggers',
      summary: 'Zero-coverage null control: 0 observed features with positive minObservedFraction always triggers abstain = true.',
      axioms: ['propext'],
    },
  ],
};

const VERIFY_AXIOMS_MODULE: FormalModule = {
  id: 'VerifyAxioms',
  filename: 'VerifyAxioms.lean',
  repoPath: 'formal/lean/Moonwater/VerifyAxioms.lean',
  summary:
    'Axiom audit module importing all eleven formal proof libraries and printing #print axioms for all 123 headline theorems across all 58 catalog tools to enforce zero sorryAx and zero custom axioms in CI.',
  source: verifyAxiomsSource,
  lineCount: countLines(verifyAxiomsSource),
  tools: [
    'moonwater.vcf-normalize',
    'moonwater.bed-merge',
    'moonwater.bed-complement',
    'moonwater.bed-slop',
    'moonwater.bed-intersect',
    'moonwater.vcf-bed-intersect',
    'moonwater.bed-stats',
    'moonwater.bed-windows',
    'moonwater.gff-to-bed',
    'moonwater.bed-map',
    'moonwater.bed-nuc',
    'moonwater.bed-liftover',
    'moonwater.bed-sample',
    'moonwater.bed-subtract',
    'moonwater.seq-stats',
    'moonwater.seq-qual',
    'moonwater.seq-kmer',
    'moonwater.vcf-stats',
    'moonwater.bam-stats',
    'moonwater.bam-depth',
    'moonwater.gff-stats',
    'moonwater.bam-allele-counts',
    'moonwater.bam-umi-stats',
    'moonwater.bam-chimeric',
    'moonwater.bam-mod-pileup',
    'moonwater.mod-pileup-merge',
    'moonwater.bgzf-compress',
    'moonwater.gzip-decompress',
    'moonwater.bam-redact',
    'moonwater.bam-filter',
    'moonwater.bam-index',
    'moonwater.bam-cat',
    'moonwater.bam-merge',
    'moonwater.bam-sort',
    'moonwater.fasta-index',
    'moonwater.tabix-index',
    'moonwater.vcf-concat',
    'moonwater.seq-revcomp',
    'moonwater.seq-filter',
    'moonwater.vcf-filter',
    'moonwater.chrom-rename',
    'moonwater.seq-trim',
    'moonwater.seq-detect',
    'moonwater.fastq-pair-check',
    'moonwater.redact',
    'moonwater.vcf-concordance',
    'moonwater.allele-concordance',
    'moonwater.vcf-to-bcf',
    'moonwater.bcf-to-vcf',
    'moonwater.mlp-infer',
    'moonwater.vcf-query',
    'moonwater.bam-time-slice',
    'moonwater.bam-longread-qc',
    'moonwater.vcf-phase-stats',
    'moonwater.mod-pileup-to-features',
    'moonwater.bam-bin-counts',
    'moonwater.linear-infer',
    'moonwater.tree-infer',
  ],
  theorems: [],
};

export const FORMAL_MODULES: readonly FormalModule[] = [
  VCF_NORMALIZE_MODULE,
  INTERVAL_ALGEBRA_MODULE,
  PARALLEL_MONOID_MODULE,
  RECIPE_DAG_MODULE,
  MOD_PILEUP_MONOID_MODULE,
  GENOMIC_INDEX_MODULE,
  PARALLEL_BGZF_MODULE,
  SEQUENCE_TRANSFORMS_MODULE,
  CODEC_AND_METRICS_MODULE,
  EXTERNAL_SORT_MERGE_MODULE,
  TREE_INFERENCE_MODULE,
  VERIFY_AXIOMS_MODULE,
];

function selectTheorems(module: FormalModule, names: readonly string[]): readonly FormalTheorem[] {
  const wanted = new Set(names);
  return module.theorems.filter((theorem) => wanted.has(theorem.name));
}

const TOOL_FORMAL_PROOFS: Readonly<Record<string, ToolFormalProof>> = {
  'moonwater.vcf-normalize': {
    module: VCF_NORMALIZE_MODULE,
    theorems: selectTheorems(VCF_NORMALIZE_MODULE, [
      'normalize_preserves_ref',
      'normalize_preserves_haplotype',
      'normalize_parsimonious',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-merge': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'mergeSorted_canonical',
      'mem_mergeSorted',
      'mergeSorted_idempotent',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-complement': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'complementSorted_canonical',
      'mem_complementSorted',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-slop': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'slopInterval_bounds',
      'slopInterval_contains',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-intersect': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'mem_intervalIntersect',
      'intervalIntersect_comm',
      'intervalIntersect_idem',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-bed-intersect': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'mem_intervalIntersect',
      'intervalIntersect_comm',
      'intervalIntersect_idem',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-stats': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'totalLen_mergeSorted_le',
      'totalLen_mergeSorted_canonical',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-windows': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'mem_tileWindows',
      'tileWindows_nonOverlapping',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.gff-to-bed': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, ['gff_bed_bijection']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.seq-stats': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'combine_empty_left',
      'combine_empty_right',
      'combine_assoc',
      'combine_comm',
      'reduceSerial_append',
      'reduceChunked_eq_reduceSerial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.seq-qual': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'natMap_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.seq-kmer': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'natMap_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-stats': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'countVec_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-stats': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'countVec_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-depth': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'natMap_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.gff-stats': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'gffStats_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.mod-pileup-merge': {
    module: MOD_PILEUP_MONOID_MODULE,
    theorems: selectTheorems(MOD_PILEUP_MONOID_MODULE, [
      'merge_empty_left',
      'merge_empty_right',
      'merge_assoc',
      'merge_comm',
      'merge_validCov_add',
      'mergeBatches_append',
      'mergeChunked_eq_mergeBatches',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bgzf-compress': {
    module: PARALLEL_BGZF_MODULE,
    theorems: selectTheorems(PARALLEL_BGZF_MODULE, [
      'splitBlocks_concat',
      'compressParallel_eq_compressSerial',
      'bgzfFrame_deterministic',
      'bgzfBlocks_roundtrip',
      'decompress_compress_roundtrip',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.gzip-decompress': {
    module: PARALLEL_BGZF_MODULE,
    theorems: selectTheorems(PARALLEL_BGZF_MODULE, [
      'bgzfBlocks_roundtrip',
      'decompress_compress_roundtrip',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-redact': {
    module: PARALLEL_BGZF_MODULE,
    theorems: selectTheorems(PARALLEL_BGZF_MODULE, [
      'splitBlocks_concat',
      'compressParallel_eq_compressSerial',
      'bgzfFrame_deterministic',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-filter': {
    module: GENOMIC_INDEX_MODULE,
    theorems: selectTheorems(GENOMIC_INDEX_MODULE, [
      'virtualOffset_roundtrip',
      'virtualOffset_order_lex',
      'levelOffset_disjoint',
      'reg2bin_covers_interval',
      'reg2bins_overlap_sound',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-index': {
    module: GENOMIC_INDEX_MODULE,
    theorems: selectTheorems(GENOMIC_INDEX_MODULE, [
      'virtualOffset_roundtrip',
      'virtualOffset_order_lex',
      'levelOffset_disjoint',
      'reg2bin_covers_interval',
      'reg2bins_overlap_sound',
      'linearIndex_window_covers',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-cat': {
    module: GENOMIC_INDEX_MODULE,
    theorems: selectTheorems(GENOMIC_INDEX_MODULE, ['bamCat_records_assoc']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.seq-revcomp': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, [
      'complementBase_involutive',
      'revcomp_length',
      'revcomp_involutive',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.seq-filter': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, [
      'filter_append',
      'filter_idempotent',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-filter': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, [
      'filter_append',
      'filter_idempotent',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.chrom-rename': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, [
      'rename_preserves_length',
      'rename_bijective_roundtrip',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-map': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'bedMap_sum_append',
      'bedMap_agg_bounds',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-nuc': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, ['bedNuc_base_conservation']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-liftover': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'liftover_revCoord_involutive',
      'liftover_minMatch_mono',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-sample': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, ['bedSample_reservoir_invariants']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-allele-counts': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'pairCountMap_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-umi-stats': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'pairCountMap_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-chimeric': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'pairCountMap_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-mod-pileup': {
    module: PARALLEL_MONOID_MODULE,
    theorems: selectTheorems(PARALLEL_MONOID_MODULE, [
      'reduceChunkedGen_eq_reduceSerialGen',
      'pairCountMap_chunked_eq_serial',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.seq-trim': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, ['seqTrim_mott_bounds']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.seq-detect': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, ['seqDetect_classify_exclusive']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.fastq-pair-check': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, ['fastqPairCheck_iff_eq']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.redact': {
    module: SEQUENCE_TRANSFORMS_MODULE,
    theorems: selectTheorems(SEQUENCE_TRANSFORMS_MODULE, ['redact_mask_length_and_idempotent']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-concordance': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, ['vcfConcordance_f1_bounds']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.allele-concordance': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'alleleConcordance_loh_partition',
      'alleleConcordance_symm',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-to-bcf': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'vcf_bcf_stream_roundtrip',
      'bcf_vcf_stream_roundtrip',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bcf-to-vcf': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'bcf_vcf_stream_roundtrip',
      'vcf_bcf_stream_roundtrip',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.mlp-infer': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'mlp_relu_nonneg',
      'mlp_affine_length',
      'mlp_reluLayer_nonneg',
      'mlp_argmax_shift_invariant',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bed-subtract': {
    module: INTERVAL_ALGEBRA_MODULE,
    theorems: selectTheorems(INTERVAL_ALGEBRA_MODULE, [
      'subtractSorted_canonical',
      'mem_subtractSorted',
      'subtract_minOverlap_mono',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.fasta-index': {
    module: GENOMIC_INDEX_MODULE,
    theorems: selectTheorems(GENOMIC_INDEX_MODULE, ['faiOffset_strict_mono']),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.tabix-index': {
    module: GENOMIC_INDEX_MODULE,
    theorems: selectTheorems(GENOMIC_INDEX_MODULE, [
      'virtualOffset_roundtrip',
      'virtualOffset_order_lex',
      'reg2bin_covers_interval',
      'reg2bins_overlap_sound',
      'linearIndex_window_covers',
      'tabix_vcf_symbolic_end_valid',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-concat': {
    module: GENOMIC_INDEX_MODULE,
    theorems: selectTheorems(GENOMIC_INDEX_MODULE, [
      'bamCat_records_assoc',
      'vcfConcat_monotonic_boundary',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-query': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'vcfQuery_long_row_count',
      'vcfQuery_wide_column_count',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-time-slice': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'timeSlice_window_idempotent',
      'timeSlice_elapsed_shift_equiv',
      'timeSlice_adjacent_partition',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-longread-qc': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'longreadQc_n50_n90_order',
      'longreadQc_adaptive_partition',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.vcf-phase-stats': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'vcfPhaseStats_ng50_le_n50',
      'vcfPhaseStats_blockSpan_nonneg_and_mono',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.mod-pileup-to-features': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'modPileupToFeatures_weighted_assoc',
      'modPileupToFeatures_observed_mono',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-bin-counts': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'bamBinCounts_midpoint_in_bounds',
      'bamBinCounts_short_long_disjoint_bound',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.linear-infer': {
    module: CODEC_AND_METRICS_MODULE,
    theorems: selectTheorems(CODEC_AND_METRICS_MODULE, [
      'linearInfer_masked_dot_zero_unobserved',
      'linearInfer_abstention_mono',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-merge': {
    module: EXTERNAL_SORT_MERGE_MODULE,
    theorems: selectTheorems(EXTERNAL_SORT_MERGE_MODULE, [
      'isSorted_iff_Sorted',
      'bamCoord_unplaced_after',
      'kwayMerge_sorted',
      'kwayMerge_perm',
      'kwayMerge_stable',
      'multiPassMerge_eq_kwayMerge',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.bam-sort': {
    module: EXTERNAL_SORT_MERGE_MODULE,
    theorems: selectTheorems(EXTERNAL_SORT_MERGE_MODULE, [
      'bamCoord_unplaced_after',
      'externalSort_correct',
      'externalSort_spill_fanin_eq',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
  'moonwater.tree-infer': {
    module: TREE_INFERENCE_MODULE,
    theorems: selectTheorems(TREE_INFERENCE_MODULE, [
      'splitOp_boundary_eq',
      'topo_traverse_reaches_leaf',
      'missing_feature_routes_default',
      'ensemble_eval_terminates_in_bounds',
      'ensemble_unreferenced_feature_invariant',
      'abstention_monotone',
      'abstention_all_missing_triggers',
    ]),
    toolchain: LEAN_TOOLCHAIN,
  },
};

export function formalProofForTool(toolId: string): ToolFormalProof | undefined {
  return TOOL_FORMAL_PROOFS[toolId];
}

import intervalAlgebraSource from '../../../formal/lean/Moonwater/IntervalAlgebra.lean?raw';
import parallelMonoidSource from '../../../formal/lean/Moonwater/ParallelMonoid.lean?raw';
import recipeDagSource from '../../../formal/lean/Moonwater/RecipeDag.lean?raw';
import vcfNormalizeSource from '../../../formal/lean/Moonwater/VcfNormalize.lean?raw';
import verifyAxiomsSource from '../../../formal/lean/Moonwater/VerifyAxioms.lean?raw';
import leanToolchainRaw from '../../../formal/lean/lean-toolchain?raw';

export type FormalTheorem = {
  readonly name: string;
  readonly summary: string;
  readonly axioms: readonly string[];
};

export type FormalModuleId = 'VcfNormalize' | 'IntervalAlgebra' | 'ParallelMonoid' | 'RecipeDag' | 'VerifyAxioms';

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
    'Half-open 0-based genomic interval algebra: sweep-line merge canonicity, point membership, and idempotency; sweep-line complement canonicity and set-difference; clamped slop bounds and containment.',
  source: intervalAlgebraSource,
  lineCount: countLines(intervalAlgebraSource),
  tools: ['moonwater.bed-merge', 'moonwater.bed-complement', 'moonwater.bed-slop'],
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
  ],
};

const PARALLEL_MONOID_MODULE: FormalModule = {
  id: 'ParallelMonoid',
  filename: 'ParallelMonoid.lean',
  repoPath: 'formal/lean/Moonwater/ParallelMonoid.lean',
  summary:
    'ADR-0006 deterministic parallel reduction: SeqStatsAcc forms a commutative monoid, so any chunking or worker partition (--threads N) yields the exact same accumulator as single-threaded execution (--threads 1).',
  source: parallelMonoidSource,
  lineCount: countLines(parallelMonoidSource),
  tools: ['moonwater.seq-stats'],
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

const VERIFY_AXIOMS_MODULE: FormalModule = {
  id: 'VerifyAxioms',
  filename: 'VerifyAxioms.lean',
  repoPath: 'formal/lean/Moonwater/VerifyAxioms.lean',
  summary:
    'Axiom audit module importing all formal proof libraries and printing #print axioms for all 24 headline theorems to enforce zero sorryAx and zero custom axioms in CI.',
  source: verifyAxiomsSource,
  lineCount: countLines(verifyAxiomsSource),
  tools: [
    'moonwater.vcf-normalize',
    'moonwater.bed-merge',
    'moonwater.bed-complement',
    'moonwater.bed-slop',
    'moonwater.seq-stats',
    'moonwater.vcf-bed-intersect',
    'moonwater.bed-intersect',
  ],
  theorems: [],
};

export const FORMAL_MODULES: readonly FormalModule[] = [
  VCF_NORMALIZE_MODULE,
  INTERVAL_ALGEBRA_MODULE,
  PARALLEL_MONOID_MODULE,
  RECIPE_DAG_MODULE,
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
};

export function formalProofForTool(toolId: string): ToolFormalProof | undefined {
  return TOOL_FORMAL_PROOFS[toolId];
}

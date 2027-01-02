import type { BadgeKind } from '../components/design.tsx';

export type RoadmapHorizonTrack = {
  readonly id: string;
  readonly eyebrow: string;
  readonly release: string;
  readonly statusLabel: string;
  readonly statusKind: BadgeKind;
  readonly title: string;
  readonly summary: string;
  readonly sprawlPolicy: string;
  readonly highlights: readonly string[];
  readonly exitCriterion: string;
  readonly anchor: string;
  readonly trackerHref?: string;
};

export type UsableTodayWedge = {
  readonly id: string;
  readonly title: string;
  readonly audience: string;
  readonly description: string;
  readonly primaryHref: string;
  readonly primaryLabel: string;
  readonly secondaryHref?: string;
  readonly secondaryLabel?: string;
};

export type GraduationTrackMeta = {
  readonly tier: 'Tier A' | 'Tier B';
  readonly adrId: string;
  readonly adrSlug: string;
  readonly targetRelease: string;
  readonly remainingGate: string;
};

export const ROADMAP_HORIZONS: readonly RoadmapHorizonTrack[] = [
  {
    id: 'goal-1-real-scale-evidence',
    eyebrow: 'Goal 1 · Milestone 1',
    release: 'Goal 1',
    statusLabel: 'Complete',
    statusKind: 'pass',
    title: 'Evidence-Grade Performance at Real Scale',
    summary:
      'Large-input (≥ 100 MiB) 1T and auto/NT benchmarks against live samtools, bcftools, bedtools, seqkit, bgzip, and gzip, plus per-stage wall-clock breakdowns with losses reported plainly.',
    sprawlPolicy: '0 new microtools — measurement before optimization',
    highlights: [
      'Large-input preset (`v1.7.0-large.md`) and BYO multi-GB runner with peak RSS and full machine/toolchain/git provenance',
      'Per-stage 1T timing breakdown (`v1.7.0-per-stage-breakdown.md`), BAM thread scaling, and ADR-0028 host profiling policy',
    ],
    exitCriterion:
      'Every 1.0.0 tool with a reference baseline has a published large-input 1T/NT benchmark and a per-stage breakdown, losses included.',
    anchor: '#goal-1-evidence-grade-performance-at-real-scale',
    trackerHref: 'https://github.com/gmAnthony/Moonwater/milestone/1',
  },
  {
    id: 'goal-2-specialized-speed',
    eyebrow: 'Goal 2 · Milestone 2',
    release: 'Goal 2',
    statusLabel: 'Complete',
    statusKind: 'pass',
    title: 'Specialization-Driven Speed Within the Constitution',
    summary:
      'Byte-identical fast paths across parsers, BCF formatting, and browser WASM receipt hashing — faster pre-flight QC on laptops, 1-vCPU runners, and in the browser, with the same bytes out.',
    sprawlPolicy: '0 new crates · 0 unsafe core · byte-identical outputs and receipts',
    highlights: [
      'SWAR/zero-copy scanning across vcfio/seqio/bedio/gffio, 1.58× faster byte-identical bcf-to-vcf, and ADR-0029 frozen default BGZF level 6 with fast opt-in levels',
      'WASM opt-level=3 across all catalog modules plus embedded 2.82 KiB zero-import moonwater-sha256-wasm helper (ADR-0030)',
    ],
    exitCriterion:
      'Fast paths merged only with before/after Goal 1 measurements, byte-identical outputs and ADR-0008 receipts, and zero new external crates.',
    anchor: '#goal-2-specialization-driven-speed-within-the-constitution',
    trackerHref: 'https://github.com/gmAnthony/Moonwater/milestone/2',
  },
  {
    id: 'goal-3-fused-execution',
    eyebrow: 'Goal 3 · Milestone 3',
    release: 'Goal 3',
    statusLabel: 'Complete',
    statusKind: 'pass',
    title: 'Fused Multi-Tool Execution',
    summary:
      'Default-on Phase E fusion in `moonwater compile-recipe` (ADR-0025) decodes each BAM/VCF/FASTQ block once across native, WASI, and browser streaming recipes under a single provenance receipt.',
    sprawlPolicy: 'Compiled-recipe optimization only — CLI and WASM contracts unchanged',
    highlights: [
      'Fuses BamFanout, SeqFilterFanout, and VcfPipeline across native, wasm32-wasip1, and browser CompiledRecipeStream',
      'Beats equivalent samtools + bedtools + bcftools pipelines by 2.45×–14.89× on ≥ 100 MB workloads with bit-identical receipts',
    ],
    exitCriterion:
      'A curated multi-metric QC recipe beats the equivalent samtools + bedtools + bcftools pipeline on wall-clock time on a public corpus with identical outputs and receipts.',
    anchor: '#goal-3-fused-multi-tool-execution',
    trackerHref: 'https://github.com/gmAnthony/Moonwater/milestone/3',
  },
  {
    id: 'goal-4-full-catalog-verification',
    eyebrow: 'Goal 4 · Milestone 4',
    release: 'Goal 4',
    statusLabel: 'Complete',
    statusKind: 'pass',
    title: 'Full-Catalog Verification and Continuous Evidence',
    summary:
      'Graduated bam-cat, bam-index, and bam-cat-and-index to 1.0.0 (44/44 baseline released), added scheduled live differential & fuzzing CI, 100% Lean 4 coverage, and real-browser Web Worker/OPFS benchmarks.',
    sprawlPolicy: '0 new microtools — verification, graduation & browser evidence',
    highlights: [
      'Independent Python oracles, live samtools differential/fuzz coverage, scheduled weekly differential CI, and >=100 MiB benchmarks for bam-cat & bam-index',
      'Equivariance and invariance checks (BGZF level, read-order/QNAME permutation, strand symmetry) plus automated Playwright Web Worker/OPFS benchmarks and receipt/BED/BAM speedups',
    ],
    exitCriterion:
      '44/44 baseline tools and 17/17 recipes released at 1.0.0, scheduled live differential CI green, and real-browser benchmarks published.',
    anchor: '#goal-4-full-catalog-verification-and-continuous-evidence',
    trackerHref: 'https://github.com/gmAnthony/Moonwater/milestone/4',
  },
  {
    id: 'goal-5-long-read-oncology-plumbing',
    eyebrow: 'Goal 5 · Milestone 5',
    release: 'Goal 5',
    statusLabel: 'Complete',
    statusKind: 'pass',
    title: 'Long-Read and Oncology Pipeline Plumbing Completeness',
    summary:
      'Eliminated remaining container glue seams across adaptive-sampling, cfDNA, and somatic/germline workflows in three ADR-gated waves — Wave A (ADR-0033), Wave B (ADR-0036), and Wave C (ADR-0038) all shipped.',
    sprawlPolicy: 'ADR-gated Tier A closed-form tools only · 0 new crates · 0 unsafe core',
    highlights: [
      'Waves A–C shipped: bed-subtract, fasta-index, tabix-index, vcf-concat, vcf-query, bam-time-slice, bam-longread-qc, vcf-phase-stats, bam-merge, and bounded-spill bam-sort with OPFS spill/merge',
      'Audited Nextflow/Snakemake/WDL drop-in workflow modules bracketing external Tier C callers plus Lean 4 proofs for external sort/merge',
    ],
    exitCriterion:
      'Waves A–C ship with exact reference differential parity, zero-import browser WASM, and audited drop-in workflow modules.',
    anchor: '#goal-5-long-read-and-oncology-pipeline-plumbing-completeness',
    trackerHref: 'https://github.com/gmAnthony/Moonwater/milestone/5',
  },
  {
    id: 'goal-6-edge-oncology-byow',
    eyebrow: 'Goal 6 · Milestone 6',
    release: 'Goal 6',
    statusLabel: 'Complete',
    statusKind: 'pass',
    title: 'Zero-Upload Edge Oncology Workbench and Additive BYOW Inference',
    summary:
      'Paired deterministic methylation probe projection (mod-pileup-to-features) and cfDNA binning (bam-bin-counts) with additive BYOW linear/logistic/NNLS (linear-infer) and frozen tree-ensemble inference (tree-infer) — zero clinical weights shipped.',
    sprawlPolicy: 'Strict scientificValidation: not-provided · zero shipped clinical weights',
    highlights: [
      'mod-pileup-to-features, bam-bin-counts, linear-infer, and tree-infer shipped alongside mlp-infer with abstention gates, BYOW exporters, and Lean 4 proofs',
      'Biological Null-Control Gauntlet (5/5), automated 0.5×/2.0× constant-sensitivity ledger (10/10 parameters), extended Phase E fusion, and OPFS workbench live progress',
    ],
    exitCriterion:
      'End-to-end local methylation projection, cfDNA binning, and multi-model BYOW inference run offline in browser WASM and native CLI under one ADR-0008 receipt.',
    anchor: '#goal-6-zero-upload-edge-oncology-workbench-and-additive-byow-inference',
    trackerHref: 'https://github.com/gmAnthony/Moonwater/milestone/6',
  },
] as const;

export const USABLE_TODAY_WEDGES: readonly UsableTodayWedge[] = [
  {
    id: 'preflight-qc',
    title: 'Zero-Upload Pre-Flight QC',
    audience: 'Clinic & Browser Edge',
    description:
      'Audit local .fastq.gz mate swaps, Phred drops, poly-G tails, and chr1 vs 1 contig mismatches in O(1) RAM before uploading multi-GB files.',
    primaryHref: '/recipes/moonwater.fastq-qc-bundle',
    primaryLabel: 'FASTQ QC Bundle',
    secondaryHref: '/tools/moonwater.fastq-pair-check',
    secondaryLabel: 'fastq-pair-check',
  },
  {
    id: 'phi-redaction',
    title: 'Local PHI Bug-Reproducer Redaction',
    audience: 'Privacy / Clinical Eng',
    description:
      'Scrub biological sequences, sample IDs, coordinates, and BAM @RG/@PG/@CO headers locally in Chrome with deterministic SplitMix64 seeds.',
    primaryHref: '/tools/moonwater.redact',
    primaryLabel: 'redact (FASTA/FQ/BED/VCF)',
    secondaryHref: '/tools/moonwater.bam-redact',
    secondaryLabel: 'bam-redact (BAM)',
  },
  {
    id: 'visual-composer',
    title: 'Visual Multi-Port DAG Composer',
    audience: 'Researchers & Agents',
    description:
      'Wire fan-out and multi-port recipes visually, inspect wave plans, run locally in Chrome WASM, and verify NIST SHA-256 provenance receipts.',
    primaryHref: '/recipes/composer',
    primaryLabel: 'Open Visual Composer',
    secondaryHref: '/recipes/moonwater.clinical-panel-bam-vcf-qc',
    secondaryLabel: 'Clinical Panel DAG',
  },
  {
    id: 'oncology-edge',
    title: 'Oncology & Nanopore Edge Pre-Flight',
    audience: 'LMIC & Translational Labs',
    description:
      'Inspect exon drop-out, FFPE strand bias, LOH-aware Tumor–Normal identity, chimeric SA:Z: fusions, and incremental methylation loops.',
    primaryHref: '/recipes/moonwater.somatic-panel-tumor-normal-qc',
    primaryLabel: 'Tumor–Normal Panel QC',
    secondaryHref: '/recipes/moonwater.nanopore-intraoperative-methylation-step',
    secondaryLabel: 'Intraop Methylation',
  },
] as const;

export const EXPERIMENTAL_TOOL_GRADUATION_META: Record<string, GraduationTrackMeta> = {
  'moonwater.bam-bin-counts': {
    tier: 'Tier A',
    adrId: 'ADR-0037',
    adrSlug: '0037-goal-6-edge-oncology-workbench-and-additive-byow',
    targetRelease: 'v1.9.0',
    remainingGate: 'Shallow-WGS/cfDNA cohort burn-in vs bedtools intersect + maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.bam-longread-qc': {
    tier: 'Tier A',
    adrId: 'ADR-0036',
    adrSlug: '0036-goal-5-wave-b-longread-and-phasing-qc',
    targetRelease: 'v1.9.0',
    remainingGate: 'Long-read & adaptive-sampling cohort burn-in + maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.bam-merge': {
    tier: 'Tier A',
    adrId: 'ADR-0038',
    adrSlug: '0038-goal-5-wave-c-bam-merge-and-bounded-spill-bam-sort',
    targetRelease: 'v1.9.0',
    remainingGate: 'Multi-shard coordinate & queryname BAM merge burn-in vs samtools merge + maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.bam-sort': {
    tier: 'Tier A',
    adrId: 'ADR-0038',
    adrSlug: '0038-goal-5-wave-c-bam-merge-and-bounded-spill-bam-sort',
    targetRelease: 'v1.9.0',
    remainingGate: 'Multi-GB native & OPFS spill-sort soak burn-in vs samtools sort + maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.bam-time-slice': {
    tier: 'Tier A',
    adrId: 'ADR-0036',
    adrSlug: '0036-goal-5-wave-b-longread-and-phasing-qc',
    targetRelease: 'v1.9.0',
    remainingGate: 'Real-time MinKNOW/Dorado st:Z: cohort burn-in + maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.bed-subtract': {
    tier: 'Tier A',
    adrId: 'ADR-0033',
    adrSlug: '0033-goal-5-wave-a-indexing-and-interval-vcf-glue',
    targetRelease: 'v1.9.0',
    remainingGate: 'Multi-cohort BED3+ differential burn-in vs bedtools subtract & maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.fasta-index': {
    tier: 'Tier A',
    adrId: 'ADR-0033',
    adrSlug: '0033-goal-5-wave-a-indexing-and-interval-vcf-glue',
    targetRelease: 'v1.9.0',
    remainingGate: 'Large reference FASTA .fai burn-in vs samtools faidx & maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.linear-infer': {
    tier: 'Tier B',
    adrId: 'ADR-0037',
    adrSlug: '0037-goal-6-edge-oncology-workbench-and-additive-byow',
    targetRelease: 'v1.9.0',
    remainingGate: 'BYOW masked linear/NNLS soak verification, null-control & sensitivity burn-in, and maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.mod-pileup-to-features': {
    tier: 'Tier A',
    adrId: 'ADR-0037',
    adrSlug: '0037-goal-6-edge-oncology-workbench-and-additive-byow',
    targetRelease: 'v1.9.0',
    remainingGate: 'Probe-array projection burn-in with bam-mod-pileup & mod-pileup-merge + maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.tabix-index': {
    tier: 'Tier A',
    adrId: 'ADR-0033',
    adrSlug: '0033-goal-5-wave-a-indexing-and-interval-vcf-glue',
    targetRelease: 'v1.9.0',
    remainingGate: 'Multi-cohort BGZF VCF/BED/GFF .tbi/.csi burn-in vs htslib tabix & maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.tree-infer': {
    tier: 'Tier B',
    adrId: 'ADR-0039',
    adrSlug: '0039-goal-6-phase-6-2-frozen-tree-inference',
    targetRelease: 'v1.9.0',
    remainingGate: 'BYOW frozen RF/GBDT soak verification, NC-05 null-control & sensitivity burn-in, and maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.vcf-concat': {
    tier: 'Tier A',
    adrId: 'ADR-0033',
    adrSlug: '0033-goal-5-wave-a-indexing-and-interval-vcf-glue',
    targetRelease: 'v1.9.0',
    remainingGate: 'Multi-shard variadic VCF burn-in vs bcftools concat & maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.vcf-phase-stats': {
    tier: 'Tier A',
    adrId: 'ADR-0036',
    adrSlug: '0036-goal-5-wave-b-longread-and-phasing-qc',
    targetRelease: 'v1.9.0',
    remainingGate: 'Multi-cohort phased VCF burn-in & maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
  'moonwater.vcf-query': {
    tier: 'Tier A',
    adrId: 'ADR-0033',
    adrSlug: '0033-goal-5-wave-a-indexing-and-interval-vcf-glue',
    targetRelease: 'v1.9.0',
    remainingGate: 'Multi-sample long/wide TSV burn-in vs bcftools query & maintainer 1.0.0 graduation ADR (Gates 5–6)',
  },
};

const DEFAULT_GRADUATION_META: GraduationTrackMeta = {
  tier: 'Tier A',
  adrId: 'ADR-0019',
  adrSlug: '0019-clinical-and-cohort-plumbing-primitives',
  targetRelease: 'v1.5.0',
  remainingGate: 'Real-world public corpus burn-in & maintainer 1.0.0 graduation ADR (Gates 5–6)',
};

export function graduationMetaForTool(toolId: string): GraduationTrackMeta {
  return EXPERIMENTAL_TOOL_GRADUATION_META[toolId] ?? DEFAULT_GRADUATION_META;
}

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
  'moonwater.allele-concordance': {
    tier: 'Tier A',
    adrId: 'ADR-0018',
    adrSlug: '0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc',
    targetRelease: 'v1.5.0',
    remainingGate: 'Multi-cohort Tumor–Normal somatic LOH & low-purity burn-in corpus (Gate 5)',
  },
  'moonwater.bam-cat': {
    tier: 'Tier A',
    adrId: 'ADR-0026',
    adrSlug: '0026-variadic-streaming-ports-bam-cat-and-bam-index',
    targetRelease: 'v1.8.0',
    remainingGate: 'Multi-batch ONT Dorado & aligned BAM differential burn-in vs samtools cat (Gate 5)',
  },
  'moonwater.bam-chimeric': {
    tier: 'Tier A',
    adrId: 'ADR-0018',
    adrSlug: '0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc',
    targetRelease: 'v1.5.0',
    remainingGate: 'Public RNA-seq STAR & long-read minimap2 fusion/ITD dataset burn-in (Gate 5)',
  },
  'moonwater.bam-filter': {
    tier: 'Tier A',
    adrId: 'ADR-0017',
    adrSlug: '0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing',
    targetRelease: 'v1.5.0',
    remainingGate: 'Multi-aligner real-world BAM tag/region differential burn-in vs samtools view (Gate 5)',
  },
  'moonwater.bam-index': {
    tier: 'Tier A',
    adrId: 'ADR-0026',
    adrSlug: '0026-variadic-streaming-ports-bam-cat-and-bam-index',
    targetRelease: 'v1.8.0',
    remainingGate: 'Multi-cohort .bai / .csi differential burn-in vs samtools index & htslib region queries (Gate 5)',
  },
  'moonwater.bam-redact': {
    tier: 'Tier A',
    adrId: 'ADR-0017',
    adrSlug: '0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing',
    targetRelease: 'v1.5.0',
    remainingGate: 'Clinical header/aux-tag edge-case audit across Dorado, DRAGEN & BWA BAMs (Gate 5)',
  },
  'moonwater.bam-umi-stats': {
    tier: 'Tier A',
    adrId: 'ADR-0019',
    adrSlug: '0019-clinical-and-cohort-plumbing-primitives',
    targetRelease: 'v1.5.0',
    remainingGate: 'Public ctDNA duplex/simplex RX/MI BAM corpus characterization vs fgbio/umi_tools (Gate 5)',
  },
  'moonwater.bcf-to-vcf': {
    tier: 'Tier A',
    adrId: 'ADR-0019',
    adrSlug: '0019-clinical-and-cohort-plumbing-primitives',
    targetRelease: 'v1.5.0',
    remainingGate: 'Multi-sample 1000 Genomes & GIAB BCFv2.2 cohort round-trip burn-in vs bcftools (Gate 5)',
  },
  'moonwater.bed-liftover': {
    tier: 'Tier A',
    adrId: 'ADR-0019',
    adrSlug: '0019-clinical-and-cohort-plumbing-primitives',
    targetRelease: 'v1.5.0',
    remainingGate: 'Full UCSC hg19↔hg38 & hg38↔T2T-CHM13 clinical panel differential burn-in vs liftOver (Gate 5)',
  },
  'moonwater.mlp-infer': {
    tier: 'Tier B',
    adrId: 'ADR-0014',
    adrSlug: '0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference',
    targetRelease: 'v1.5+',
    remainingGate: 'Multi-architecture public frozen-model & calibrated abstention schema soak (Gates 5–6)',
  },
  'moonwater.mod-pileup-merge': {
    tier: 'Tier A',
    adrId: 'ADR-0018',
    adrSlug: '0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc',
    targetRelease: 'v1.5.0',
    remainingGate: 'Real multi-batch Nanopore Dorado MM/ML biopsy time-series burn-in (Gate 5)',
  },
  'moonwater.vcf-to-bcf': {
    tier: 'Tier A',
    adrId: 'ADR-0019',
    adrSlug: '0019-clinical-and-cohort-plumbing-primitives',
    targetRelease: 'v1.5.0',
    remainingGate: 'Multi-sample 1000 Genomes & GIAB BCFv2.2 cohort round-trip burn-in vs bcftools (Gate 5)',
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

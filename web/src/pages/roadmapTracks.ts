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
    id: 'now-v1-3',
    eyebrow: 'Now · v1.3.0',
    release: 'v1.3.0',
    statusLabel: 'In progress',
    statusKind: 'warn',
    title: 'Cohort Plumbing, LMIC Memory Hardening & Sprawl Freeze',
    summary:
      'Close the remaining clinical/cohort format gaps (liftover, UMI QC, SV/BND, binary BCF2) and remove browser JS-heap / GRCh38 FASTA memory cliffs on 2–4 GiB laptops.',
    sprawlPolicy: 'PR #125 & PR #127 merged — post-v1.3 new-tool freeze active',
    highlights: [
      'Merged on main: 40 Lean 4 proofs, workbench .bai/.tbi/.csi/.fai slicing UI, bed-liftover@0.1.0, seq-trim UMI + bam-umi-stats@0.1.0, opt-in SV/BND intervals, and pure-Rust GA4GH BCFv2.2 (bcf-to-vcf & vcf-to-bcf, PR #125)',
      'Merged on main (ADR-0020, PR #127): seq-stats exact hybrid histogram, vcf-concordance assumeSorted + streaming WASM, .fai GRCh38 vcf-normalize/bed-nuc streaming WASMs, and @moonwater/wasm streaming sinks + OPFS StageCut checkpoints',
    ],
    exitCriterion: 'Unified 42-tool / 32-streaming-WASM catalog sealed with 0 new external crates; post-v1.3 new-tool freeze active.',
    anchor: '#now-v130-cohort-plumbing-completion-lmic-memory-hardening-sprawl-freeze-active',
  },
  {
    id: 'next-v1-4',
    eyebrow: 'Next · v1.4.0',
    release: 'v1.4.0',
    statusLabel: 'In progress',
    statusKind: 'warn',
    title: 'Zero-Friction Install & Task-First UX (< 60s to First Result)',
    summary:
      'Eliminate every adoption hurdle between discovering Moonwater and running a verified pre-flight check or PHI redaction on local files.',
    sprawlPolicy: '0 new microtools — 100% packaging, install & UX',
    highlights: [
      'Ready for v1.4.0 tag (ADR-0021): static zero-glibc Linux musl + macOS/Windows pip wheels (Moonwater.doctor()), 4-target releases/bundles, install.sh/install.ps1, multi-arch Homebrew sync, and moonwater doctor + explicit CLI shortcuts',
      'Implemented (ADR-0021): ACK-paced browser streaming disk sinks (showSaveFilePicker), live copy-paste CLI snippets, and printable zero-threshold QC summary cards on moonwater.dev',
    ],
    exitCriterion: 'v1.4.0 tag validates clean-room install (< 60s) across all 4 OS/arch targets and browser streams > 1 GiB directly to disk with verified SHA-256 receipts.',
    anchor: '#next-v140-zero-friction-installation-task-first-ux-first-result-in-60-seconds',
  },
  {
    id: 'next-v1-5',
    eyebrow: 'Next · v1.5.0',
    release: 'v1.5.0',
    statusLabel: 'Implemented',
    statusKind: 'pass',
    title: 'Real-World Corpus Burn-In & 0.1.0 → 1.0.0 Graduation',
    summary:
      'Stress-test experimental clinical, oncology, and cohort microtools against multi-GB public datasets and freeze qualifying Tier A contracts at 1.0.0.',
    sprawlPolicy: '0 new domains — harden & graduate existing 0.1.0 tools',
    highlights: [
      'Implemented: nf-core/Snakemake/WDL Pre-Flight QC subworkflows, 42-tool/16-recipe IQ/OQ/PQ report, offline cohort & oncology burn-in suites, Rust 0.1.0 fuzzing (fixing bcfio PHI error leaks), and v150-graduation-readiness.md',
      'Graduated in v1.6.0 (ADR-0023): 9/9 Tier A 0.1.0 tools and 2 companion recipes frozen at 1.0.0 (41/42 microtools and 14/16 recipes released; only Tier B moonwater.mlp-infer remains 0.1.0 experimental)',
    ],
    exitCriterion: '9/9 Tier A 0.1.0 tools passed all 6 graduation gates and froze at 1.0.0 under ADR-0023 (41/42 frozen; scientificValidation stays not-provided).',
    anchor: '#next-v150-real-world-corpus-burn-in-010-100-contract-graduation',
  },
  {
    id: 'later-v1-6',
    eyebrow: 'Later · v1.6+',
    release: 'v1.6+',
    statusLabel: 'Implemented',
    statusKind: 'pass',
    title: 'Local Compiled Recipes & Official MCP Agent Server',
    summary:
      'Offline local recipe compilation, zero-dependency MCP stdio server, and deterministic 12-task MCP protocol/policy benchmark implemented under ADR-0022 with 0 new microtools and 0 new external crates.',
    sprawlPolicy: '0 new microtools — post-v1.3 freeze active (only Tier B mlp-infer@0.1.0 remains experimental)',
    highlights: [
      'Implemented (ADR-0022, Art. 13 Phase D): moonwater compile-recipe emits an inspectable standalone Cargo workspace + COMPILED_RECIPE_MANIFEST.json (native, wasm32-unknown-unknown, wasm32-wasip1; StreamEdge vs StageCut explicit; pure-std 100% air-gapped, ADR-0004 flate2 recipes use 6 cached pure-Rust crates)',
      'Implemented (ADR-0022): zero-dependency offline moonwater mcp JSON-RPC 2.0 stdio server (10 tools, 4 resources, --root/--read-only/--max-inline-bytes) + 12-task deterministic stdlib Python MCP protocol & policy benchmark (not an LLM reasoning or clinical benchmark)',
    ],
    exitCriterion: 'Implemented under ADR-0022 (scientificValidation stays not-provided; Gate 6 graduation remains human-approved; hosted cloud builders, CRAM, heuristic UMI consensus, and Tier C callers remain parked/non-goals).',
    anchor: '#later-v16-demand-gated-platform-extensions',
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

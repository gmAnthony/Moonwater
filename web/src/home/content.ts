/**
 * Static copy for the home page. Every number here is either a design
 * constant (labelled as such) or a measurement copied from a committed
 * benchmark record; `content.test.ts` re-reads those records so the page
 * cannot drift from them. Anything not yet accepted in a decision record
 * (for example ADR-0025 fusion) is left off the page.
 */

import { githubBlobUrl } from '../lib/links.ts';

export type EvidenceLink = { label: string; to?: string; href?: string };

const decision = (slug: string) => `/about/decisions/${slug}`;

export const ADR = {
  streaming: { label: 'ADR-0013', to: decision('0013-streaming-wasm-abi-and-environment-aware-execution') },
  pipes: { label: 'ADR-0005', to: decision('0005-bounded-edge-pipes-and-backpressure') },
  parallel: { label: 'ADR-0006', to: decision('0006-deterministic-intra-tool-parallelism') },
  receipts: { label: 'ADR-0008', to: decision('0008-self-certifying-provenance-receipts') },
  fanout: { label: 'ADR-0009', to: decision('0009-single-pass-fanout-recipes') },
  waves: { label: 'ADR-0016', to: decision('0016-placement-aware-recipe-execution-and-dataflow-profiles') },
  indexing: { label: 'ADR-0017', to: decision('0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing') },
  compiled: { label: 'ADR-0022', to: decision('0022-v1-6-local-compiled-recipes-and-offline-mcp-server') },
} as const satisfies Record<string, EvidenceLink>;

/** Reference tools named in the differential suites (docs/differential-characterization.md). */
export const DIFFERENTIAL_REFERENCES = ['samtools', 'bcftools', 'bedtools', 'seqkit', 'tabix', 'bgzip'] as const;

/** Headline machine-checked theorems; `content.test.ts` keeps this equal to the formal-proof registry. */
export const FORMAL_THEOREM_COUNT = 40;

export type Principle = { title: string; body: string; link: EvidenceLink };

export const PRINCIPLES: readonly Principle[] = [
  {
    title: 'Correct before fast',
    body: `Differentially tested against ${DIFFERENTIAL_REFERENCES.slice(0, 4).join(', ')} and others, and fed a corpus of deliberately malformed files. Bad input stops with a structured error, not a guess.`,
    link: { label: 'Differential evidence', to: '/about/validation/differential' },
  },
  {
    title: 'Deterministic by construction',
    body: 'Threads, chunk size and runtime are execution settings, never scientific ones. Output is byte-identical across them, and a run can emit a SHA-256 receipt of inputs, versions, settings and outputs.',
    link: ADR.receipts,
  },
  {
    title: 'One source, every runtime',
    body: 'A single Rust implementation builds the CLI, the Python package, the WebAssembly module and the Nextflow, Snakemake and WDL modules. Nothing is ported, so nothing drifts.',
    link: { label: 'Constitution', to: '/about/constitution' },
  },
  {
    title: 'Private by default',
    body: 'No network access, no telemetry, no uploads. In the browser, files are read from local disk in slices and processed by sandboxed modules that import nothing.',
    link: { label: 'Privacy', to: '/about/privacy' },
  },
];

export type InvarianceRow = { variation: string; baseline: string; result: string; evidence: EvidenceLink };

/** What CI and the publishing pipeline hold equal. Each row names the record that says so. */
export const INVARIANCE_ROWS: readonly InvarianceRow[] = [
  { variation: '1, 2, 4 and 8 threads', baseline: 'single-threaded run', result: 'identical bytes and errors', evidence: ADR.parallel },
  { variation: 'Streaming chunks from 1 B to 64 KiB', baseline: 'whole-input run', result: 'identical output', evidence: ADR.streaming },
  { variation: 'Recipe streamed over bounded pipes', baseline: 'steps run one after another', result: 'identical bytes', evidence: ADR.pipes },
  { variation: 'Browser WebAssembly', baseline: 'native command line', result: 'identical output and receipts', evidence: ADR.receipts },
  { variation: 'Compiled recipe, native and WASI', baseline: '`moonwater run-recipe`', result: 'same SHA-256', evidence: { label: 'v1.7.0 record', href: githubBlobUrl('benchmarks/results/v1.7.0-cohort-and-compiled-standard.md') } },
];

export type DesignRow = { name: string; effect: string; budget: string; evidence: EvidenceLink };

/** Design constants come from the decision records; they are budgets, not measurements. */
export const DESIGN_ROWS: readonly DesignRow[] = [
  { name: 'Streaming I/O', effect: 'Memory follows the longest record, not the file.', budget: '≈128 KiB buffers + largest record', evidence: ADR.streaming },
  { name: 'Bounded pipes', effect: 'Recipe steps run concurrently with backpressure and no temporary files.', budget: '16 × 64 KiB per edge', evidence: ADR.pipes },
  { name: 'Single-pass fan-out', effect: 'One decode feeds several consumers that share the same chunks.', budget: '≈1 MiB shared while consumers keep pace', evidence: ADR.fanout },
  { name: 'Wave planning', effect: 'Small lookup inputs are indexed first; the large stream never queues.', budget: 'Planner rules proven in Lean 4', evidence: ADR.waves },
  { name: 'Ordered parallelism', effect: 'Batches run in parallel and merge in a fixed order.', budget: '≈256 KiB batches', evidence: ADR.parallel },
  { name: 'Index-aware reads', effect: '.fai, .bai, .tbi and .csi seeks touch only the region’s bytes.', budget: '≈64 KiB reference window', evidence: ADR.indexing },
  { name: 'Compiled recipes', effect: 'A recipe becomes one standalone program holding only its tools.', budget: 'Native, WASI or browser', evidence: ADR.compiled },
];

export const BENCHMARK_RECORD_PATH = 'benchmarks/results/v1.7.0-cohort-and-compiled-standard.md';
export const QUICK_BENCHMARK_RECORD_PATH = 'benchmarks/results/v1.7.0-cohort-and-compiled-quick.md';
export const ECOSYSTEM_COMPARISON_PATH = 'docs/ecosystem-comparison.md';

/** Copied from the record header; `content.test.ts` checks it, so a clean re-run changes the note. */
export const BENCHMARK_PROVENANCE = {
  machine: 'Intel Xeon Platinum 8581C, 4 logical CPUs, 15.6 GiB RAM, Linux',
  method: '2 warm-up runs, median of 7 with IQR',
  references: 'samtools 1.19.2, bcftools 1.19',
  gitLine: '107538c6f5ba-dirty',
  recordedAt: '2026-12-20',
} as const;

export const BENCHMARK_IS_PROVISIONAL = BENCHMARK_PROVENANCE.gitLine.endsWith('-dirty');

export type Timing = { sourceLabel: string; medianMs: string; iqrMs: string };

export type ComparisonRow = {
  task: string;
  detail: string;
  inputMB: string;
  reference: string;
  moonwater1: Timing;
  moonwater4: Timing;
  reference1: Timing;
  reference4: Timing;
};

export const COMPARISON_ROWS: readonly ComparisonRow[] = [
  {
    task: 'VCF → BCF',
    detail: '4-sample VCF 4.2',
    inputMB: '1.39',
    reference: 'bcftools',
    moonwater1: { sourceLabel: 'vcf-to-bcf (1T, 4-sample VCFv4.2 -> BCFv2.2)', medianMs: '55.54', iqrMs: '0.40' },
    moonwater4: { sourceLabel: 'vcf-to-bcf (auto/4T, 4-sample VCFv4.2 -> BCFv2.2)', medianMs: '23.19', iqrMs: '3.74' },
    reference1: { sourceLabel: 'vcf-to-bcf baseline (1T, `bcftools view -O b`)', medianMs: '31.88', iqrMs: '0.28' },
    reference4: { sourceLabel: 'vcf-to-bcf baseline (4T, `bcftools view -O b --threads 3`)', medianMs: '27.08', iqrMs: '0.53' },
  },
  {
    task: 'BCF → VCF',
    detail: 'BCF 2.2',
    inputMB: '0.24',
    reference: 'bcftools',
    moonwater1: { sourceLabel: 'bcf-to-vcf (1T, BCFv2.2 -> VCFv4.2)', medianMs: '13.46', iqrMs: '0.10' },
    moonwater4: { sourceLabel: 'bcf-to-vcf (auto/4T, BCFv2.2 -> VCFv4.2)', medianMs: '8.69', iqrMs: '1.21' },
    reference1: { sourceLabel: 'bcf-to-vcf baseline (1T, `bcftools view -O v`)', medianMs: '10.41', iqrMs: '0.14' },
    reference4: { sourceLabel: 'bcf-to-vcf baseline (4T, `bcftools view -O v --threads 3`)', medianMs: '11.65', iqrMs: '0.75' },
  },
  {
    task: 'BAM filter, MAPQ ≥ 20',
    detail: 'primary, MAPQ ≥ 20',
    inputMB: '1.70',
    reference: 'samtools',
    moonwater1: { sourceLabel: 'bam-filter (1T, MAPQ>=20, primary)', medianMs: '184.06', iqrMs: '2.04' },
    moonwater4: { sourceLabel: 'bam-filter (auto/4T, MAPQ>=20, primary)', medianMs: '56.15', iqrMs: '2.06' },
    reference1: { sourceLabel: 'bam-filter baseline (1T, `samtools view -b -q 20 -F 2308`)', medianMs: '79.12', iqrMs: '1.29' },
    reference4: { sourceLabel: 'bam-filter baseline (4T, `samtools view -b -@ 3 -q 20 -F 2308`)', medianMs: '41.18', iqrMs: '4.54' },
  },
];

export type CompiledRow = { mode: string; note: string; sourceLabel: string; medianMs: string; iqrMs: string; artifactKiB: string };

export const COMPILED_INPUT_MB = '12.04';
export const COMPILED_OUTPUT_SHA = '7f7ce3321651';

export const COMPILED_ROWS: readonly CompiledRow[] = [
  { mode: 'Full CLI', note: 'moonwater run-recipe', sourceLabel: '`unfused run-recipe`', medianMs: '54.20', iqrMs: '16.80', artifactKiB: '23844.4' },
  { mode: 'Compiled, native', note: 'compile-recipe', sourceLabel: '`compile-recipe (native)`', medianMs: '45.82', iqrMs: '6.15', artifactKiB: '1537.0' },
  { mode: 'Compiled, WASI', note: 'compile-recipe, wasm32-wasip1', sourceLabel: '`compile-recipe (wasm32-wasip1)`', medianMs: '263.86', iqrMs: '1.66', artifactKiB: '399.8' },
];

/** Same recipe on the "quick" preset's smaller input, where compiling did not help. */
export const QUICK_COMPILED = {
  inputMB: '3.00',
  unfused: { sourceLabel: '`unfused run-recipe`', medianMs: '15.65' },
  native: { sourceLabel: '`compile-recipe (native)`', medianMs: '17.10' },
} as const;

export const SCOPE: ReadonlyArray<[string, string]> = [
  ['Not a workflow manager.', 'It plugs into Nextflow, Snakemake, WDL or your own scripts.'],
  ['Not a hosted service.', 'No accounts, no uploads, no network access.'],
  ['Not a samtools replacement.', 'On whole-genome BAMs, htslib tools remain faster. CRAM is not supported.'],
  ['Not clinically validated.', 'Agreement with reference tools on tested cases is shown; fitness for an assay is not claimed.'],
];

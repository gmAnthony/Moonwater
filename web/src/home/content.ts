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
export const FORMAL_THEOREM_COUNT = 123;

export type InvarianceRow = { variation: string; baseline: string; result: string; evidence: EvidenceLink };

/** What CI and the publishing pipeline hold equal. Each row names the record that says so. */
export const INVARIANCE_ROWS: readonly InvarianceRow[] = [
  { variation: '1, 2, 4 and 8 threads', baseline: 'single-threaded run', result: 'identical bytes and errors', evidence: ADR.parallel },
  { variation: 'Streaming chunks from 1 B to 64 KiB', baseline: 'whole-input run', result: 'identical output', evidence: ADR.streaming },
  { variation: 'Recipe streamed over bounded pipes', baseline: 'steps run one after another', result: 'identical bytes', evidence: ADR.pipes },
  { variation: 'Browser WebAssembly', baseline: 'native command line', result: 'identical output and receipts', evidence: ADR.receipts },
  { variation: 'Compiled recipe, native and WASI', baseline: '`moonwater run-recipe`', result: 'same SHA-256', evidence: { label: 'v1.7.0 record', href: githubBlobUrl('benchmarks/results/v1.7.0-cohort-and-compiled-standard.md') } },
];

export const BENCHMARK_RECORD_PATH = 'benchmarks/results/v1.7.0-cohort-and-compiled-standard.md';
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

export const SCOPE: ReadonlyArray<[string, string]> = [
  ['Not a workflow manager.', 'It plugs into Nextflow, Snakemake, WDL or your own scripts.'],
  ['Not a hosted service.', 'No accounts, no uploads, no network access.'],
  ['Not a samtools replacement.', 'On whole-genome BAMs, htslib tools remain faster. CRAM is not supported.'],
  ['Not clinically validated.', 'Agreement with reference tools on tested cases is shown; fitness for an assay is not claimed.'],
];

/**
 * What each tool is for, in a scientist's words, for the home page's index of
 * the library. The catalog's own summaries are precise but long; these say the
 * task. `content.test.ts` fails if a tool in the served catalog has no line here.
 */
export const TOOL_TASKS: Readonly<Record<string, string>> = {
  'moonwater.seq-detect': 'Tell FASTA, FASTQ and compressed files apart',
  'moonwater.seq-stats': 'Read counts, lengths, N50 and base counts',
  'moonwater.seq-qual': 'Quality summary: Q20, Q30, min, median, max',
  'moonwater.seq-filter': 'Keep reads by length and N count',
  'moonwater.seq-trim': 'Trim adapters, fixed bases and low-quality tails',
  'moonwater.seq-kmer': 'Count canonical k-mers',
  'moonwater.seq-revcomp': 'Reverse-complement reads and qualities',
  'moonwater.fasta-index': 'Build .fai indexes for FASTA references',
  'moonwater.fastq-pair-check': 'Check that R1 and R2 files stay in step',
  'moonwater.bam-stats': 'Flag counts, mapping, MAPQ and per-contig totals',
  'moonwater.bam-depth': 'Coverage depth over a BED target panel',
  'moonwater.bam-bin-counts': 'Fixed-window read counts and cfDNA fragment lengths',
  'moonwater.bam-filter': 'Keep records by flag, MAPQ, length or region',
  'moonwater.bam-time-slice': 'Slice real-time BAMs by read start timestamp',
  'moonwater.bam-longread-qc': 'Long-read N50/N90, HP/PS phasing and adaptive-sampling enrichment',
  'moonwater.bam-allele-counts': 'Allele counts at VCF sites',
  'moonwater.allele-concordance': 'Check that tumor and normal come from one person',
  'moonwater.bam-chimeric': 'Split reads and fusion breakpoints',
  'moonwater.bam-mod-pileup': 'Base modification pileup (5mC, 5hmC, 6mA)',
  'moonwater.mod-pileup-merge': 'Merge two modification pileups',
  'moonwater.mod-pileup-to-features': 'Project modification pileups onto probe features with missing masks',
  'moonwater.bam-umi-stats': 'UMI family sizes and duplication',
  'moonwater.bam-cat': 'Concatenate BAMs without recompressing',
  'moonwater.bam-merge': 'Merge sorted BAM shards deterministically',
  'moonwater.bam-sort': 'Sort BAMs by coordinate or read name with bounded spill',
  'moonwater.bam-index': 'Build .bai and .csi indexes',
  'moonwater.vcf-stats': 'SNPs, indels, Ts/Tv, per chromosome',
  'moonwater.vcf-filter': 'Keep variants by FILTER, type, QUAL or contig',
  'moonwater.vcf-normalize': 'Left-align and trim variants against a reference',
  'moonwater.vcf-bed-intersect': 'Keep or drop variants inside BED regions',
  'moonwater.vcf-concordance': 'Compare calls with a truth set: precision, recall, F1',
  'moonwater.vcf-phase-stats': 'Phase-block N50/NG50 and phased het fraction from GT/PS',
  'moonwater.vcf-to-bcf': 'Convert VCF to BCF',
  'moonwater.bcf-to-vcf': 'Convert BCF to VCF',
  'moonwater.vcf-query': 'Extract VCF fields into flat long or wide TSV tables',
  'moonwater.vcf-concat': 'Concatenate ordered VCF shards with strict header checks',
  'moonwater.tabix-index': 'Build .tbi and .csi indexes for BGZF VCF, BED and GFF',
  'moonwater.bed-merge': 'Sort and merge overlapping intervals',
  'moonwater.bed-intersect': 'Intersect intervals, or filter by overlap',
  'moonwater.bed-subtract': 'Subtract exclusion intervals from a BED',
  'moonwater.bed-complement': 'The parts of the genome a BED leaves out',
  'moonwater.bed-slop': 'Pad intervals, clamped to chromosome ends',
  'moonwater.bed-map': 'Summarize values from overlapping intervals',
  'moonwater.bed-nuc': 'GC and base composition per interval',
  'moonwater.bed-liftover': 'Move intervals to another assembly with a .chain file',
  'moonwater.bed-sample': 'Sample intervals at random, reproducibly',
  'moonwater.bed-stats': 'Interval counts and covered bases',
  'moonwater.bed-windows': 'Tile a genome into fixed or sliding windows',
  'moonwater.gff-stats': 'Feature counts from GFF3 or GTF',
  'moonwater.gff-to-bed': 'Turn GFF3 or GTF features into BED',
  'moonwater.chrom-rename': 'Rename contigs (chr1 to 1) in BED, VCF and GFF',
  'moonwater.gzip-decompress': 'Decompress gzip and BGZF',
  'moonwater.bgzf-compress': 'Compress to BGZF or gzip, byte for byte reproducibly',
  'moonwater.redact': 'Anonymize FASTA, FASTQ, BED or VCF so it can be shared',
  'moonwater.bam-redact': 'Strip identifying headers and read names from a BAM',
  'moonwater.mlp-infer': 'Run a small frozen neural network from .safetensors',
  'moonwater.linear-infer': 'Run a frozen masked linear, logistic or NNLS model from .safetensors',
  'moonwater.tree-infer': 'Run a frozen random forest or GBDT ensemble from .safetensors',
};

/** Order of domains in the home page's index: the order a sequencing run meets them. */
export const DOMAIN_ORDER = ['sequence', 'alignments', 'variants', 'intervals', 'annotations', 'io', 'compression', 'privacy', 'inference'] as const;

/**
 * The last full run of the comparisons against samtools, bcftools, bedtools,
 * seqkit and bgzip. These suites need those tools installed, which CI runners
 * don't have, so they are run by hand (validation/differential/, records in
 * PR #176). Change these only from a new recorded run.
 */
export const LAST_REFERENCE_RUN = {
  date: '30 December 2026',
  version: 'v1.7.0',
  differentialCases: 97,
  fuzzChecks: 14500,
  malformedFiles: 38,
} as const;

/** The real first-run example on the home page: `moonwater seq-stats` from the v1.6.0 release on a two-read FASTQ. */
export const FIRST_RUN = {
  input: '@r1\nACGTNACGTA\n+\nIIIIIIIIII\n@r2\nACGTACG\n+\nIIIIIII\n',
  command: 'moonwater seq-stats --format fastq reads.fq',
  output: '{"baseCounts":{"a":5,"c":4,"g":4,"n":1,"other":0,"t":3,"u":0},"calledBases":16,"emptyRecordCount":0,"gcBases":8,"l50":1,"maxLength":10,"minLength":7,"n50":10,"recordCount":2,"totalBases":17}',
  missingFormatCommand: 'moonwater seq-stats reads.fq',
  missingFormatError: '{"exitCode":3,"kind":"invalid_config","message":"missing required `--format <fasta|fastq>` for `seq-stats` (never guessed from filename)","tool":"moonwater.seq-stats"}',
} as const;

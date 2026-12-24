import type { QcReport } from './qc-report-data.ts';

/**
 * The real-data sample for the home-page demo and the seqkit reference run on
 * it. Written by validation/differential/home_demo_reference.py; `real-data.test.ts`
 * keeps every value here equal to the committed record.
 */
export const REAL_RECORD_PATH = 'validation/differential/home-demo-hg002.json';
export const REAL_SCRIPT_PATH = 'validation/differential/home_demo_reference.py';

export const REAL_SAMPLE = {
  url: '/home/hg002-r1-20k.fastq.gz',
  name: 'GIAB HG002 · Illumina 2×250',
  reads: 20_000,
  sampleBytes: 3_420_125,
  fastqBytes: 11_043_444,
  fastqSha256: '0ab81b1dfe6d8901c2976e3718cd9b225bf6a89d9735d7def31a6c30c0838452',
  sampleSha256: '8827a390f4d958980fce7f168901f75fcb54d302b60af4a4425bb4e677074c0c',
  outputSha256: '41556deac2c4b218574077fb173487c2391987a7bbad878aea14a44298f1a7b7',
  moonwaterVersion: 'moonwater 1.7.0',
  seqkitVersion: 'seqkit v2.10.0',
  sourceUrl: 'https://giab.s3.amazonaws.com/data/AshkenazimTrio/HG002_NA24385_son/NIST_Illumina_2x250bps/reads/D1_S1_L001_R1_001.fastq.gz',
} as const;

export const REAL_REPRODUCE = [
  `curl -sS ${REAL_SAMPLE.sourceUrl} \\\n  | gzip -dc | head -n 80000 > hg002_r1_20k.fq`,
  'sha256sum hg002_r1_20k.fq        # 0ab81b1d…0838452',
  'seqkit stats -T -a hg002_r1_20k.fq',
  'moonwater run-recipe recipes/fastq-qc-bundle.json --input hg002_r1_20k.fq --output qc.json',
].join('\n');

/** seqkit stats -T -a on the same 20,000 reads, as recorded. */
export const SEQKIT_STATS = {
  num_seqs: '20000',
  sum_len: '4966176',
  min_len: '46',
  max_len: '250',
  N50: '250',
  'GC(%)': '40.63',
  'Q20(%)': '95.38',
  'Q30(%)': '92.58',
  sum_n: '945',
} as const;

export type SeqkitKey = keyof typeof SEQKIT_STATS;

/**
 * Metrics both tools define the same way. seqkit's AvgQual (averaged error
 * probability per read) and N50_num are defined differently, so they are left out.
 */
export const COMPARED: Array<{ label: string; key: SeqkitKey; ours: (report: QcReport) => string | null }> = [
  { label: 'Reads', key: 'num_seqs', ours: (r) => String(r.reads) },
  { label: 'Bases', key: 'sum_len', ours: (r) => String(r.bases) },
  { label: 'Shortest read', key: 'min_len', ours: (r) => (r.minLength === null ? null : String(r.minLength)) },
  { label: 'Longest read', key: 'max_len', ours: (r) => (r.maxLength === null ? null : String(r.maxLength)) },
  { label: 'N50', key: 'N50', ours: (r) => (r.n50 === null ? null : String(r.n50)) },
  { label: 'GC, %', key: 'GC(%)', ours: (r) => (r.gcPercent === null ? null : r.gcPercent.toFixed(2)) },
  { label: 'Bases ≥ Q20, %', key: 'Q20(%)', ours: (r) => (r.q20Percent === null ? null : r.q20Percent.toFixed(2)) },
  { label: 'Bases ≥ Q30, %', key: 'Q30(%)', ours: (r) => (r.q30Percent === null ? null : r.q30Percent.toFixed(2)) },
  { label: 'N bases', key: 'sum_n', ours: (r) => String(r.bases4.find((entry) => entry.base === 'N')?.count ?? 0) },
];

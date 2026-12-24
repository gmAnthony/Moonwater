/**
 * Figures for the home page's recipe-compiler section (ADR-0025, recipe
 * fusion). Every number is copied from the committed large-input fusion
 * record; `fusion.test.ts` re-reads it so the page cannot drift from it.
 */

export const FUSION_RECORD_PATH = 'benchmarks/results/v1.7.0-phase-e-large-fusion.md';
export const FUSION_ADR = { label: 'ADR-0025', to: '/about/decisions/0025-phase-e-bioinformatics-fusion-compiler' } as const;

/** Header lines of the record, quoted in the provisional note. */
export const FUSION_PROVENANCE = {
  gitLine: '2bc5ab4bc766',
  machine: '4-vCPU Intel Xeon VM, Linux',
  machineHeader: 'Intel(R) Xeon(R) CPU @ 2.30GHz (4 logical CPUs)',
} as const;

/** One measured run of one variant: wall median, total CPU and peak RSS, as written in the record. */
export type FusionRun = { variant: string; wallMs: string; cpuMs: string; rssMiB: string };

export type FusionRow = {
  /** Recipe id; also the record's section heading. */
  recipe: string;
  /** What the recipe chains, in a few words. */
  chain: string;
  inputMB: string;
  fused4: FusionRun;
  unfused4: FusionRun;
  fused1: FusionRun;
  unfused1: FusionRun;
};

const run = (variant: string, wallMs: string, cpuMs: string, rssMiB: string): FusionRun => ({ variant, wallMs, cpuMs, rssMiB });

export const FUSION_ROWS: readonly FusionRow[] = [
  {
    recipe: 'vcf-filter-and-stats',
    chain: 'VCF filter → stats',
    inputMB: '107.41',
    fused4: run('fused_4T', '186.0', '654.3', '5.0'),
    unfused4: run('unfused_4T', '566.6', '1337.7', '6.8'),
    fused1: run('fused_1T', '610.7', '607.1', '1.8'),
    unfused1: run('unfused_1T', '593.3', '1029.9', '2.6'),
  },
  {
    recipe: 'fastq-qc-bundle',
    chain: 'FASTQ filter → stats, quality, k-mers',
    inputMB: '105.73',
    fused4: run('fused_4T', '244.1', '814.5', '5.5'),
    unfused4: run('unfused_4T', '494.0', '1628.3', '12.4'),
    fused1: run('fused_1T', '709.4', '698.1', '2.0'),
    unfused1: run('unfused_1T', '637.2', '1770.5', '3.3'),
  },
  {
    recipe: 'clinical-panel-vcf-qc',
    chain: 'VCF normalize → filter → panel → stats',
    inputMB: '107.41',
    fused4: run('fused_4T', '373.4', '949.8', '17.9'),
    unfused4: run('unfused_4T', '731.3', '1698.6', '19.3'),
    fused1: run('fused_1T', '938.5', '931.2', '17.8'),
    unfused1: run('unfused_1T', '756.0', '1531.6', '17.8'),
  },
  {
    recipe: 'somatic-panel-tumor-normal-qc',
    chain: 'one BAM → depth, allele counts',
    inputMB: '163.16',
    fused4: run('fused_4T', '809.3', '2573.3', '11.1'),
    unfused4: run('unfused_4T', '1467.3', '4406.1', '209.8'),
    fused1: run('fused_1T', '2467.1', '2415.2', '10.8'),
    unfused1: run('unfused_1T', '4125.8', '4102.3', '209.8'),
  },
  {
    recipe: 'clinical-panel-bam-vcf-qc',
    chain: 'BAM + VCF panel QC',
    inputMB: '152.30',
    fused4: run('fused_4T', '2288.8', '5040.4', '137.2'),
    unfused4: run('unfused_4T', '3354.4', '6551.2', '140.4'),
    fused1: run('fused_1T', '2937.8', '2908.0', '136.8'),
    unfused1: run('unfused_1T', '3046.4', '4721.0', '137.1'),
  },
];

const n = Number;

/** Speed-up of fused over unfused at four threads. */
export const speedup = (row: FusionRow) => n(row.unfused4.wallMs) / n(row.fused4.wallMs);

/** Summary figures the caption states, derived from the rows so they stay in step. */
export function fusionSummary(rows: readonly FusionRow[] = FUSION_ROWS) {
  const speedups = rows.map(speedup);
  const cpuSaved = rows.map((row) => 1 - n(row.fused1.cpuMs) / n(row.unfused1.cpuMs));
  const slowerAt1 = rows.filter((row) => n(row.fused1.wallMs) > n(row.unfused1.wallMs)).length;
  return {
    minSpeedup: Math.min(...speedups),
    maxSpeedup: Math.max(...speedups),
    minCpuSaved: Math.min(...cpuSaved),
    maxCpuSaved: Math.max(...cpuSaved),
    slowerAt1,
    count: rows.length,
  };
}

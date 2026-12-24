/**
 * Turns the fastq-qc-bundle JSON into the handful of numbers the home-page
 * report shows. Every value is read or derived from the bundle; nothing is
 * estimated. Returns undefined when the bundle is not the expected shape.
 */

export type QcReport = {
  reads: number;
  bases: number;
  minLength: number | null;
  maxLength: number | null;
  n50: number | null;
  gcPercent: number | null;
  q20Percent: number | null;
  q30Percent: number | null;
  medianQ: number | null;
  bases4: Array<{ base: 'A' | 'C' | 'G' | 'T' | 'N'; count: number }>;
  qHistogram: Array<{ q: number; count: number }>;
  k: number;
  distinctKmers: number;
  topKmers: Array<{ kmer: string; count: number }>;
  totalKmers: number;
};

type Obj = Record<string, unknown>;
const isObj = (value: unknown): value is Obj => typeof value === 'object' && value !== null && !Array.isArray(value);
const num = (value: unknown): number | null => (typeof value === 'number' && Number.isFinite(value) ? value : null);
const pct = (part: number | null, whole: number | null) => (part !== null && whole ? (part / whole) * 100 : null);

export function parseQcBundle(text: string, topN = 8): QcReport | undefined {
  let root: unknown;
  try {
    root = JSON.parse(text);
  } catch {
    return undefined;
  }
  if (!isObj(root) || !isObj(root.outputs)) return undefined;
  const { stats, qual, kmer } = root.outputs as Obj;
  if (!isObj(stats) || !isObj(qual) || !isObj(kmer)) return undefined;

  const reads = num(stats.recordCount);
  const bases = num(stats.totalBases);
  if (reads === null || bases === null) return undefined;

  const counts = isObj(stats.baseCounts) ? stats.baseCounts : {};
  const bases4 = (['a', 'c', 'g', 't', 'n'] as const).map((key) => ({
    base: key.toUpperCase() as 'A' | 'C' | 'G' | 'T' | 'N',
    count: num(counts[key]) ?? 0,
  }));

  const qHistogram = (Array.isArray(qual.qHistogram) ? qual.qHistogram : [])
    .filter(isObj)
    .map((bin) => ({ q: num(bin.q) ?? -1, count: num(bin.count) ?? 0 }))
    .filter((bin) => bin.q >= 0)
    .sort((a, b) => a.q - b.q);

  const kmers = (Array.isArray(kmer.kmers) ? kmer.kmers : [])
    .filter(isObj)
    .map((entry) => ({ kmer: String(entry.kmer ?? ''), count: num(entry.count) ?? 0 }))
    .sort((a, b) => b.count - a.count || a.kmer.localeCompare(b.kmer));

  const qualBases = num(qual.totalBases);
  return {
    reads,
    bases,
    minLength: num(stats.minLength),
    maxLength: num(stats.maxLength),
    n50: num(stats.n50),
    gcPercent: pct(num(stats.gcBases), bases),
    q20Percent: pct(num(qual.q20Bases), qualBases),
    q30Percent: pct(num(qual.q30Bases), qualBases),
    medianQ: num(qual.medianQ),
    bases4,
    qHistogram,
    k: num(kmer.k) ?? 0,
    distinctKmers: num(kmer.distinctKmers) ?? kmers.length,
    topKmers: kmers.slice(0, topN),
    totalKmers: num(kmer.totalKmers) ?? 0,
  };
}

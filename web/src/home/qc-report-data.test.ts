import { describe, expect, it } from 'vitest';
import { parseQcBundle } from './qc-report-data.ts';

const bundle = {
  outputs: {
    kmer: { k: 4, distinctKmers: 3, totalKmers: 60, kmers: [{ kmer: 'AAAC', count: 10 }, { kmer: 'AAAA', count: 40 }, { kmer: 'ACGT', count: 10 }] },
    qual: { medianQ: 37, q20Bases: 90, q30Bases: 75, totalBases: 100, qHistogram: [{ q: 40, count: 60 }, { q: 10, count: 10 }, { q: 30, count: 30 }] },
    stats: { recordCount: 2, totalBases: 100, minLength: 40, maxLength: 60, n50: 60, gcBases: 41, baseCounts: { a: 30, c: 20, g: 21, t: 28, n: 1 } },
  },
};

describe('parseQcBundle', () => {
  it('derives percentages and orders bins and k-mers', () => {
    const report = parseQcBundle(JSON.stringify(bundle))!;
    expect(report.reads).toBe(2);
    expect(report.gcPercent).toBeCloseTo(41);
    expect(report.q20Percent).toBeCloseTo(90);
    expect(report.q30Percent).toBeCloseTo(75);
    expect(report.qHistogram.map((bin) => bin.q)).toEqual([10, 30, 40]);
    expect(report.topKmers.map((entry) => entry.kmer)).toEqual(['AAAA', 'AAAC', 'ACGT']);
    expect(report.bases4.map((entry) => entry.count)).toEqual([30, 20, 21, 28, 1]);
  });

  it('rejects anything that is not a QC bundle', () => {
    expect(parseQcBundle('not json')).toBeUndefined();
    expect(parseQcBundle('{"outputs":{}}')).toBeUndefined();
  });
});

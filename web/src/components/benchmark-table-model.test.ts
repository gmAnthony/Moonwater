import { describe, expect, it } from 'vitest';
import type { MeasuredBenchmark } from '../catalog/benchmark-format.ts';
import {
  buildBenchmarkTableModel,
  parseThreadLabel,
  shortMachineLabel,
} from './benchmark-table-model.ts';

function makeRecord(overrides: Partial<MeasuredBenchmark> & { id: string }): MeasuredBenchmark {
  const { metrics: metricsOverride, ...rest } = overrides;
  return {
    subject: { id: 'moonwater.seq-kmer', version: '0.1.0' },
    workload: 'seq-kmer FASTQ (k=21)',
    inputSize: '10.0 MB (100,000 records)',
    machine: 'Apple M1 (8 logical CPUs, 16.0 GiB RAM), Darwin 25.6.0 (arm64)',
    threads: '1 (single-threaded)',
    buildSettings: 'cargo build --release',
    method: 'CLI wall-clock',
    repetitions: '1 warmup + 7 timed runs',
    variability: 'median 40 ms, IQR 1.2 ms',
    status: 'measured',
    result: '250.0 MB/s median',
    ...rest,
    metrics: {
      target: 'native',
      case: 'FASTQ (k=21)',
      inputBytes: 10_000_000,
      inputRecords: 100_000,
      medianNanoseconds: 40_000_000,
      iqrNanoseconds: 1_200_000,
      throughputBytesPerSecond: 250_000_000,
      peakMemoryBytes: 4_194_304,
      peakMemoryKind: 'rss',
      artifactBytes: 400_000,
      runs: 7,
      ...metricsOverride,
    },
  };
}

describe('benchmark-table-model', () => {
  it('derives short machine labels cleanly', () => {
    expect(shortMachineLabel('Apple M1 (8 logical CPUs, 16.0 GiB RAM), Darwin 25.6.0 (arm64)')).toBe('Apple M1');
    expect(shortMachineLabel('AMD EPYC 7763 (4 logical CPUs, 15.6 GiB RAM), Linux 6.8.0 (x86_64)')).toBe('AMD EPYC 7763');
  });

  it('parses single-threaded, multi-threaded, and custom thread labels', () => {
    expect(parseThreadLabel('1 (single-threaded)')).toEqual({
      key: '1',
      rowLabel: '1 thread',
      summaryLabel: 'single-threaded',
    });
    expect(parseThreadLabel('1 (single-threaded Node V8 WebAssembly)')).toEqual({
      key: '1',
      rowLabel: '1 thread',
      summaryLabel: 'single-threaded',
    });
    expect(parseThreadLabel('4 (deterministic worker pool)')).toEqual({
      key: '4',
      rowLabel: '4 threads',
      summaryLabel: '4 threads',
    });
    expect(parseThreadLabel('2 threads')).toEqual({
      key: '2',
      rowLabel: '2 threads',
      summaryLabel: '2 threads',
    });
    expect(parseThreadLabel('cooperative')).toEqual({
      key: 'cooperative',
      rowLabel: 'cooperative',
      summaryLabel: 'cooperative',
    });
  });

  it('keeps single-machine single-threaded native and wasm records in one clean table', () => {
    const model = buildBenchmarkTableModel([
      makeRecord({
        id: 'wasm-1',
        threads: '1 (single-threaded Node V8 WebAssembly)',
        metrics: {
          target: 'wasm',
          case: 'FASTQ (k=21)',
          inputBytes: 10_000_000,
          inputRecords: 100_000,
          medianNanoseconds: 80_000_000,
          iqrNanoseconds: 2_000_000,
          throughputBytesPerSecond: 125_000_000,
          peakMemoryBytes: 8_388_608,
          peakMemoryKind: 'wasm-linear-memory',
          artifactBytes: 80_000,
          runs: 7,
        },
      }),
      makeRecord({ id: 'native-1', threads: '1 (single-threaded)' }),
    ]);

    expect(model.multiMachine).toBe(false);
    expect(model.groups).toHaveLength(1);
    const [group] = model.groups;
    expect(group.hasMixedThreads).toBe(false);
    expect(group.setupSummary).toBe('Apple M1 · single-threaded · median of 7 runs');
    expect(group.rows.map((row) => [row.record.id, row.subtitle])).toEqual([
      ['native-1', 'Native CLI'],
      ['wasm-1', 'Browser (WASM)'],
    ]);
  });

  it('does not hardcode single-threaded when all rows use multiple threads', () => {
    const model = buildBenchmarkTableModel([
      makeRecord({ id: 'native-4t-a', threads: '4 (deterministic threads)' }),
      makeRecord({ id: 'native-4t-b', threads: '4 threads' }),
    ]);

    expect(model.multiMachine).toBe(false);
    const [group] = model.groups;
    expect(group.hasMixedThreads).toBe(false);
    expect(group.setupSummary).toBe('Apple M1 · 4 threads · median of 7 runs');
    expect(group.rows.map((row) => row.subtitle)).toEqual(['Native CLI', 'Native CLI']);
  });

  it('shows thread count per row subtitle when a machine group mixes thread counts', () => {
    const model = buildBenchmarkTableModel([
      makeRecord({ id: 'native-1t', threads: '1 (single-threaded)' }),
      makeRecord({ id: 'native-4t', threads: '4 (deterministic worker pool)' }),
      makeRecord({
        id: 'wasm-1t',
        threads: '1 (single-threaded Node V8 WebAssembly)',
        metrics: {
          target: 'wasm',
          case: 'FASTQ (k=21)',
          inputBytes: 10_000_000,
          inputRecords: 100_000,
          medianNanoseconds: 80_000_000,
          iqrNanoseconds: 2_000_000,
          throughputBytesPerSecond: 125_000_000,
          peakMemoryBytes: 8_388_608,
          peakMemoryKind: 'wasm-linear-memory',
          artifactBytes: 80_000,
          runs: 7,
        },
      }),
    ]);

    expect(model.multiMachine).toBe(false);
    const [group] = model.groups;
    expect(group.hasMixedThreads).toBe(true);
    expect(group.setupSummary).toBe('Apple M1 · thread count shown per row · median of 7 runs');
    expect(group.rows.map((row) => [row.record.id, row.subtitle])).toEqual([
      ['native-1t', 'Native CLI · 1 thread'],
      ['native-4t', 'Native CLI · 4 threads'],
      ['wasm-1t', 'Browser (WASM) · 1 thread'],
    ]);
  });

  it('separates records from different machines into distinct groups with independent summaries', () => {
    const apple = 'Apple M1 (8 logical CPUs, 16.0 GiB RAM), Darwin 25.6.0 (arm64)';
    const linux = 'AMD EPYC 7763 (4 logical CPUs, 15.6 GiB RAM), Linux 6.8.0 (x86_64)';

    const model = buildBenchmarkTableModel([
      makeRecord({ id: 'm1-native', machine: apple, threads: '1 (single-threaded)' }),
      makeRecord({
        id: 'linux-native-2t',
        machine: linux,
        threads: '2 (deterministic threads)',
        metrics: {
          target: 'native',
          case: 'FASTQ (k=21)',
          inputBytes: 10_000_000,
          inputRecords: 100_000,
          medianNanoseconds: 28_000_000,
          iqrNanoseconds: 900_000,
          throughputBytesPerSecond: undefined,
          peakMemoryBytes: 6_291_456,
          peakMemoryKind: 'rss',
          artifactBytes: 420_000,
          runs: 5,
        },
      }),
      makeRecord({
        id: 'm1-wasm',
        machine: apple,
        threads: '1 (single-threaded Node V8 WebAssembly)',
        metrics: {
          target: 'wasm',
          case: 'FASTQ (k=21)',
          inputBytes: 10_000_000,
          inputRecords: 100_000,
          medianNanoseconds: 75_000_000,
          iqrNanoseconds: 1_500_000,
          throughputBytesPerSecond: 133_333_333,
          peakMemoryBytes: 8_388_608,
          peakMemoryKind: 'wasm-linear-memory',
          artifactBytes: 80_000,
          runs: 7,
        },
      }),
    ]);

    expect(model.multiMachine).toBe(true);
    expect(model.groups).toHaveLength(2);
    expect(model.groups[0].shortMachine).toBe('Apple M1');
    expect(model.groups[0].setupSummary).toBe('Apple M1 · single-threaded · median of 7 runs');
    expect(model.groups[0].anyPrefixOnly).toBe(false);
    expect(model.groups[0].rows.map((row) => row.record.id)).toEqual(['m1-native', 'm1-wasm']);

    expect(model.groups[1].shortMachine).toBe('AMD EPYC 7763');
    expect(model.groups[1].setupSummary).toBe('AMD EPYC 7763 · 2 threads · median of 5 runs');
    expect(model.groups[1].anyPrefixOnly).toBe(true);
    expect(model.groups[1].rows.map((row) => row.record.id)).toEqual(['linux-native-2t']);
  });
});

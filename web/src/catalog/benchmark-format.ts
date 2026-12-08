import type { Benchmark, BenchmarkMetrics } from './types.ts';

export type MeasuredBenchmark = Benchmark & { metrics: BenchmarkMetrics };

export function hasMetrics(item: Benchmark): item is MeasuredBenchmark {
  return item.status === 'measured' && item.metrics !== undefined;
}

/** Median wall time, e.g. "130 ms", "3.7 ms", "1.24 s", "<0.01 ms". */
export function formatSeconds(seconds: number): string {
  if (seconds >= 1) return `${seconds.toFixed(2)} s`;
  const ms = seconds * 1e3;
  if (ms < 0.01) return '<0.01 ms';
  if (ms >= 100) return `${ms.toFixed(0)} ms`;
  if (ms >= 10) return `${ms.toFixed(1)} ms`;
  return `${ms.toFixed(2)} ms`;
}

/** Decimal (SI) size for inputs and throughput, matching how the harness reports MB/s. */
export function formatDecimalBytes(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(1)} MB`;
  if (bytes >= 1e3) return `${(bytes / 1e3).toFixed(1)} KB`;
  return `${bytes} B`;
}

/** Binary (IEC) size for memory, e.g. "1.5 MiB". */
export function formatBinaryBytes(bytes: number): string {
  if (bytes >= 2 ** 30) return `${(bytes / 2 ** 30).toFixed(1)} GiB`;
  if (bytes >= 2 ** 20) return `${(bytes / 2 ** 20).toFixed(1)} MiB`;
  if (bytes >= 2 ** 10) return `${(bytes / 2 ** 10).toFixed(1)} KiB`;
  return `${bytes} B`;
}

export function formatThroughput(bytesPerSecond: number | undefined): string {
  if (bytesPerSecond === undefined) return 'n/a';
  const mbs = bytesPerSecond / 1e6;
  return `${mbs >= 100 ? mbs.toFixed(0) : mbs.toFixed(1)} MB/s`;
}

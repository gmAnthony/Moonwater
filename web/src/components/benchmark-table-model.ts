import type { MeasuredBenchmark } from '../catalog/benchmark-format.ts';
import type { BenchmarkMetrics } from '../catalog/types.ts';

export const BENCHMARK_TARGET_LABEL: Record<BenchmarkMetrics['target'], string> = {
  native: 'Native CLI',
  wasm: 'Browser (WASM)',
};

export type ParsedThreads = {
  /** Canonical key used to check whether rows share one thread count. */
  key: string;
  /** Compact per-row label used when a table mixes thread counts (e.g. "1 thread", "4 threads"). */
  rowLabel: string;
  /** Group setup label used when all rows share this thread setting (e.g. "single-threaded", "4 threads"). */
  summaryLabel: string;
};

export type BenchmarkRowModel = {
  record: MeasuredBenchmark;
  targetLabel: string;
  /** Subtitle under the workload case, e.g. "Native CLI" or "Native CLI · 4 threads". */
  subtitle: string;
  threadLabel: string;
};

export type BenchmarkMachineGroup = {
  machine: string;
  shortMachine: string;
  rows: BenchmarkRowModel[];
  setupSummary: string;
  hasMixedThreads: boolean;
  anyPrefixOnly: boolean;
};

export type BenchmarkTableModel = {
  multiMachine: boolean;
  groups: BenchmarkMachineGroup[];
};

export function shortMachineLabel(machine: string): string {
  const short = machine.split(',')[0].replace(/\s*\(.*$/, '').trim();
  return short.length > 0 ? short : machine.trim();
}

export function parseThreadLabel(raw: string): ParsedThreads {
  const trimmed = raw.trim();
  const numeric = /^(\d+)\b/.exec(trimmed);
  if (numeric) {
    const count = Number(numeric[1]);
    if (count === 1) {
      return { key: '1', rowLabel: '1 thread', summaryLabel: 'single-threaded' };
    }
    return {
      key: String(count),
      rowLabel: `${count} threads`,
      summaryLabel: `${count} threads`,
    };
  }
  if (/^single[- ]threaded$/i.test(trimmed)) {
    return { key: '1', rowLabel: '1 thread', summaryLabel: 'single-threaded' };
  }
  const fallback = trimmed.length > 0 ? trimmed : 'unspecified threads';
  return {
    key: fallback.toLowerCase(),
    rowLabel: fallback,
    summaryLabel: fallback,
  };
}

export function uniqueStrings(values: string[]): string[] {
  return [...new Set(values)];
}

export function buildBenchmarkTableModel(records: MeasuredBenchmark[]): BenchmarkTableModel {
  const grouped = new Map<string, MeasuredBenchmark[]>();
  for (const record of records) {
    const existing = grouped.get(record.machine);
    if (existing) existing.push(record);
    else grouped.set(record.machine, [record]);
  }

  const groups: BenchmarkMachineGroup[] = [];
  for (const [machine, machineRecords] of grouped.entries()) {
    const sorted = [...machineRecords].sort(
      (a, b) => Number(a.metrics.target === 'wasm') - Number(b.metrics.target === 'wasm'),
    );
    const parsed = sorted.map((record) => parseThreadLabel(record.threads));
    const uniqueThreadKeys = uniqueStrings(parsed.map((item) => item.key));
    const hasMixedThreads = uniqueThreadKeys.length > 1;
    const threadSummary = hasMixedThreads
      ? 'thread count shown per row'
      : (parsed[0]?.summaryLabel ?? 'unspecified threads');
    const runs = uniqueStrings(sorted.map((item) => String(item.metrics.runs)));
    const shortMachine = shortMachineLabel(machine);
    const setupSummary = [
      shortMachine,
      threadSummary,
      runs.length === 1 ? `median of ${runs[0]} runs` : 'median of repeated runs',
    ].join(' · ');

    const rows: BenchmarkRowModel[] = sorted.map((record, index) => {
      const targetLabel = BENCHMARK_TARGET_LABEL[record.metrics.target];
      const threadLabel = parsed[index].rowLabel;
      const subtitle = hasMixedThreads ? `${targetLabel} · ${threadLabel}` : targetLabel;
      return { record, targetLabel, subtitle, threadLabel };
    });

    groups.push({
      machine,
      shortMachine,
      rows,
      setupSummary,
      hasMixedThreads,
      anyPrefixOnly: sorted.some((item) => item.metrics.throughputBytesPerSecond === undefined),
    });
  }

  return {
    multiMachine: groups.length > 1,
    groups,
  };
}

import type { Benchmark, DataFlowMemoryClass, ToolDoc } from '../catalog/types.ts';
import { median } from './stats.ts';

/*
 * Performance figures for the home page, computed from the measured benchmark
 * records shipped in the sealed catalog (documents.json), never typed in.
 */

export type MemoryPoint = { tool: string; case: string; inputBytes: number; peakBytes: number; memoryClass: DataFlowMemoryClass | undefined };
export type SpeedRatio = { tool: string; case: string; nativeBps: number; wasmBps: number; ratio: number };

export type PerfStats = {
  machine: string;
  /** "git <sha>[-dirty]" taken from the records' notes, when every record names the same one. */
  gitLine: string | undefined;
  recordedOn: string | undefined;
  memory: MemoryPoint[];
  medianPeakBytes: number;
  /** Workloads whose peak RSS stayed under 2 MiB, and how many of them there are in all. */
  under2MiB: number;
  speed: SpeedRatio[];
  medianRatio: number;
};

const toolName = (id: string) => id.replace(/^moonwater\./, '');

/** Inputs under 1 MB are dominated by start-up cost, so they are left out of both figures. */
const MIN_INPUT_BYTES = 1_000_000;

/** Declared memory class per tool id, from each tool's data-flow profile (doc ids look like `doc.<tool id>.<version>`). */
function memoryClasses(docs: ToolDoc[]): Map<string, DataFlowMemoryClass> {
  const classes = new Map<string, DataFlowMemoryClass>();
  for (const doc of docs) {
    const toolId = doc.id.match(/^doc\.(.+)\.\d+\.\d+\.\d+$/)?.[1];
    if (toolId && doc.dataFlow) classes.set(toolId, doc.dataFlow.memoryClass);
  }
  return classes;
}

export function perfStats(benchmarks: Benchmark[], docs: ToolDoc[] = []): PerfStats | undefined {
  const classes = memoryClasses(docs);
  const measured = benchmarks.filter((b) => b.status === 'measured' && b.metrics);
  const native = measured.filter((b) => b.metrics?.target === 'native' && b.metrics.peakMemoryKind === 'rss');
  if (native.length === 0) return undefined;

  const memory = native
    .filter((b) => (b.metrics?.inputBytes ?? 0) >= MIN_INPUT_BYTES)
    .map((b) => ({ tool: toolName(b.subject.id), case: b.metrics!.case, inputBytes: b.metrics!.inputBytes, peakBytes: b.metrics!.peakMemoryBytes, memoryClass: classes.get(b.subject.id) }));

  const nativeByCase = new Map(native.map((b) => [`${b.subject.id}|${b.metrics!.case}`, b.metrics!]));
  const speed: SpeedRatio[] = [];
  for (const b of measured) {
    const m = b.metrics!;
    if (m.target !== 'wasm' || !m.throughputBytesPerSecond || m.inputBytes < MIN_INPUT_BYTES) continue;
    const n = nativeByCase.get(`${b.subject.id}|${m.case}`);
    if (!n?.throughputBytesPerSecond || n.inputBytes < MIN_INPUT_BYTES) continue;
    speed.push({ tool: toolName(b.subject.id), case: m.case, nativeBps: n.throughputBytesPerSecond, wasmBps: m.throughputBytesPerSecond, ratio: m.throughputBytesPerSecond / n.throughputBytesPerSecond });
  }
  speed.sort((a, b) => a.ratio - b.ratio);

  const notes = new Set(measured.map((b) => b.note?.match(/git (\S+)/)?.[1]).filter(Boolean));
  const dates = new Set(measured.map((b) => b.note?.match(/on (\d{4}-\d{2}-\d{2})/)?.[1]).filter(Boolean));
  const machines = new Set(native.map((b) => b.machine));

  return {
    machine: machines.size === 1 ? [...machines][0] : `${machines.size} machines`,
    gitLine: notes.size === 1 ? [...notes][0] : undefined,
    recordedOn: dates.size === 1 ? [...dates][0] : undefined,
    memory,
    medianPeakBytes: median(memory.map((p) => p.peakBytes)),
    under2MiB: memory.filter((p) => p.peakBytes < 2 * 1024 * 1024).length,
    speed,
    medianRatio: speed.length ? median(speed.map((s) => s.ratio)) : Number.NaN,
  };
}

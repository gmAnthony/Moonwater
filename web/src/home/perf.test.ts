import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import type { Documents } from '../catalog/types.ts';
import { perfStats } from './perf.ts';

const documents = JSON.parse(readFileSync(fileURLToPath(new URL('../../public/catalog/documents.json', import.meta.url)), 'utf8')) as Documents;

describe('perfStats on the served catalog', () => {
  const stats = perfStats(documents.benchmarks, documents.documentation);

  it('reads native peak memory and pairs browser runs with native runs of the same case', () => {
    expect(stats).toBeDefined();
    expect(stats!.memory.length).toBeGreaterThan(10);
    expect(stats!.speed.length).toBeGreaterThan(10);
    for (const point of stats!.memory) expect(point.inputBytes).toBeGreaterThanOrEqual(1_000_000);
    for (const pair of stats!.speed) expect(pair.ratio).toBeCloseTo(pair.wasmBps / pair.nativeBps);
  });

  it('labels every point with the tool’s declared memory class', () => {
    for (const point of stats!.memory) expect(point.memoryClass, point.tool).toBeDefined();
  });

  it('names the machine and the commit the records came from', () => {
    expect(stats!.machine).toMatch(/Apple M1/);
    expect(stats!.gitLine).toBeTruthy();
  });
});

describe('perfStats edge cases', () => {
  it('returns nothing without measured native records', () => {
    expect(perfStats([])).toBeUndefined();
  });
});

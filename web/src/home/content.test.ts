import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { FORMAL_MODULES } from '../pages/formalProofs.ts';
import {
  BENCHMARK_RECORD_PATH,
  COMPARISON_ROWS,
  COMPILED_INPUT_MB,
  COMPILED_ROWS,
  ECOSYSTEM_COMPARISON_PATH,
  FORMAL_THEOREM_COUNT,
  QUICK_BENCHMARK_RECORD_PATH,
  QUICK_COMPILED,
  TECHNIQUES,
} from './content.ts';

const repoPath = (path: string) => fileURLToPath(new URL(`../../../${path}`, import.meta.url));
const read = (path: string) => readFileSync(repoPath(path), 'utf8');

/** Markdown table rows keyed by their first cell. */
function tableRows(markdown: string): Map<string, string[]> {
  const rows = new Map<string, string[]>();
  for (const line of markdown.split('\n')) {
    if (!line.startsWith('|') || line.startsWith('| ---')) continue;
    const cells = line.slice(1, -1).split('|').map((cell) => cell.trim());
    rows.set(cells[0], cells);
  }
  return rows;
}

describe('home page benchmark figures match the committed records', () => {
  const standard = tableRows(read(BENCHMARK_RECORD_PATH));
  const quick = tableRows(read(QUICK_BENCHMARK_RECORD_PATH));

  it.each(COMPARISON_ROWS.flatMap((row) => [row.moonwater1, row.moonwater4, row.reference1, row.reference4].map((timing) => ({ row, timing }))))(
    '$timing.sourceLabel',
    ({ row, timing }) => {
      const cells = standard.get(timing.sourceLabel);
      expect(cells, `row "${timing.sourceLabel}" missing from ${BENCHMARK_RECORD_PATH}`).toBeDefined();
      // | Label | Tool / Ref | Input (MB) | Median (ms) | IQR (ms) | ...
      expect(cells?.[2]).toBe(row.inputMB);
      expect(cells?.[3]).toBe(timing.medianMs);
      expect(cells?.[4]).toBe(timing.iqrMs);
    },
  );

  it.each(COMPILED_ROWS)('$sourceLabel', (row) => {
    const cells = standard.get(row.sourceLabel);
    expect(cells, `row ${row.sourceLabel} missing`).toBeDefined();
    // | Mode | Compile (s) | Input (MB) | Exec Median (ms) | IQR (ms) | Throughput | Peak RSS | Artifact (KiB) | Match |
    expect(cells?.[2]).toBe(COMPILED_INPUT_MB);
    expect(cells?.[3]).toBe(row.medianMs);
    expect(cells?.[4]).toBe(row.iqrMs);
    expect(cells?.[7]).toBe(row.artifactKiB);
    expect(cells?.[8]).toMatch(/^`True`/);
  });

  it('quick-preset compiled figures', () => {
    for (const timing of [QUICK_COMPILED.unfused, QUICK_COMPILED.native]) {
      const cells = quick.get(timing.sourceLabel);
      expect(cells, `row ${timing.sourceLabel} missing`).toBeDefined();
      expect(cells?.[2]).toBe(QUICK_COMPILED.inputMB);
      expect(cells?.[3]).toBe(timing.medianMs);
    }
  });

  it('linked records exist', () => {
    for (const path of [BENCHMARK_RECORD_PATH, QUICK_BENCHMARK_RECORD_PATH, ECOSYSTEM_COMPARISON_PATH]) {
      expect(existsSync(repoPath(path)), path).toBe(true);
    }
  });
});

describe('home page claims stay tied to evidence', () => {
  it('theorem count equals the formal-proof registry', () => {
    const total = FORMAL_MODULES.reduce((sum, module) => sum + module.theorems.length, 0);
    expect(FORMAL_THEOREM_COUNT).toBe(total);
  });

  it('every technique links to evidence, and decision links resolve to committed records', () => {
    expect(new Set(TECHNIQUES.map((technique) => technique.id)).size).toBe(TECHNIQUES.length);
    for (const technique of TECHNIQUES) {
      expect(technique.evidence.length, technique.id).toBeGreaterThan(0);
      for (const link of technique.evidence) {
        const slug = link.to?.match(/^\/about\/decisions\/(.+)$/)?.[1];
        if (slug) expect(existsSync(repoPath(`docs/decisions/${slug}.md`)), `${technique.id}: ${slug}`).toBe(true);
      }
    }
  });

  it('shows fusion as a preview while ADR-0025 is not accepted', () => {
    const adr = read('docs/decisions/0025-phase-e-bioinformatics-fusion-compiler.md');
    const compiled = TECHNIQUES.find((technique) => technique.id === 'compiled');
    if (!/^-?\s*\*{0,2}Status:?\*{0,2}\s*Accepted/im.test(adr)) {
      expect(compiled?.status.label).toMatch(/preview/i);
      expect(compiled?.technical.join(' ')).toMatch(/preview/i);
    }
  });
});

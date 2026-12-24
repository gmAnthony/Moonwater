import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { FUSION_PROVENANCE, FUSION_RECORD_PATH, FUSION_ROWS, fusionSummary } from './fusion.ts';

const record = readFileSync(fileURLToPath(new URL(`../../../${FUSION_RECORD_PATH}`, import.meta.url)), 'utf8');

/** Table rows of one `## <recipe> (...)` section, keyed by the variant cell without backticks. */
function section(recipe: string): { heading: string; rows: Map<string, string[]> } {
  const lines = record.split('\n');
  const start = lines.findIndex((line) => line.startsWith(`## ${recipe} (`));
  expect(start, `section "${recipe}" missing from ${FUSION_RECORD_PATH}`).toBeGreaterThanOrEqual(0);
  const rows = new Map<string, string[]>();
  for (const line of lines.slice(start + 1)) {
    if (line.startsWith('## ')) break;
    if (!line.startsWith('|') || line.startsWith('| ---')) continue;
    const cells = line.slice(1, -1).split('|').map((cell) => cell.trim());
    rows.set(cells[0].replaceAll('`', ''), cells);
  }
  return { heading: lines[start], rows };
}

describe('home page fusion figures match the committed record', () => {
  it('provenance', () => {
    expect(record).toContain(`(git \`${FUSION_PROVENANCE.gitLine}\`)`);
    expect(record).toContain(FUSION_PROVENANCE.machineHeader);
  });

  it.each(FUSION_ROWS)('$recipe', (row) => {
    const { heading, rows } = section(row.recipe);
    expect(heading).toContain(`\`${row.inputMB} MB\``);
    for (const runFigures of [row.fused4, row.unfused4, row.fused1, row.unfused1]) {
      const cells = rows.get(runFigures.variant);
      expect(cells, `${row.recipe}: ${runFigures.variant} missing`).toBeDefined();
      // | Variant | Wall Median (ms) | IQR | Throughput | Total CPU (ms) | Peak RSS (MiB) | vs. fused_4T |
      expect(cells?.[1]).toBe(runFigures.wallMs);
      expect(cells?.[4]).toBe(runFigures.cpuMs);
      expect(cells?.[5]).toBe(runFigures.rssMiB);
    }
  });

  it('summary used in the caption', () => {
    const summary = fusionSummary();
    expect(summary.minSpeedup).toBeCloseTo(1.47, 2);
    expect(summary.maxSpeedup).toBeCloseTo(3.05, 2);
    expect(summary.slowerAt1).toBe(3);
    expect(Math.round(summary.minCpuSaved * 100)).toBe(38);
    expect(Math.round(summary.maxCpuSaved * 100)).toBe(61);
  });
});

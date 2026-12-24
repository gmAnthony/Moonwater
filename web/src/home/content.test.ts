import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { FORMAL_MODULES } from '../pages/formalProofs.ts';
import {
  ADR,
  BENCHMARK_PROVENANCE,
  BENCHMARK_RECORD_PATH,
  COMPARISON_ROWS,
  COMPILED_INPUT_MB,
  COMPILED_OUTPUT_SHA,
  COMPILED_ROWS,
  DESIGN_ROWS,
  ECOSYSTEM_COMPARISON_PATH,
  FORMAL_THEOREM_COUNT,
  INVARIANCE_ROWS,
  PRINCIPLES,
  QUICK_BENCHMARK_RECORD_PATH,
  QUICK_COMPILED,
  type EvidenceLink,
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
  const standardText = read(BENCHMARK_RECORD_PATH);
  const standard = tableRows(standardText);
  const quick = tableRows(read(QUICK_BENCHMARK_RECORD_PATH));

  it('provenance note matches the record header', () => {
    expect(standardText).toContain(`git \`${BENCHMARK_PROVENANCE.gitLine}\``);
    expect(standardText).toContain(`Recorded at:** \`${BENCHMARK_PROVENANCE.recordedAt}`);
    expect(standardText).toContain('4 logical CPUs, 15.6 GiB RAM');
    expect(standardText).toContain('`samtools 1.19.2`; `bcftools 1.19`');
  });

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
    expect(cells?.[8]).toBe(`\`True\` (\`${COMPILED_OUTPUT_SHA}\`)`);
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

  it('every decision link resolves to a committed record', () => {
    const links: EvidenceLink[] = [...Object.values(ADR), ...PRINCIPLES.map((p) => p.link), ...INVARIANCE_ROWS.map((r) => r.evidence), ...DESIGN_ROWS.map((r) => r.evidence)];
    for (const link of links) {
      expect(link.to ?? link.href, link.label).toBeTruthy();
      const slug = link.to?.match(/^\/about\/decisions\/(.+)$/)?.[1];
      if (slug) expect(existsSync(repoPath(`docs/decisions/${slug}.md`)), slug).toBe(true);
    }
  });
});

/** Number of entries in a WebAssembly module's import section (0 when it has none). */
function wasmImportCount(bytes: Uint8Array): number {
  const leb = (at: number): [number, number] => {
    let result = 0;
    let shift = 0;
    let i = at;
    for (;;) {
      const byte = bytes[i++];
      result |= (byte & 0x7f) << shift;
      shift += 7;
      if (byte < 0x80) return [result, i];
    }
  };
  let i = 8; // magic + version
  while (i < bytes.length) {
    const id = bytes[i++];
    const [size, body] = leb(i);
    if (id === 2) return leb(body)[0];
    i = body + size;
  }
  return 0;
}

describe('“modules that import nothing” holds for the served catalog', () => {
  const snapshot = JSON.parse(read('web/public/catalog/snapshot.json')) as {
    artifacts: Array<{ target: string; asset: { path: string; bytes: number } }>;
  };
  const browser = snapshot.artifacts.filter((artifact) => artifact.target === 'wasm32-browser');

  it('ships browser modules', () => {
    expect(browser.length).toBeGreaterThan(0);
  });

  it.each(browser.map((artifact) => artifact.asset.path))('%s has no imports', (path) => {
    const bytes = new Uint8Array(readFileSync(repoPath(`web/public/catalog/${path}`)));
    expect(wasmImportCount(bytes)).toBe(0);
  });
});

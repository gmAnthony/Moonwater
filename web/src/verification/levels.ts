/**
 * Verification layers per microtool, for the home page and the tool pages.
 * `levels.json` is generated from the repository by `levels-scan.ts`, and
 * `last-run.json` summarises the committed records of the last full
 * cross-validation and fuzzing run; `levels.test.ts` keeps both honest.
 */

import levelsFile from './levels.json';
import lastRunFile from './last-run.json';

export type LayerId = 'tests' | 'oracle' | 'cross' | 'fuzz' | 'proof';

export type Layer = {
  id: LayerId;
  title: string;
  body: string;
  /** Where it runs today. */
  runs: 'every change' | 'by hand';
};

export const LAYERS: readonly Layer[] = [
  {
    id: 'tests',
    title: 'Unit tests',
    body: 'Rust tests beside each tool’s code, run natively and as WebAssembly on every change.',
    runs: 'every change',
  },
  {
    id: 'oracle',
    title: 'Independent oracle',
    body: 'A second implementation of the same contract in plain Python. Outputs must match byte for byte, native and browser alike.',
    runs: 'every change',
  },
  {
    id: 'cross',
    title: 'Cross-validation',
    body: 'The same files through samtools, bcftools, bedtools, seqkit or bgzip. Every difference is either fixed or written into the contract.',
    runs: 'by hand',
  },
  {
    id: 'fuzz',
    title: 'Differential fuzzing',
    body: 'Thousands of seeded random inputs through Moonwater and the reference tool side by side. One disagreement fails the run.',
    runs: 'by hand',
  },
  {
    id: 'proof',
    title: 'Proof',
    body: 'Lean 4 proofs that the specification holds, such as merging never losing a covered base. They prove the specification, not the Rust code.',
    runs: 'every change',
  },
];

export type ToolLevels = {
  id: string;
  name: string;
  domain: string;
  maturity: string;
  unitTests: number;
  oracle: string | null;
  crossCheck: string[];
  inDifferentialSuite: boolean;
  fuzzed: boolean;
  /** Named in a Lean 4 module's tool list (`pages/formalProofs.ts`). */
  proved: boolean;
};

export type ToolLayers = ToolLevels & { has: Record<LayerId, boolean>; depth: number };

export const TOOL_LEVELS: readonly ToolLevels[] = levelsFile.tools;

export type LastRun = {
  recordedOn: string;
  commit: string;
  version: string;
  machine: string;
  references: string;
  differential: { passed: number; total: number; exact: number; deliberate: number };
  fuzz: { checks: number; seeds: number; casesPerSuite: number; divergences: number };
  gauntlet: { passed: number; total: number };
  recordDir: string;
};

export const LAST_RUN: LastRun = lastRunFile;

function withLayers(tool: ToolLevels): ToolLayers {
  const has: Record<LayerId, boolean> = {
    tests: tool.unitTests > 0,
    oracle: tool.oracle !== null,
    cross: tool.crossCheck.length > 0,
    fuzz: tool.fuzzed,
    proof: tool.proved,
  };
  return { ...tool, has, depth: Object.values(has).filter(Boolean).length };
}

export function allToolLayers(): ToolLayers[] {
  return TOOL_LEVELS.map(withLayers);
}

export function toolLayers(toolId: string): ToolLayers | undefined {
  const tool = TOOL_LEVELS.find((entry) => entry.id === toolId);
  return tool ? withLayers(tool) : undefined;
}

export function layerCounts(tools: readonly ToolLayers[]): Record<LayerId, number> {
  const counts: Record<LayerId, number> = { tests: 0, oracle: 0, cross: 0, fuzz: 0, proof: 0 };
  for (const tool of tools) {
    for (const layer of LAYERS) if (tool.has[layer.id]) counts[layer.id] += 1;
  }
  return counts;
}

/** One line per layer for a single tool, e.g. "22 tests" or "seqkit". */
export function layerDetail(tool: ToolLayers, id: LayerId): string {
  switch (id) {
    case 'tests':
      return tool.unitTests ? `${tool.unitTests} tests` : 'none';
    case 'oracle':
      return tool.oracle ? 'Python oracle' : 'none';
    case 'cross':
      return tool.crossCheck.length ? tool.crossCheck.join(', ') : 'none';
    case 'fuzz':
      return tool.fuzzed ? `vs ${tool.crossCheck.join(', ')}` : 'none';
    case 'proof':
      return tool.proved ? 'Lean 4' : 'none';
  }
}

/** Deepest first, so the grid reads as a staircase of how far each tool has got. */
export function sortByDepth(tools: readonly ToolLayers[]): ToolLayers[] {
  const pattern = (tool: ToolLayers) => LAYERS.reduce((bits, layer) => bits * 2 + (tool.has[layer.id] ? 1 : 0), 0);
  return [...tools].sort((a, b) => b.depth - a.depth || pattern(b) - pattern(a) || a.name.localeCompare(b.name));
}

import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { formalProofForTool } from '../pages/formalProofs.ts';
import { verificationProfileForTool } from '../pages/verificationProfiles.ts';
import { INCUMBENTS, scanLevels } from './levels-scan.ts';
import { LAST_RUN, TOOL_LEVELS, allToolLayers } from './levels.ts';

const REPO = resolve(process.cwd(), '..');
const LEVELS_PATH = resolve(process.cwd(), 'src/verification/levels.json');

function expectedLevels() {
  const scanned = scanLevels(REPO);
  return {
    ...scanned,
    tools: scanned.tools.map((tool) => ({ ...tool, proved: Boolean(formalProofForTool(tool.id)) })),
  };
}

describe('verification levels', () => {
  it('matches what the repository contains (MOONWATER_WRITE_LEVELS=1 npm test rewrites it)', () => {
    const expected = expectedLevels();
    if (process.env.MOONWATER_WRITE_LEVELS === '1') {
      writeFileSync(LEVELS_PATH, `${JSON.stringify(expected, null, 2)}\n`);
    }
    expect(JSON.parse(readFileSync(LEVELS_PATH, 'utf8'))).toEqual(expected);
  });

  it('agrees with the hand-written verification profiles on the tool pages', () => {
    for (const tool of TOOL_LEVELS) {
      const profile = verificationProfileForTool(tool.id);
      expect(profile, tool.id).toBeDefined();
      expect(Boolean(profile?.differential?.fuzzed), `${tool.id} fuzzed`).toBe(tool.fuzzed);
      // A profile that names an established tool must have a script that runs it.
      const named = INCUMBENTS.filter((name) => profile?.differential?.reference.includes(name));
      if (named.length) expect(tool.crossCheck.length, `${tool.id} cross-check script`).toBeGreaterThan(0);
    }
  });

  it('summarises the committed cross-validation and fuzzing records', () => {
    const dir = resolve(REPO, LAST_RUN.recordDir);
    const differential = JSON.parse(readFileSync(resolve(dir, 'differential.json'), 'utf8')) as {
      summary: { total: number; passed: number; exactAgreement: number; deliberateDivergence: number };
    };
    expect(LAST_RUN.differential).toEqual({
      passed: differential.summary.passed,
      total: differential.summary.total,
      exact: differential.summary.exactAgreement,
      deliberate: differential.summary.deliberateDivergence,
    });

    const fuzzFiles = readdirSync(dir).filter((name) => name.startsWith('fuzz-seed-'));
    const fuzz = fuzzFiles.map((name) => JSON.parse(readFileSync(resolve(dir, name), 'utf8')) as {
      totalChecksPassed: number; totalUnexpectedDivergences: number; casesPerSuite: number;
    });
    expect(LAST_RUN.fuzz).toEqual({
      checks: fuzz.reduce((sum, run) => sum + run.totalChecksPassed, 0),
      seeds: fuzz.length,
      casesPerSuite: fuzz[0].casesPerSuite,
      divergences: fuzz.reduce((sum, run) => sum + run.totalUnexpectedDivergences, 0),
    });
    expect(fuzz.every((run) => run.casesPerSuite === LAST_RUN.fuzz.casesPerSuite)).toBe(true);
  });

  it('gives every tool unit tests and orders layers sensibly', () => {
    const tools = allToolLayers();
    expect(tools.every((tool) => tool.has.tests)).toBe(true);
    // Fuzzing compares against either an external reference tool or an independent Python oracle.
    expect(tools.filter((tool) => tool.has.fuzz).every((tool) => tool.has.cross || tool.has.oracle)).toBe(true);
  });
});

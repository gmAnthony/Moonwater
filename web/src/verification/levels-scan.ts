/**
 * Reads the repository and works out which verification layers each released
 * or experimental microtool has. Node only: `levels.test.ts` runs it, compares
 * the result with the committed `levels.json`, and rewrites that file when
 * `MOONWATER_WRITE_LEVELS=1` is set. The site imports only the JSON.
 *
 * Nothing here is typed by hand. A layer counts only if a file in the
 * repository exercises it:
 * - unit tests: `#[test]` functions in `crates/<tool>` and `crates/<tool>-wasm`
 * - oracle: an independent Python re-implementation in `validation/<dir>/verify_reference.py`
 * - cross-check: a case in `validation/differential/run_differential.py`, or a live
 *   call to an established tool from the tool's oracle script
 * - fuzzed: a `run_mw` call in `validation/differential/fuzz_differential.py`
 * - proved: added by `levels.test.ts` from the Lean registry in `pages/formalProofs.ts`
 */

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

export const INCUMBENTS = [
  'samtools',
  'bcftools',
  'bedtools',
  'seqkit',
  'bgzip',
  'tabix',
  'gzip',
  'jellyfish',
  'cutadapt',
  'fastp',
  'gffread',
  'torch',
  'CrossMap',
  'modkit',
] as const;

export type ToolLevels = {
  id: string;
  name: string;
  domain: string;
  maturity: string;
  unitTests: number;
  oracle: string | null;
  /** Established tools the output is compared with, in a script in this repository. */
  crossCheck: string[];
  /** Compared in the differential suite (run_differential.py), not only from the oracle script. */
  inDifferentialSuite: boolean;
  fuzzed: boolean;
};

export type LevelsFile = {
  generatedBy: string;
  tools: ToolLevels[];
};

function rustFiles(dir: string): string[] {
  if (!existsSync(dir)) return [];
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    if (entry === 'target' || entry === 'node_modules') continue;
    const path = join(dir, entry);
    if (statSync(path).isDirectory()) out.push(...rustFiles(path));
    else if (entry.endsWith('.rs')) out.push(path);
  }
  return out;
}

function countTests(repo: string, crate: string): number {
  let count = 0;
  for (const file of [...rustFiles(join(repo, 'crates', crate)), ...rustFiles(join(repo, 'crates', `${crate}-wasm`))]) {
    count += readFileSync(file, 'utf8').match(/#\[test\]/g)?.length ?? 0;
  }
  return count;
}

function firstIncumbent(command: string): string | undefined {
  const words = command.split(/[\s|"]+/);
  return INCUMBENTS.find((name) => words.includes(name));
}

export function scanLevels(repo: string): LevelsFile {
  const snapshot = JSON.parse(readFileSync(join(repo, 'web/public/catalog/snapshot.json'), 'utf8')) as {
    tools: Array<{ ref: { id: string }; name: string; domain: string; maturity: string }>;
  };
  const tools = snapshot.tools.filter((tool) => tool.ref.id.startsWith('moonwater.'));
  const names = new Set(tools.map((tool) => tool.ref.id.replace(/^moonwater\./, '')));

  const validationDirs = readdirSync(join(repo, 'validation')).filter((dir) =>
    existsSync(join(repo, 'validation', dir, 'verify_reference.py')),
  );
  const oracleText = new Map(validationDirs.map((dir) => [dir, readFileSync(join(repo, 'validation', dir, 'verify_reference.py'), 'utf8')]));

  const differential = readFileSync(join(repo, 'validation/differential/run_differential.py'), 'utf8');
  const differentialRefs = new Map<string, Set<string>>();
  for (const match of differential.matchAll(/moonwater_tool="moonwater\.([a-z0-9-]+)",\s*reference_tool=("[^"]*"|f"[^"]*")/g)) {
    const reference = firstIncumbent(match[2]);
    if (!reference) continue;
    const set = differentialRefs.get(match[1]) ?? new Set<string>();
    set.add(reference);
    differentialRefs.set(match[1], set);
  }

  // Each fuzz suite is one Python function whose signature names its reference binaries
  // (`bedtools_bin`, `samtools_bin`, ...); every tool it runs is compared with those.
  const fuzz = readFileSync(join(repo, 'validation/differential/fuzz_differential.py'), 'utf8');
  const fuzzRefs = new Map<string, Set<string>>();
  for (const suite of fuzz.split(/\ndef /)) {
    const signature = suite.slice(0, suite.indexOf(')'));
    const suiteRefs = INCUMBENTS.filter((name) => signature.includes(`${name}_bin`));
    for (const match of suite.matchAll(/run_mw\(\s*\w+,\s*"moonwater\.([a-z0-9-]+)"/g)) {
      const set = fuzzRefs.get(match[1]) ?? new Set<string>();
      for (const ref of suiteRefs) set.add(ref);
      fuzzRefs.set(match[1], set);
    }
  }

  const levels = tools
    .map((tool): ToolLevels => {
      const name = tool.ref.id.replace(/^moonwater\./, '');
      // A tool's own validation/<name>/ directory, else a shared directory (not named after
      // another tool) whose script names this tool, such as validation/bcf/ for both BCF converters.
      const oracleDir = oracleText.has(name)
        ? name
        : validationDirs.find((dir) => !names.has(dir) && new RegExp(`moonwater\\.${name}(?![a-z0-9-])`).test(oracleText.get(dir) ?? ''));
      const refs = new Set([...(differentialRefs.get(name) ?? []), ...(fuzzRefs.get(name) ?? [])]);
      if (oracleDir) {
        for (const incumbent of INCUMBENTS) {
          if (oracleText.get(oracleDir)?.includes(`shutil.which("${incumbent}")`)) refs.add(incumbent);
        }
      }
      return {
        id: tool.ref.id,
        name,
        domain: tool.domain,
        maturity: tool.maturity,
        unitTests: countTests(repo, name),
        oracle: oracleDir ? `validation/${oracleDir}/verify_reference.py` : null,
        crossCheck: INCUMBENTS.filter((incumbent) => refs.has(incumbent)),
        inDifferentialSuite: differentialRefs.has(name),
        fuzzed: fuzzRefs.has(name),
      };
    })
    .sort((a, b) => a.id.localeCompare(b.id));

  return { generatedBy: 'web/src/verification/levels-scan.ts', tools: levels };
}

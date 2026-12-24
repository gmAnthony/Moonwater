import { canonicalJson } from './hash.ts';
import type { Artifact, Asset, Catalog, Example, ToolVersion } from './types.ts';

export const implementedAdapters: Record<string, { abi: string; targets: readonly string[] }> = {
  'calibration-abi-v1': { abi: 'calibration-abi-v1', targets: ['wasm32-browser'] },
  'moonwater-abi-v1': { abi: 'moonwater-abi-v1', targets: ['wasm32-browser'] },
  'moonwater-abi-v2': { abi: 'moonwater-abi-v2', targets: ['wasm32-browser'] },
  'moonwater-stream-v2': { abi: 'moonwater-stream-v2', targets: ['wasm32-browser'] },
};

export function exampleInputAssets(example: Example): Asset[] {
  if (example.inputs) {
    const out: Asset[] = [];
    for (const val of Object.values(example.inputs)) {
      if (Array.isArray(val)) out.push(...val);
      else out.push(val);
    }
    return out;
  }
  return example.input ? [example.input] : [];
}

export function exampleInputFingerprint(example: Example): string {
  if (example.inputs) {
    const map: Record<string, unknown> = {};
    for (const [port, val] of Object.entries(example.inputs)) {
      map[port] = Array.isArray(val) ? val.map((asset) => asset.sha256) : val.sha256;
    }
    return canonicalJson(map);
  }
  return example.input?.sha256 ?? '';
}

export function refKey(ref: { id: string; version: string }): string {
  return `${ref.id}@${ref.version}`;
}

export function defaultVersion(catalog: Catalog, toolId: string): string | undefined {
  return catalog.documents.toolIndex.find((entry) => entry.id === toolId)?.defaultVersion;
}

export function toolVersions(catalog: Catalog, toolId: string): ToolVersion[] {
  return catalog.snapshot.tools.filter((tool) => tool.ref.id === toolId);
}

export function findTool(catalog: Catalog, toolId: string, version: string): ToolVersion | undefined {
  return catalog.snapshot.tools.find((tool) => tool.ref.id === toolId && tool.ref.version === version);
}

export function artifactFor(catalog: Catalog, id: string | undefined): Artifact | undefined {
  return id ? catalog.snapshot.artifacts.find((artifact) => artifact.id === id) : undefined;
}

export function exampleIsRunnable(example: Example, artifact: Artifact | undefined): boolean {
  if (!example.executableArtifactId || !artifact || artifact.id !== example.executableArtifactId) return false;
  const inputs = exampleInputAssets(example);
  if (inputs.length === 0) return false;
  if (artifact.asset.redistribution !== 'allowed' || inputs.some((asset) => asset.redistribution !== 'allowed')) return false;
  if (example.expected && example.expected.redistribution !== 'allowed') return false;
  const adapter = example.executableArtifactId ? implementedAdapters[artifact.demoAdapterId ?? ''] : undefined;
  if (!adapter || !artifact.demoAdapterId) return false;
  return artifact.interface === adapter.abi && adapter.targets.includes(artifact.target);
}

export function versionIsRunnable(catalog: Catalog, tool: ToolVersion): boolean {
  return catalog.snapshot.examples.some((example) => {
    if (refKey(example.subject) !== refKey(tool.ref)) return false;
    return exampleIsRunnable(example, artifactFor(catalog, example.executableArtifactId));
  });
}

export type ToolFilters = {
  query: string;
  domain: string;
  kind: string;
  maturity: string;
  demo: string;
  target: string;
};

export function filterTools(catalog: Catalog, filters: ToolFilters): ToolVersion[] {
  const query = filters.query.trim().toLowerCase();
  const targets = targetsByTool(catalog);
  const matched = catalog.snapshot.tools.filter((tool) => {
    if (filters.domain && tool.domain !== filters.domain) return false;
    if (filters.kind && tool.kind !== filters.kind) return false;
    if (filters.maturity && tool.maturity !== filters.maturity) return false;
    const runnable = versionIsRunnable(catalog, tool);
    if (filters.demo === 'runnable' && !runnable) return false;
    if (filters.demo === 'unavailable' && runnable) return false;
    if (filters.target && !targets.get(refKey(tool.ref))?.has(filters.target)) return false;
    return query.length === 0 || scoreTool(tool, query) > 0;
  });
  matched.sort((left, right) => {
    if (query) {
      const delta = scoreTool(right, query) - scoreTool(left, query);
      if (delta !== 0) return delta;
    }
    return left.name.localeCompare(right.name) || left.ref.version.localeCompare(right.ref.version, undefined, { numeric: true });
  });
  return matched;
}

export function catalogTargets(catalog: Catalog): string[] {
  return [...new Set(catalog.snapshot.artifacts.map((artifact) => artifact.target))].sort();
}

export function catalogDomains(catalog: Catalog): string[] {
  return [...new Set(catalog.snapshot.tools.map((tool) => tool.domain))].sort();
}

function targetsByTool(catalog: Catalog): Map<string, Set<string>> {
  const map = new Map<string, Set<string>>();
  for (const artifact of catalog.snapshot.artifacts) {
    const key = refKey(artifact.subject);
    const set = map.get(key) ?? new Set<string>();
    set.add(artifact.target);
    map.set(key, set);
  }
  return map;
}

function scoreTool(tool: ToolVersion, query: string): number {
  const name = tool.name.toLowerCase();
  if (name === query) return 100;
  if (name.startsWith(query)) return 80;
  if (name.includes(query)) return 70;
  if (tool.tags.some((tag) => tag.toLowerCase() === query)) return 60;
  if (tool.summary.toLowerCase().includes(query)) return 50;
  if (tool.domain.toLowerCase().includes(query) || tool.kind.includes(query)) return 40;
  const ports = [...tool.inputs, ...tool.outputs];
  if (ports.some((port) => port.name.toLowerCase().includes(query) || port.type.id.toLowerCase().includes(query))) return 30;
  if (tool.tags.some((tag) => tag.toLowerCase().includes(query))) return 20;
  return 0;
}

export type ExpectationChoice =
  | { kind: 'compare'; exampleId: string; asset: Asset; policyId: string }
  | { kind: 'not-applicable'; summary: string }
  | { kind: 'unavailable'; summary: string };

export function selectExpectation(
  examples: Example[],
  defaults: Record<string, unknown>,
  selected: Example,
  config: Record<string, unknown>,
): ExpectationChoice {
  const current = canonicalJson(config);
  const selectedResolved = canonicalJson({ ...defaults, ...selected.config });
  if (current === selectedResolved) return expectationFromExample(selected, 'This example has no published expected output.');
  const selectedFingerprint = exampleInputFingerprint(selected);
  const matches = examples.filter(
    (example) =>
      exampleInputFingerprint(example) === selectedFingerprint
      && canonicalJson({ ...defaults, ...example.config }) === current
      && example.expected,
  );
  const hashes = [...new Set(matches.map((example) => example.expected?.sha256))];
  const policies = [...new Set(matches.map((example) => example.comparisonPolicyRef))];
  if (matches.length === 0) {
    return {
      kind: 'not-applicable',
      summary: 'Configuration does not match a published expected output. The site did not compute a new expected result.',
    };
  }
  if (hashes.length !== 1 || policies.length !== 1) {
    return {
      kind: 'unavailable',
      summary: 'More than one published expected output matches this configuration. Comparison is unavailable.',
    };
  }
  return expectationFromExample(matches[0], 'This example has no published expected output.');
}

function expectationFromExample(example: Example, emptySummary: string): ExpectationChoice {
  if (!example.expected) return { kind: 'not-applicable', summary: emptySummary };
  if (!example.comparisonPolicyRef) {
    return { kind: 'unavailable', summary: 'No comparison policy is declared for this expected output.' };
  }
  return { kind: 'compare', exampleId: example.id, asset: example.expected, policyId: example.comparisonPolicyRef };
}

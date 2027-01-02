import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { canonicalJson, sha256Hex } from './hash.ts';
import {
  catalogAssetUrl,
  catalogUrl,
  normalizeBasePath,
  routerBasename,
  validateCatalog,
} from './validate.ts';

// The test catalog: real tools plus the labeled development fixtures.
const fixtureCatalogDir = fileURLToPath(new URL('../../e2e/fixture-public/catalog/', import.meta.url));
// The shipped catalog: real tools and recipes only.
const shippedCatalogDir = fileURLToPath(new URL('../../public/catalog/', import.meta.url));

function loadFiles(catalogDir: string): Map<string, Uint8Array> {
  const files = new Map<string, Uint8Array>();
  const visit = (directory: string) => {
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      const full = join(directory, entry.name);
      if (entry.isDirectory()) visit(full);
      else {
          const root = catalogDir.replace(/\/$/, '');
          files.set(full.slice(root.length + 1).replaceAll('\\', '/'), new Uint8Array(readFileSync(full)));
        }
    }
  };
  visit(join(catalogDir, 'assets'));
  return files;
}

async function loadCatalog(catalogDir = fixtureCatalogDir) {
  const snapshot = JSON.parse(readFileSync(join(catalogDir, 'snapshot.json'), 'utf8'));
  const documents = JSON.parse(readFileSync(join(catalogDir, 'documents.json'), 'utf8'));
  return { snapshot, documents, files: loadFiles(catalogDir) };
}

describe('shipped catalog', () => {
  it('accepts the sealed snapshot and its asset bytes', async () => {
    const { snapshot, documents, files } = await loadCatalog(shippedCatalogDir);
    const result = await validateCatalog(snapshot, documents, files);
    expect(result.ok ? [] : result.errors).toEqual([]);
  });

  it('ships no development fixture records or assets', async () => {
    const { snapshot, documents, files } = await loadCatalog(shippedCatalogDir);
    const isFixture = (id: string) => id.startsWith('dev.') || id.startsWith('fixture.');
    expect(snapshot.tools.map((tool: { ref: { id: string } }) => tool.ref.id).filter(isFixture)).toEqual([]);
    expect(documents.recipes.map((recipe: { ref: { id: string } }) => recipe.ref.id).filter(isFixture)).toEqual([]);
    expect([...files.keys()].filter((path) => isFixture(path.split('/')[1] ?? ''))).toEqual([]);
  });

  it('publishes official v1.8.0 release snapshot with 44 released 1.0.0 tools, 14 experimental 0.1.0 Goal 5–6 tools, and 19 curated recipes', async () => {
    const { snapshot, documents } = await loadCatalog(shippedCatalogDir);
    expect(snapshot.snapshotId).toBe('v1.8.0');

    const releasedTools = snapshot.tools.filter((tool: { maturity: string }) => tool.maturity === 'released');
    const experimentalTools = snapshot.tools.filter((tool: { maturity: string }) => tool.maturity === 'experimental');
    expect(releasedTools).toHaveLength(44);
    expect(releasedTools.every((tool: { ref: { version: string } }) => tool.ref.version === '1.0.0')).toBe(true);
    expect(experimentalTools.map((tool: { ref: { id: string; version: string } }) => `${tool.ref.id}@${tool.ref.version}`)).toEqual([
      'moonwater.bam-bin-counts@0.1.0',
      'moonwater.bam-longread-qc@0.1.0',
      'moonwater.bam-merge@0.1.0',
      'moonwater.bam-sort@0.1.0',
      'moonwater.bam-time-slice@0.1.0',
      'moonwater.bed-subtract@0.1.0',
      'moonwater.fasta-index@0.1.0',
      'moonwater.linear-infer@0.1.0',
      'moonwater.mod-pileup-to-features@0.1.0',
      'moonwater.tabix-index@0.1.0',
      'moonwater.tree-infer@0.1.0',
      'moonwater.vcf-concat@0.1.0',
      'moonwater.vcf-phase-stats@0.1.0',
      'moonwater.vcf-query@0.1.0',
    ]);

    const releasedRecipes = documents.recipes.filter((recipe: { maturity: string }) => recipe.maturity === 'released');
    const experimentalRecipes = documents.recipes.filter((recipe: { maturity: string }) => recipe.maturity === 'experimental');
    expect(releasedRecipes).toHaveLength(17);
    expect(releasedRecipes.every((recipe: { ref: { version: string } }) => recipe.ref.version === '1.0.0')).toBe(true);
    expect(
      experimentalRecipes.map((recipe: { ref: { id: string; version: string } }) => `${recipe.ref.id}@${recipe.ref.version}`),
    ).toEqual([
      'moonwater.longread-oncology-methylation-byow@0.1.0',
      'moonwater.shallow-wgs-cfdna-preflight@0.1.0',
    ]);
  });
});

describe('test catalog with development fixtures', () => {
  it('accepts the sealed snapshot and its asset bytes', async () => {
    const { snapshot, documents, files } = await loadCatalog();
    const result = await validateCatalog(snapshot, documents, files);
    expect(result.ok ? [] : result.errors).toEqual([]);
  });

  it('rejects an unknown schema version', async () => {
    const { snapshot, documents } = await loadCatalog();
    snapshot.schemaVersion = '9';
    const result = await validateCatalog(snapshot, documents);
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.errors.join('\n')).toContain('schemaVersion must be "1"');
  });

  it('rejects a released tool in a development snapshot', async () => {
    const { snapshot, documents } = await loadCatalog();
    snapshot.tools[0].maturity = 'released';
    const result = await validateCatalog(snapshot, documents);
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.errors.join('\n')).toContain('released');
  });

  it('rejects a bad digest, a parent path, and a remote URL', async () => {
    const { snapshot, documents } = await loadCatalog();
    snapshot.artifacts[0].asset.sha256 = 'not-a-hash';
    snapshot.artifacts[0].asset.path = '../secret.wasm';
    const result = await validateCatalog(snapshot, documents);
    expect(result.ok).toBe(false);
    if (!result.ok) {
      expect(result.errors.join('\n')).toContain('SHA-256');
      expect(result.errors.join('\n')).toContain('parent');
    }
    snapshot.artifacts[0].asset.path = 'https://example.test/module.wasm';
    snapshot.artifacts[0].asset.sha256 = 'a'.repeat(64);
    const remote = await validateCatalog(snapshot, documents);
    expect(remote.ok).toBe(false);
    if (!remote.ok) expect(remote.errors.join('\n')).toContain('URL scheme');
  });

  it('rejects evidence attached to the wrong version', async () => {
    const { snapshot, documents } = await loadCatalog();
    snapshot.evidence[0].subject = { id: 'fixture.plan-only', version: '0.1.0' };
    const result = await validateCatalog(snapshot, documents);
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.errors.join('\n')).toContain('subject');
  });

  it('rejects an invalid default and a duplicate id', async () => {
    const { snapshot, documents } = await loadCatalog();
    snapshot.tools[0].resolvedDefaults.op = 'not-an-op';
    const defaults = await validateCatalog(snapshot, documents);
    expect(defaults.ok).toBe(false);
    const { snapshot: again, documents: docs } = await loadCatalog();
    again.examples[1].id = again.examples[0].id;
    const duplicate = await validateCatalog(again, docs);
    expect(duplicate.ok).toBe(false);
    if (!duplicate.ok) expect(duplicate.errors.join('\n')).toContain('duplicates');
  });

  it('rejects bytes that do not match the published hash', async () => {
    const { snapshot, documents, files } = await loadCatalog();
    const first = snapshot.examples[0];
    const path = (first.input?.path ?? (Object.values(first.inputs)[0] as { path: string }).path) as string;
    files.set(path, new Uint8Array([1, 2, 3]));
    const result = await validateCatalog(snapshot, documents, files);
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.errors.join('\n')).toContain('hash');
  });

  it('validates multi-input example ports and rejects missing or undeclared ports', async () => {
    const { snapshot, documents } = await loadCatalog();
    const multiEx = snapshot.examples.find((ex: { inputs?: Record<string, unknown> }) => Boolean(ex.inputs));
    if (!multiEx) return;
    const [firstPort, secondPort] = Object.keys(multiEx.inputs).sort();
    expect(firstPort).toBeTruthy();
    expect(secondPort).toBeTruthy();

    const missingPort = structuredClone(snapshot);
    const targetMissing = missingPort.examples.find((ex: { id: string }) => ex.id === multiEx.id);
    delete targetMissing.inputs[secondPort];
    const missingRes = await validateCatalog(missingPort, documents);
    expect(missingRes.ok).toBe(false);
    if (!missingRes.ok) expect(missingRes.errors.join('\n')).toContain(`missing required input port ${secondPort}`);

    const extraPort = structuredClone(snapshot);
    const targetExtra = extraPort.examples.find((ex: { id: string }) => ex.id === multiEx.id);
    targetExtra.inputs.__undeclared = structuredClone(targetExtra.inputs[firstPort]);
    const extraRes = await validateCatalog(extraPort, documents);
    expect(extraRes.ok).toBe(false);
    if (!extraRes.ok) expect(extraRes.errors.join('\n')).toContain('undeclared input port __undeclared');

    const bothInputs = structuredClone(snapshot);
    const targetBoth = bothInputs.examples.find((ex: { id: string }) => ex.id === multiEx.id);
    targetBoth.input = structuredClone(targetBoth.inputs[firstPort]);
    const bothRes = await validateCatalog(bothInputs, documents);
    expect(bothRes.ok).toBe(false);
    if (!bothRes.ok) expect(bothRes.errors.join('\n')).toContain('exactly one of input or inputs');
  });

  it('hashes the known abc vector and canonical config', async () => {
    expect(await sha256Hex(new TextEncoder().encode('abc'))).toBe('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
    const { snapshot } = await loadCatalog();
    const example = snapshot.examples.find((item: { id: string }) => item.id === 'ex-census-exact');
    const evidence = snapshot.evidence.find((item: { id: string }) => item.id === 'ev-census-exact');
    expect(await sha256Hex(new TextEncoder().encode(canonicalJson(example.config)))).toBe(evidence.configSha256);
  });

  it('rejects a malformed complexity declaration', async () => {
    const { snapshot, documents } = await loadCatalog();
    const seqStats = snapshot.tools.find((item: { ref: { id: string } }) => item.ref.id === 'moonwater.seq-stats');
    const doc = documents.documentation.find((item: { id: string }) => item.id === seqStats.documentationRef);
    doc.complexity = { time: 'O(B)', space: '', variables: [], note: 'incomplete' };
    const result = await validateCatalog(snapshot, documents);
    expect(result.ok).toBe(false);
    if (!result.ok) {
      expect(result.errors.join('\n')).toContain('complexity.space');
      expect(result.errors.join('\n')).toContain('complexity.variables');
    }
  });

  it('validates measured benchmarks and requires result on measured status', async () => {
    const { snapshot, documents } = await loadCatalog();
    const bench = documents.benchmarks[0];
    bench.status = 'measured';
    bench.result = '142.3 MB/s median';
    bench.peakMemory = '4.2 MiB median RSS';
    bench.artifactSize = '68.1 KiB .wasm';
    const valid = await validateCatalog(snapshot, documents);
    expect(valid.ok ? [] : valid.errors).toEqual([]);

    delete bench.result;
    const missingResult = await validateCatalog(snapshot, documents);
    expect(missingResult.ok).toBe(false);
    if (!missingResult.ok) {
      expect(missingResult.errors.join('\n')).toContain('result');
    }
  });

  it('validates documentation dataFlow profiles and enforces tool.inputs port parity', async () => {
    const { snapshot, documents } = await loadCatalog();
    const bedMap = snapshot.tools.find((item: { ref: { id: string } }) => item.ref.id === 'moonwater.bed-map');
    const validSample = structuredClone({ snapshot, documents });
    const validDoc = validSample.documents.documentation.find((item: { id: string }) => item.id === bedMap.documentationRef);
    if (!validDoc.dataFlow) {
      validDoc.dataFlow = {
        memoryClass: 'O(targets)-bounded-state',
        inputPorts: [
          { port: 'targets', role: 'materialize-index' },
          { port: 'values', role: 'stream-probe' },
        ],
        emission: 'on-port-eof',
        pipelineBreaker: true,
        volumeProfile: 'preserving',
        computeWeight: 'moderate',
        hostGuidance: 'Drain targets first then stream values.',
      };
    }
    const okRes = await validateCatalog(validSample.snapshot, validSample.documents);
    expect(okRes.ok ? [] : okRes.errors).toEqual([]);

    const badEnum = structuredClone({ snapshot, documents });
    const badDoc = badEnum.documents.documentation.find((item: { id: string }) => item.id === bedMap.documentationRef);
    badDoc.dataFlow = {
      ...validDoc.dataFlow,
      computeWeight: 'extreme',
    };
    const enumRes = await validateCatalog(badEnum.snapshot, badEnum.documents);
    expect(enumRes.ok).toBe(false);
    if (!enumRes.ok) {
      expect(enumRes.errors.join('\n')).toContain('computeWeight');
    }

    const badPorts = structuredClone({ snapshot, documents });
    const badPortDoc = badPorts.documents.documentation.find((item: { id: string }) => item.id === bedMap.documentationRef);
    badPortDoc.dataFlow = {
      ...validDoc.dataFlow,
      inputPorts: [{ port: 'targets', role: 'materialize-index' }],
    };
    const portRes = await validateCatalog(badPorts.snapshot, badPorts.documents);
    expect(portRes.ok).toBe(false);
    if (!portRes.ok) {
      expect(portRes.errors.join('\n')).toContain('missing declared input port "values"');
    }
  });
});

describe('catalog base URL helpers', () => {
  it('normalizes root and subpath base URLs consistently', () => {
    expect(normalizeBasePath('/')).toBe('/');
    expect(normalizeBasePath('')).toBe('/');
    expect(normalizeBasePath('/Moonwater/')).toBe('/Moonwater/');
    expect(normalizeBasePath('/Moonwater')).toBe('/Moonwater/');
    expect(normalizeBasePath('Moonwater')).toBe('/Moonwater/');
  });

  it('derives React Router basename for root and subpaths', () => {
    expect(routerBasename('/')).toBeUndefined();
    expect(routerBasename('')).toBeUndefined();
    expect(routerBasename('/Moonwater/')).toBe('/Moonwater');
    expect(routerBasename('/Moonwater')).toBe('/Moonwater');
  });

  it('builds catalogUrl and catalogAssetUrl under root and subpath bases', () => {
    expect(catalogUrl('snapshot.json', '/')).toBe('/catalog/snapshot.json');
    expect(catalogUrl('documents.json', '/')).toBe('/catalog/documents.json');
    expect(catalogAssetUrl('assets/foo.wasm', '/')).toBe('/catalog/assets/foo.wasm');

    expect(catalogUrl('snapshot.json', '/Moonwater/')).toBe('/Moonwater/catalog/snapshot.json');
    expect(catalogUrl('documents.json', '/Moonwater/')).toBe('/Moonwater/catalog/documents.json');
    expect(catalogAssetUrl('assets/foo.wasm', '/Moonwater/')).toBe('/Moonwater/catalog/assets/foo.wasm');

    expect(catalogUrl('snapshot.json', '/Moonwater')).toBe('/Moonwater/catalog/snapshot.json');
    expect(catalogAssetUrl('assets/foo.wasm', '/Moonwater')).toBe('/Moonwater/catalog/assets/foo.wasm');
  });

  it('still rejects unsafe catalog paths regardless of base URL', () => {
    expect(() => catalogUrl('../secret.json', '/Moonwater/')).toThrow(/Unsafe catalog path/);
    expect(() => catalogAssetUrl('/etc/passwd', '/Moonwater/')).toThrow(/Unsafe catalog path/);
    expect(() => catalogAssetUrl('https://example.test/a.wasm', '/')).toThrow(/Unsafe catalog path/);
  });

  it('seals valid documentation.dataFlow profiles onto all 58 tools in public catalog', async () => {
    type DocEntry = { id: string; dataFlow?: { inputPorts: Array<{ port: string }> } };
    type ToolEntry = { documentationRef: string; inputs: Array<{ name: string }> };
    const { snapshot, documents } = await loadCatalog(shippedCatalogDir);
    expect(snapshot.tools.length).toBe(58);
    const docs = (documents.documentation ?? []) as DocEntry[];
    const docById = new Map<string, DocEntry>(docs.map((doc) => [doc.id, doc]));
    for (const tool of snapshot.tools as ToolEntry[]) {
      const doc = docById.get(tool.documentationRef);
      expect(doc).toBeDefined();
      expect(doc?.dataFlow).toBeDefined();
      const dfPorts = [...(doc?.dataFlow?.inputPorts.map((p) => p.port) ?? [])].sort();
      const declPorts = [...tool.inputs.map((p) => p.name)].sort();
      expect(dfPorts).toEqual(declPorts);
    }
  });
});

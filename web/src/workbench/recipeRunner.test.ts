import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { canonicalJson } from '../catalog/hash.ts';
import type { Catalog, CatalogSnapshot, Documents, Recipe } from '../catalog/types.ts';
import { WorkbenchError } from './errors.ts';
import { sitePolicy } from './policy.ts';
import {
  RecipeTimeoutError,
  createAdapterStepExecutor,
  formatByteCount,
  formatDurationMs,
  recipeInputPresets,
  resolveRecipePipeline,
  runRecipePipeline,
  tryFormatJson,
  type RecipeRunState,
} from './recipeRunner.ts';

const publicCatalogDir = fileURLToPath(new URL('../../public/catalog/', import.meta.url));
const fixtureCatalogDir = fileURLToPath(new URL('../../e2e/fixture-public/catalog/', import.meta.url));
const fastqQcBundlePath = fileURLToPath(new URL('../../../recipes/fastq-qc-bundle.json', import.meta.url));

function loadCatalog(dir: string): Catalog {
  const snapshot = JSON.parse(readFileSync(join(dir, 'snapshot.json'), 'utf8')) as CatalogSnapshot;
  const documents = JSON.parse(readFileSync(join(dir, 'documents.json'), 'utf8')) as Documents;
  return { snapshot, documents };
}

function loadDiskModule(dir: string) {
  return async (artifact: { asset: { path: string } }) => {
    const buffer = readFileSync(join(dir, artifact.asset.path));
    return new Uint8Array(buffer.buffer.slice(buffer.byteOffset, buffer.byteOffset + buffer.byteLength));
  };
}

function findRecipe(catalog: Catalog, id: string): Recipe {
  const recipe = catalog.documents.recipes.find((item) => item.ref.id === id);
  if (!recipe) throw new Error(`Recipe ${id} not found in test catalog`);
  return recipe;
}

function loadFastqQcBundleRecipe(catalog: Catalog): Recipe {
  return (
    catalog.documents.recipes.find((item) => item.ref.id === 'moonwater.fastq-qc-bundle')
    ?? (JSON.parse(readFileSync(fastqQcBundlePath, 'utf8')) as Recipe)
  );
}

describe('resolveRecipePipeline', () => {
  const publicCatalog = loadCatalog(publicCatalogDir);
  const fixtureCatalog = loadCatalog(fixtureCatalogDir);

  it('resolves all shipped linear moonwater-abi-v1 recipes in topological order', () => {
    const filterAndStats = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-and-stats'));
    expect(filterAndStats.ok).toBe(true);
    if (filterAndStats.ok) {
      expect(filterAndStats.topology).toBe('linear');
      expect(filterAndStats.steps.map((s) => s.stepId)).toEqual(['filter', 'stats']);
      expect(filterAndStats.steps[0].outgoingEdge).toEqual({
        fromPort: 'filtered',
        toStep: 'stats',
        toPort: 'sequences',
      });
      expect(filterAndStats.steps[1].incomingEdge).toEqual({
        fromStep: 'filter',
        fromPort: 'filtered',
        toPort: 'sequences',
      });
    }

    const filterAndKmer = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-and-kmer'));
    expect(filterAndKmer.ok).toBe(true);
    if (filterAndKmer.ok) {
      expect(filterAndKmer.topology).toBe('linear');
      expect(filterAndKmer.steps.map((s) => s.stepId)).toEqual(['filter', 'kmer']);
    }

    const threeStep = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-revcomp-stats'));
    expect(threeStep.ok).toBe(true);
    if (threeStep.ok) {
      expect(threeStep.topology).toBe('linear');
      expect(threeStep.steps.map((s) => s.stepId)).toEqual(['filter', 'revcomp', 'stats']);
    }
  });

  it('resolves single-pass fan-out tree moonwater.fastq-qc-bundle in deterministic topological order', () => {
    const bundleRecipe = loadFastqQcBundleRecipe(publicCatalog);
    const plan = resolveRecipePipeline(publicCatalog, bundleRecipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    expect(plan.topology).toBe('fanout');
    expect(plan.steps.map((s) => s.stepId)).toEqual(['filter', 'stats', 'qual', 'kmer']);
    expect(plan.sinkStepIds).toEqual(['stats', 'qual', 'kmer']);
    expect(plan.steps[0].outgoingEdge).toBeUndefined();
    expect(plan.steps[0].outgoingEdges).toEqual([
      { fromPort: 'filtered', toStep: 'stats', toPort: 'sequences' },
      { fromPort: 'filtered', toStep: 'qual', toPort: 'reads' },
      { fromPort: 'filtered', toStep: 'kmer', toPort: 'sequences' },
    ]);
    expect(plan.steps[0].isSink).toBe(false);
    expect(plan.steps.slice(1).every((step) => step.isSink && step.incomingEdge?.fromStep === 'filter')).toBe(true);

    // Format-matching FASTQ preset must be prioritized first.
    const presets = recipeInputPresets(publicCatalog, plan.steps);
    expect(presets.length).toBeGreaterThanOrEqual(2);
    expect(presets[0].exampleId).toBe('ex-seq-filter-fastq');
    expect(presets[0].matchesFirstStepFormat).toBe(true);
  });

  it('reorders steps using edges when recipe.steps is not listed in execution order', () => {
    const base = findRecipe(publicCatalog, 'moonwater.filter-revcomp-stats');
    const reversed: Recipe = {
      ...base,
      steps: [...base.steps].reverse(),
      edges: [...base.edges].reverse(),
    };
    const plan = resolveRecipePipeline(publicCatalog, reversed);
    expect(plan.ok).toBe(true);
    if (plan.ok) {
      expect(plan.steps.map((s) => s.stepId)).toEqual(['filter', 'revcomp', 'stats']);
    }
  });

  it('rejects non-compatible recipes with an honest reason', () => {
    const base = findRecipe(publicCatalog, 'moonwater.filter-and-stats');
    for (const composition of ['incompatible', 'not-checked', 'unknown'] as const) {
      const plan = resolveRecipePipeline(publicCatalog, { ...base, composition });
      expect(plan.ok).toBe(false);
      if (!plan.ok) expect(plan.reason).toContain(composition);
    }
  });

  it('rejects recipes whose steps lack redistributable moonwater-abi-v1 browser WASM artifacts', () => {
    const fixtureRecipe = findRecipe(fixtureCatalog, 'fixture.linear-notes');
    const plan = resolveRecipePipeline(fixtureCatalog, fixtureRecipe);
    expect(plan.ok).toBe(false);
    if (!plan.ok) expect(plan.reason).toContain('moonwater-abi-v1');

    // Restricted redistribution must also be refused.
    const restrictedCatalog: Catalog = {
      ...publicCatalog,
      snapshot: {
        ...publicCatalog.snapshot,
        artifacts: publicCatalog.snapshot.artifacts.map((artifact) =>
          artifact.id === 'art-seq-stats-wasm'
            ? { ...artifact, asset: { ...artifact.asset, redistribution: 'restricted' as const } }
            : artifact,
        ),
      },
    };
    const restrictedPlan = resolveRecipePipeline(restrictedCatalog, findRecipe(publicCatalog, 'moonwater.filter-and-stats'));
    expect(restrictedPlan.ok).toBe(false);
    if (!restrictedPlan.ok) expect(restrictedPlan.reason).toContain('stats');
  });

  it('rejects diamond DAGs, raw-bytes fan-out sinks, cycles, disconnected steps, self-loops, and port mismatches', () => {
    const base = findRecipe(publicCatalog, 'moonwater.filter-revcomp-stats');

    // Multi-sink fan-out with raw `bytes` terminal sink (revcomp) must be rejected.
    const bytesFanout: Recipe = {
      ...base,
      edges: [
        { fromStep: 'filter', fromPort: 'filtered', toStep: 'revcomp', toPort: 'sequences' },
        { fromStep: 'filter', fromPort: 'filtered', toStep: 'stats', toPort: 'sequences' },
      ],
    };
    const bytesFanoutPlan = resolveRecipePipeline(publicCatalog, bytesFanout);
    expect(bytesFanoutPlan.ok).toBe(false);
    if (!bytesFanoutPlan.ok) expect(bytesFanoutPlan.reason).toContain('raw bytes');

    // Diamond / fan-in DAG (2 incoming edges to stats) must be rejected.
    const diamond: Recipe = {
      ...base,
      edges: [
        { fromStep: 'filter', fromPort: 'filtered', toStep: 'revcomp', toPort: 'sequences' },
        { fromStep: 'filter', fromPort: 'filtered', toStep: 'stats', toPort: 'sequences' },
        { fromStep: 'revcomp', fromPort: 'revcomp', toStep: 'stats', toPort: 'sequences' },
      ],
    };
    const diamondPlan = resolveRecipePipeline(publicCatalog, diamond);
    expect(diamondPlan.ok).toBe(false);
    if (!diamondPlan.ok) expect(diamondPlan.reason).toContain('Fan-in / diamond');

    // FASTA seq-filter wired into FASTQ-only seq-qual.reads must be rejected.
    const bundleRecipe = loadFastqQcBundleRecipe(publicCatalog);
    const fastaToQual: Recipe = {
      ...bundleRecipe,
      steps: bundleRecipe.steps.map((step) =>
        step.id === 'filter' ? { ...step, config: { ...step.config, format: 'fasta' } } : step,
      ),
    };
    const fastaToQualPlan = resolveRecipePipeline(publicCatalog, fastaToQual);
    expect(fastaToQualPlan.ok).toBe(false);
    if (!fastaToQualPlan.ok) expect(fastaToQualPlan.reason).toContain('mismatched port type or semantic contract');

    // Cycle (filter -> revcomp -> filter)
    const cyclic: Recipe = {
      ...base,
      steps: base.steps.slice(0, 2),
      edges: [
        { fromStep: 'filter', fromPort: 'filtered', toStep: 'revcomp', toPort: 'sequences' },
        { fromStep: 'revcomp', fromPort: 'revcomp', toStep: 'filter', toPort: 'sequences' },
      ],
    };
    const cyclePlan = resolveRecipePipeline(publicCatalog, cyclic);
    expect(cyclePlan.ok).toBe(false);
    if (!cyclePlan.ok) expect(cyclePlan.reason).toContain('cycle');

    // Disconnected (missing second edge)
    const disconnected: Recipe = {
      ...base,
      edges: [base.edges[0]],
    };
    const disconnectedPlan = resolveRecipePipeline(publicCatalog, disconnected);
    expect(disconnectedPlan.ok).toBe(false);
    if (!disconnectedPlan.ok) expect(disconnectedPlan.reason).toContain('disconnected');

    // Self-loop
    const selfLoop: Recipe = {
      ...base,
      steps: [base.steps[0]],
      edges: [{ fromStep: 'filter', fromPort: 'filtered', toStep: 'filter', toPort: 'sequences' }],
    };
    const selfLoopPlan = resolveRecipePipeline(publicCatalog, selfLoop);
    expect(selfLoopPlan.ok).toBe(false);
    if (!selfLoopPlan.ok) expect(selfLoopPlan.reason).toContain('self-loop');

    // Invalid port name
    const badPort: Recipe = {
      ...base,
      edges: [
        { fromStep: 'filter', fromPort: 'nonexistent', toStep: 'revcomp', toPort: 'sequences' },
        base.edges[1],
      ],
    };
    const badPortPlan = resolveRecipePipeline(publicCatalog, badPort);
    expect(badPortPlan.ok).toBe(false);
    if (!badPortPlan.ok) expect(badPortPlan.reason).toContain('declared tool ports');
  });

  it('orders sample input presets so format-matching positive fixtures come first', () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-and-stats'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;
    const presets = recipeInputPresets(publicCatalog, plan.steps);
    expect(presets.length).toBeGreaterThanOrEqual(2);
    expect(presets[0].exampleId).toBe('ex-seq-filter-fasta');
    expect(presets[0].matchesFirstStepFormat).toBe(true);
    expect(presets[0].hasExpectedOutput).toBe(true);
  });
});

describe('runRecipePipeline (mocked step executor)', () => {
  const publicCatalog = loadCatalog(publicCatalogDir);
  const threeStepPlan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-revcomp-stats'));
  if (!threeStepPlan.ok) throw new Error('Expected filter-revcomp-stats to resolve');
  const steps = threeStepPlan.steps;

  it('chains exact bytes across 3 steps, records sizes and timings, and emits progress snapshots', async () => {
    let clock = 100;
    const now = () => {
      clock += 5;
      return clock;
    };
    const seenCalls: { stepId: string; input: string }[] = [];
    const updates: RecipeRunState[] = [];

    const result = await runRecipePipeline(steps, new TextEncoder().encode('init'), {
      now,
      loadModule: async (artifact) => new TextEncoder().encode(`wasm:${artifact.id}`),
      executeStep: async ({ step, inputBytes }) => {
        const text = new TextDecoder().decode(inputBytes);
        seenCalls.push({ stepId: step.stepId, input: text });
        return {
          outputBytes: new TextEncoder().encode(`${text}|${step.stepId}`),
          warnings: [],
        };
      },
      onUpdate: (snapshot) => updates.push(snapshot),
    });

    expect(result.phase).toBe('completed');
    expect(seenCalls).toEqual([
      { stepId: 'filter', input: 'init' },
      { stepId: 'revcomp', input: 'init|filter' },
      { stepId: 'stats', input: 'init|filter|revcomp' },
    ]);
    expect(new TextDecoder().decode(result.finalOutputBytes)).toBe('init|filter|revcomp|stats');
    expect(result.inputBytes).toBe(4);
    expect(result.steps.map((s) => s.status)).toEqual(['ok', 'ok', 'ok']);
    expect(result.steps.map((s) => [s.inputBytes, s.outputBytes])).toEqual([
      [4, 11],
      [11, 19],
      [19, 25],
    ]);
    expect(result.steps.every((s) => typeof s.elapsedMs === 'number' && s.elapsedMs > 0)).toBe(true);
    expect(result.steps.every((s) => typeof s.outputSha256 === 'string' && s.outputSha256.length === 64)).toBe(true);
    expect(result.finalOutputSha256).toBe(result.steps[2].outputSha256);
    expect(updates[0].phase).toBe('preparing');
    expect(updates[updates.length - 1].phase).toBe('completed');
  });

  it('fails fast when step 2 fails and does not invoke step 3', async () => {
    const executed: string[] = [];
    const result = await runRecipePipeline(steps, new TextEncoder().encode('>a\nACGTU\n'), {
      loadModule: async () => new Uint8Array([0, 97, 115, 109]),
      executeStep: async ({ step, inputBytes }) => {
        executed.push(step.stepId);
        if (step.stepId === 'revcomp') {
          throw new WorkbenchError('input', 'Scientific input error. Invalid DNA byte U.');
        }
        return { outputBytes: inputBytes, warnings: [] };
      },
    });

    expect(executed).toEqual(['filter', 'revcomp']);
    expect(result.phase).toBe('failed');
    expect(result.failedStepId).toBe('revcomp');
    expect(result.failure).toBe('input');
    expect(result.steps[0].status).toBe('ok');
    expect(result.steps[1].status).toBe('error');
    expect(result.steps[1].failure).toBe('input');
    expect(result.steps[1].errorMessage).toContain('Invalid DNA byte U');
    expect(result.steps[2].status).toBe('idle');
    expect(result.finalOutputBytes).toBeUndefined();
  });

  it('enforces the 5 MiB browser input limit on initial input and intermediate step outputs', async () => {
    const oversized = new Uint8Array(sitePolicy.maxInputBytes + 1);
    const initialRejected = await runRecipePipeline(steps, oversized, {
      loadModule: async () => new Uint8Array(8),
      executeStep: async () => {
        throw new Error('should not run');
      },
    });
    expect(initialRejected.phase).toBe('failed');
    expect(initialRejected.failure).toBe('limit');
    expect(initialRejected.summary).toContain('5 MiB');

    const executed: string[] = [];
    const intermediateRejected = await runRecipePipeline(steps, new TextEncoder().encode('ok'), {
      loadModule: async () => new Uint8Array(8),
      executeStep: async ({ step }) => {
        executed.push(step.stepId);
        return { outputBytes: new Uint8Array(sitePolicy.maxInputBytes + 1), warnings: [] };
      },
    });
    expect(executed).toEqual(['filter']);
    expect(intermediateRejected.phase).toBe('failed');
    expect(intermediateRejected.failedStepId).toBe('revcomp');
    expect(intermediateRejected.failure).toBe('limit');
    expect(intermediateRejected.steps[0].status).toBe('ok');
    expect(intermediateRejected.steps[1].status).toBe('error');
    expect(intermediateRejected.steps[2].status).toBe('idle');
  });

  it('supports cancellation via AbortSignal and reports timed-out runs honestly', async () => {
    const abort = new AbortController();
    const canceled = await runRecipePipeline(steps, new TextEncoder().encode('abc'), {
      signal: abort.signal,
      loadModule: async () => new Uint8Array(4),
      executeStep: async ({ step, inputBytes }) => {
        if (step.stepId === 'filter') abort.abort();
        return { outputBytes: inputBytes, warnings: [] };
      },
    });
    expect(canceled.phase).toBe('canceled');
    expect(canceled.summary).toContain('Canceled');

    const timedOut = await runRecipePipeline(steps, new TextEncoder().encode('abc'), {
      loadModule: async () => new Uint8Array(4),
      executeStep: async ({ step }) => {
        if (step.stepId === 'revcomp') {
          throw new RecipeTimeoutError('Timed out while running step "revcomp". The execution worker was terminated.');
        }
        return { outputBytes: new TextEncoder().encode('step1'), warnings: [] };
      },
    });
    expect(timedOut.phase).toBe('timed-out');
    expect(timedOut.failedStepId).toBe('revcomp');
    expect(timedOut.steps[0].status).toBe('ok');
    expect(timedOut.steps[1].status).toBe('error');
    expect(timedOut.steps[2].status).toBe('idle');
  });
});

describe.runIf(typeof WebAssembly === 'object')('end-to-end sealed WASM recipe execution', () => {
  const publicCatalog = loadCatalog(publicCatalogDir);
  const contigsFa = readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/0.1.0/contigs.fa'));
  const expectedFilteredFa = readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/0.1.0/expected-contigs.fa'));
  const readsFq = readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/0.1.0/reads.fq'));

  const toUint8 = (buf: Buffer) => new Uint8Array(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength));

  it('executes moonwater.filter-and-stats with exact intermediate and final canonical JSON output', async () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-and-stats'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const result = await runRecipePipeline(plan.steps, toUint8(contigsFa), {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
    });

    expect(result.phase).toBe('completed');
    expect(result.steps.map((s) => s.status)).toEqual(['ok', 'ok']);
    expect(result.steps[0].inputBytes).toBe(contigsFa.byteLength);
    expect(result.steps[0].outputBytes).toBe(expectedFilteredFa.byteLength);
    expect(result.steps[0].preview).toBe(expectedFilteredFa.toString('utf8'));
    expect(result.steps[1].inputBytes).toBe(expectedFilteredFa.byteLength);

    const stats = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as Record<string, unknown>;
    expect(stats).toEqual({
      baseCounts: { a: 4, c: 5, g: 5, n: 0, other: 0, t: 4, u: 0 },
      calledBases: 18,
      emptyRecordCount: 0,
      gcBases: 10,
      l50: 1,
      maxLength: 10,
      minLength: 8,
      n50: 10,
      recordCount: 2,
      totalBases: 18,
    });
  });

  it('executes moonwater.filter-and-kmer with exact canonical 4-mer counts', async () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-and-kmer'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const result = await runRecipePipeline(plan.steps, toUint8(contigsFa), {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
    });

    expect(result.phase).toBe('completed');
    expect(result.steps.map((s) => s.status)).toEqual(['ok', 'ok']);
    expect(result.steps[0].outputBytes).toBe(expectedFilteredFa.byteLength);

    const kmer = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as Record<string, unknown>;
    expect(kmer).toEqual({
      alphabet: 'dna',
      canonical: true,
      distinctKmers: 6,
      emittedKmers: 4,
      k: 4,
      kmers: [
        { count: 2, kmer: 'ACGT' },
        { count: 2, kmer: 'CGTA' },
        { count: 2, kmer: 'CTAG' },
        { count: 4, kmer: 'GCTA' },
      ],
      minCount: 2,
      recordCount: 2,
      skippedBases: 0,
      totalKmers: 12,
    });
  });

  it('executes 3-step moonwater.filter-revcomp-stats and verifies intermediate revcomp bytes and final stats', async () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-revcomp-stats'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const result = await runRecipePipeline(plan.steps, toUint8(contigsFa), {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
    });

    expect(result.phase).toBe('completed');
    expect(result.steps.map((s) => s.status)).toEqual(['ok', 'ok', 'ok']);
    expect(result.steps[0].preview).toBe('>contig2\nACGTacgt\n>contig5\nGCTAGCTAGC\n');
    expect(result.steps[1].preview).toBe('>contig2\nacgtACGT\n>contig5\nGCTAGCTAGC\n');

    const stats = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as Record<string, unknown>;
    expect(stats).toEqual({
      baseCounts: { a: 4, c: 5, g: 5, n: 0, other: 0, t: 4, u: 0 },
      calledBases: 18,
      emptyRecordCount: 0,
      gcBases: 10,
      l50: 1,
      maxLength: 10,
      minLength: 8,
      n50: 10,
      recordCount: 2,
      totalBases: 18,
    });
  });

  it('propagates a real WASM scientific input error at step 1 without running downstream steps', async () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.filter-and-stats'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    // reads.fq is FASTQ, while filter-and-stats pins format=fasta.
    const result = await runRecipePipeline(plan.steps, toUint8(readsFq), {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
    });

    expect(result.phase).toBe('failed');
    expect(result.failedStepId).toBe('filter');
    expect(result.failure).toBe('input');
    expect(result.steps[0].status).toBe('error');
    expect(result.steps[1].status).toBe('idle');
  });

  it('executes single-pass fan-out moonwater.fastq-qc-bundle and matches independent branch runs bit-for-bit', async () => {
    const bundleRecipe = loadFastqQcBundleRecipe(publicCatalog);
    const plan = resolveRecipePipeline(publicCatalog, bundleRecipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const loadModule = loadDiskModule(publicCatalogDir);
    const executeStep = createAdapterStepExecutor();
    const fastqInput = toUint8(readsFq);

    const bundleResult = await runRecipePipeline(plan.steps, fastqInput, {
      loadModule,
      executeStep,
      recipeRef: plan.recipeRef,
    });

    expect(bundleResult.phase).toBe('completed');
    expect(bundleResult.steps.map((s) => s.status)).toEqual(['ok', 'ok', 'ok', 'ok']);
    const filteredBytesCount = bundleResult.steps[0].outputBytes;
    expect(filteredBytesCount).toBeGreaterThan(0);
    // Every fan-out branch must have received filter's exact output bytes.
    expect(bundleResult.steps[1].inputBytes).toBe(filteredBytesCount);
    expect(bundleResult.steps[2].inputBytes).toBe(filteredBytesCount);
    expect(bundleResult.steps[3].inputBytes).toBe(filteredBytesCount);

    // Run each branch independently through the same sealed WASM adapters as an oracle.
    const filterStep = plan.steps[0];
    const filterMod = await loadModule(filterStep.artifact);
    const filtered = await executeStep({
      step: filterStep,
      moduleBytes: filterMod,
      inputBytes: fastqInput,
      config: filterStep.config,
      timeoutMs: 30_000,
    });

    const independentOutputs: Record<string, unknown> = {};
    for (const sinkStep of plan.steps.slice(1)) {
      const mod = await loadModule(sinkStep.artifact);
      const out = await executeStep({
        step: sinkStep,
        moduleBytes: mod,
        inputBytes: filtered.outputBytes,
        config: sinkStep.config,
        timeoutMs: 30_000,
      });
      independentOutputs[sinkStep.stepId] = JSON.parse(new TextDecoder().decode(out.outputBytes)) as unknown;
    }

    const expectedCanonicalBundle = `${canonicalJson({
      outputs: independentOutputs,
      recipe: { id: 'moonwater.fastq-qc-bundle', version: '0.1.0' },
      schemaVersion: '1',
    })}\n`;

    const actualText = new TextDecoder().decode(bundleResult.finalOutputBytes);
    expect(actualText).toBe(expectedCanonicalBundle);
    expect(actualText.endsWith('\n')).toBe(true);

    const parsed = JSON.parse(actualText) as {
      schemaVersion: string;
      recipe: { id: string; version: string };
      outputs: {
        stats: { recordCount: number; totalBases: number };
        qual: { recordCount: number; encoding: string };
        kmer: { emittedKmers: number; k: number };
      };
    };
    expect(parsed.schemaVersion).toBe('1');
    expect(parsed.recipe).toEqual({ id: 'moonwater.fastq-qc-bundle', version: '0.1.0' });
    expect(Object.keys(parsed.outputs)).toEqual(['kmer', 'qual', 'stats']);
    expect(parsed.outputs.stats.recordCount).toBe(3);
    expect(parsed.outputs.qual.encoding).toBe('phred33');
    expect(parsed.outputs.qual.recordCount).toBe(3);
    expect(parsed.outputs.kmer.k).toBe(4);
    expect(parsed.outputs.kmer.emittedKmers).toBe(2);
  });
});

describe('display helpers', () => {
  it('formats byte counts, durations, and JSON cleanly', () => {
    expect(formatByteCount(42)).toBe('42 B');
    expect(formatByteCount(2048)).toBe('2.0 KiB');
    expect(formatByteCount(2 * 1024 * 1024)).toBe('2.00 MiB');
    expect(formatDurationMs(0.2)).toBe('< 1 ms');
    expect(formatDurationMs(14.4)).toBe('14 ms');
    expect(formatDurationMs(1250)).toBe('1.25 s');
    expect(tryFormatJson('{"a":1}')).toBe('{\n  "a": 1\n}');
    expect(tryFormatJson('>contig1\nACGT\n')).toBeNull();
  });
});

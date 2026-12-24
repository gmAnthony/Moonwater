import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import type { Artifact, Catalog, CatalogSnapshot, Documents, Recipe } from '../catalog/types.ts';
import { WorkbenchError } from './errors.ts';
import { sitePolicy } from './policy.ts';
import { buildRecipeReceipt } from './receipt.ts';
import {
  RecipeTimeoutError,
  createAdapterStepExecutor,
  formatByteCount,
  formatDurationMs,
  planBrowserRecipeWaves,
  recipeInputPresets,
  recipeInputPresetsForPort,
  resolveRecipePipeline,
  runRecipePipeline,
  tryFormatJson,
  type RecipeRunState,
  type RecipeStepExecutor,
} from './recipeRunner.ts';

const publicCatalogDir = fileURLToPath(new URL('../../public/catalog/', import.meta.url));
const fixtureCatalogDir = fileURLToPath(new URL('../../e2e/fixture-public/catalog/', import.meta.url));
const fastqQcBundlePath = fileURLToPath(new URL('../../../recipes/fastq-qc-bundle.json', import.meta.url));
const clinicalPanelQcPath = fileURLToPath(new URL('../../../recipes/clinical-panel-vcf-qc.json', import.meta.url));
const gffExonVcfStatsPath = fileURLToPath(new URL('../../../recipes/gff-exon-panel-vcf-stats.json', import.meta.url));
const nanoporeMultimodalBamPrepPath = fileURLToPath(
  new URL('../../../recipes/nanopore-multimodal-bam-prep.json', import.meta.url),
);
const nanoporeMethylationProbePrepPath = fileURLToPath(
  new URL('../../../recipes/nanopore-methylation-probe-prep.json', import.meta.url),
);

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

function loadClinicalPanelQcRecipe(catalog: Catalog): Recipe {
  return (
    catalog.documents.recipes.find((item) => item.ref.id === 'moonwater.clinical-panel-vcf-qc')
    ?? (JSON.parse(readFileSync(clinicalPanelQcPath, 'utf8')) as Recipe)
  );
}

function loadGffExonVcfStatsRecipe(catalog: Catalog): Recipe {
  return (
    catalog.documents.recipes.find((item) => item.ref.id === 'moonwater.gff-exon-panel-vcf-stats')
    ?? (JSON.parse(readFileSync(gffExonVcfStatsPath, 'utf8')) as Recipe)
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

    // Duplicate binding on a single port (`stats.sequences`) must be rejected.
    const dupPort: Recipe = {
      ...base,
      edges: [
        { fromStep: 'filter', fromPort: 'filtered', toStep: 'revcomp', toPort: 'sequences' },
        { fromStep: 'filter', fromPort: 'filtered', toStep: 'stats', toPort: 'sequences' },
        { fromStep: 'revcomp', fromPort: 'revcomp', toStep: 'stats', toPort: 'sequences' },
      ],
    };
    const dupPortPlan = resolveRecipePipeline(publicCatalog, dupPort);
    expect(dupPortPlan.ok).toBe(false);
    if (!dupPortPlan.ok) expect(dupPortPlan.reason).toContain('bound multiple times');

    // Valid single-root diamond DAG targeting distinct ports of bed-intersect MUST succeed (ADR-0011).
    const validDiamond: Recipe = {
      ref: { id: 'test.bed-diamond', version: '0.1.0' },
      name: 'BED diamond DAG',
      summary: 'Single-root diamond DAG reconverging at bed-intersect.',
      maturity: 'experimental',
      steps: [
        { id: 'root', tool: { id: 'moonwater.bed-merge', version: '1.0.0' }, config: { distance: 0 } },
        { id: 'branch_a', tool: { id: 'moonwater.bed-merge', version: '1.0.0' }, config: { distance: 5 } },
        { id: 'branch_b', tool: { id: 'moonwater.bed-merge', version: '1.0.0' }, config: { distance: 25 } },
        { id: 'join', tool: { id: 'moonwater.bed-intersect', version: '1.0.0' }, config: { mode: 'intersect' } },
      ],
      edges: [
        { fromStep: 'root', fromPort: 'merged', toStep: 'branch_a', toPort: 'intervals' },
        { fromStep: 'root', fromPort: 'merged', toStep: 'branch_b', toPort: 'intervals' },
        { fromStep: 'branch_a', fromPort: 'merged', toStep: 'join', toPort: 'a' },
        { fromStep: 'branch_b', fromPort: 'merged', toStep: 'join', toPort: 'b' },
      ],
      composition: 'compatible',
      compositionReason: 'All edges share semantic.intervals.plain-text-bed3.',
      scientificValidation: 'not-provided',
    };
    const validDiamondPlan = resolveRecipePipeline(publicCatalog, validDiamond);
    expect(validDiamondPlan.ok).toBe(true);
    if (validDiamondPlan.ok) {
      expect(validDiamondPlan.topology).toBe('dag');
      expect(validDiamondPlan.hasExplicitInputs).toBe(false);
      expect(validDiamondPlan.steps.map((s) => s.stepId)).toEqual(['root', 'branch_a', 'branch_b', 'join']);
    }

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
  const contigsFa = readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/1.0.0/contigs.fa'));
  const expectedFilteredFa = readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/1.0.0/expected-contigs.fa'));
  const readsFq = readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/1.0.0/reads.fq'));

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
      recipe: { id: 'moonwater.fastq-qc-bundle', version: '1.0.0' },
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
    expect(parsed.recipe).toEqual({ id: 'moonwater.fastq-qc-bundle', version: '1.0.0' });
    expect(Object.keys(parsed.outputs)).toEqual(['kmer', 'qual', 'stats']);
    expect(parsed.outputs.stats.recordCount).toBe(3);
    expect(parsed.outputs.qual.encoding).toBe('phred33');
    expect(parsed.outputs.qual.recordCount).toBe(3);
    expect(parsed.outputs.kmer.k).toBe(4);
    expect(parsed.outputs.kmer.emittedKmers).toBe(2);
  });

  it('executes multi-port DAG moonwater.clinical-panel-vcf-qc across moonwater-abi-v1 and moonwater-abi-v2 steps', async () => {
    const clinicalRecipe = loadClinicalPanelQcRecipe(publicCatalog);
    const plan = resolveRecipePipeline(publicCatalog, clinicalRecipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    expect(plan.topology).toBe('dag');
    expect(plan.hasExplicitInputs).toBe(true);
    expect(plan.recipeInputs.map((i) => i.name)).toEqual(['variants', 'panel']);
    expect(plan.steps.map((s) => s.stepId)).toEqual(['filter_vcf', 'merge_panel', 'intersect', 'stats']);

    const vcfBytes = new TextEncoder().encode([
      '##fileformat=VCFv4.2',
      '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
      'chr1\t105\t.\tA\tG\t50\tPASS\t.',
      'chr1\t110\t.\tC\tT\t15\tPASS\t.',
      'chr1\t500\t.\tT\tC\t80\tPASS\t.',
      'chr2\t205\t.\tC\tG\t35\tPASS\t.',
      '',
    ].join('\n'));
    const panelBytes = new TextEncoder().encode('chr2\t200\t220\nchr1\t100\t120\n');

    const result = await runRecipePipeline(
      plan.steps,
      { variants: vcfBytes, panel: panelBytes },
      {
        loadModule: loadDiskModule(publicCatalogDir),
        executeStep: createAdapterStepExecutor(),
        recipeRef: plan.recipeRef,
      },
    );

    expect(result.phase).toBe('completed');
    expect(result.steps.map((s) => s.status)).toEqual(['ok', 'ok', 'ok', 'ok']);
    expect(Object.keys(result.inputDigests ?? {}).sort()).toEqual(['panel', 'variants']);
    const stats = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as {
      recordCount: number;
      snpCount: number;
      tsCount: number;
      tvCount: number;
    };
    expect(stats.recordCount).toBe(2);
    expect(stats.snpCount).toBe(2);
    expect(stats.tsCount).toBe(1);
    expect(stats.tvCount).toBe(1);

    // Mismatched contig naming (`1` vs `chr1`) must fail cleanly on step `intersect`.
    const mismatchPanel = new TextEncoder().encode('1\t100\t120\n');
    const failed = await runRecipePipeline(
      plan.steps,
      { variants: vcfBytes, panel: mismatchPanel },
      {
        loadModule: loadDiskModule(publicCatalogDir),
        executeStep: createAdapterStepExecutor(),
        recipeRef: plan.recipeRef,
      },
    );
    expect(failed.phase).toBe('failed');
    expect(failed.failedStepId).toBe('intersect');
    expect(failed.summary).toContain('chrom_naming_mismatch');
  });

  it('executes multi-port DAG moonwater.gff-exon-panel-vcf-stats cleanly', async () => {
    const gffRecipe = loadGffExonVcfStatsRecipe(publicCatalog);
    const plan = resolveRecipePipeline(publicCatalog, gffRecipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    expect(plan.topology).toBe('dag');
    expect(plan.recipeInputs.map((i) => i.name)).toEqual(['annotations', 'variants']);

    const gffBytes = new TextEncoder().encode([
      '##gff-version 3',
      'chr1\tsrc\texon\t101\t120\t.\t+\t.\tID=e1',
      'chr1\tsrc\tCDS\t490\t510\t.\t+\t0\tID=c1',
      '',
    ].join('\n'));
    const vcfBytes = new TextEncoder().encode([
      '##fileformat=VCFv4.2',
      '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
      'chr1\t105\t.\tA\tG\t50\tPASS\t.',
      'chr1\t500\t.\tT\tC\t80\tPASS\t.',
      '',
    ].join('\n'));

    const result = await runRecipePipeline(
      plan.steps,
      { annotations: gffBytes, variants: vcfBytes },
      {
        loadModule: loadDiskModule(publicCatalogDir),
        executeStep: createAdapterStepExecutor(),
        recipeRef: plan.recipeRef,
      },
    );

    expect(result.phase).toBe('completed');
    const stats = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as { recordCount: number };
    expect(stats.recordCount).toBe(1);
  });

  it('streams a >5 MiB Blob through 3-step moonwater.filter-revcomp-stats via moonwater-stream-v1 with Blob handoff, progress callbacks, and exact ADR-0008 receipt digests', async () => {
    const recipe = findRecipe(publicCatalog, 'moonwater.filter-revcomp-stats');
    const plan = resolveRecipePipeline(publicCatalog, recipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    // 26,000 FASTA records * 212 bytes = 5,512,000 bytes (~5.26 MiB) > 5 MiB legacy browser input cap.
    const recordCount = 26_000;
    const seq = 'ACGT'.repeat(50); // 200 bp (passes minLength=5 in filter-revcomp-stats)
    const chunks: string[] = [];
    for (let i = 0; i < recordCount; i += 1) {
      chunks.push(`>c${String(i).padStart(6, '0')}\n${seq}\n`);
    }
    const fastaBytes = new TextEncoder().encode(chunks.join(''));
    expect(fastaBytes.byteLength).toBeGreaterThan(sitePolicy.maxInputBytes);
    const fastaBlob = new Blob([fastaBytes], { type: 'text/plain' });

    const baseExecutor = createAdapterStepExecutor();
    const receivedBlobByStep = new Map<string, boolean>();
    const spyingExecutor: RecipeStepExecutor = async (params) => {
      receivedBlobByStep.set(params.step.stepId, params.inputSource instanceof Blob);
      return baseExecutor(params);
    };
    Object.defineProperty(spyingExecutor, 'supportsStreaming', { value: true, enumerable: true });

    const progressStepIds = new Set<string>();
    const result = await runRecipePipeline(plan.steps, fastaBlob, {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: spyingExecutor,
      recipeRef: plan.recipeRef,
      chunkBytes: 1024 * 1024,
      onUpdate: (snapshot) => {
        if (snapshot.streaming?.active) {
          progressStepIds.add(snapshot.streaming.stepId);
        }
      },
    });

    expect(result.phase).toBe('completed');
    expect(result.streamingStepIds).toEqual(['filter', 'revcomp', 'stats']);
    expect(result.steps.every((s) => s.streamed === true)).toBe(true);
    expect(result.streaming?.active).toBe(false);
    expect(result.streaming?.chunkBytes).toBe(1024 * 1024);
    expect([...progressStepIds].sort()).toEqual(['filter', 'revcomp', 'stats']);

    // Every step (initial >5 MiB Blob + intermediate filter/revcomp output Blobs) received a Blob zero-copy.
    expect(receivedBlobByStep.get('filter')).toBe(true);
    expect(receivedBlobByStep.get('revcomp')).toBe(true);
    expect(receivedBlobByStep.get('stats')).toBe(true);

    const stats = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as {
      recordCount: number;
      totalBases: number;
      gcBases: number;
    };
    expect(stats.recordCount).toBe(recordCount);
    expect(stats.totalBases).toBe(recordCount * 200);
    expect(stats.gcBases).toBe(recordCount * 100);

    // Exact ADR-0008 recipe receipt digests match independent SHA-256 of input and final output.
    const expectedInputSha = await sha256Hex(fastaBytes);
    const expectedOutputSha = await sha256Hex(result.finalOutputBytes!);
    expect(result.inputSha256).toBe(expectedInputSha);
    expect(result.inputDigests).toEqual({
      input: { bytes: fastaBytes.byteLength, sha256: expectedInputSha },
    });
    expect(result.finalOutputSha256).toBe(expectedOutputSha);
    expect(result.finalOutputBlob).toBeInstanceOf(Blob);
    expect(result.finalOutputByteLength).toBe(result.finalOutputBytes!.byteLength);

    const recipeSha = await sha256Hex(new TextEncoder().encode(canonicalJson(recipe)));
    const receiptJson = buildRecipeReceipt({
      recipe: { id: recipe.ref.id, version: recipe.ref.version, sha256: recipeSha },
      decompress: null,
      inputs: result.inputDigests!,
      output: { bytes: result.finalOutputByteLength!, sha256: result.finalOutputSha256! },
    });
    const parsedReceipt = JSON.parse(receiptJson) as {
      inputs: Record<string, { bytes: number; sha256: string }>;
      output: { bytes: number; sha256: string };
    };
    expect(parsedReceipt.inputs.input).toEqual({ bytes: fastaBytes.byteLength, sha256: expectedInputSha });
    expect(parsedReceipt.output).toEqual({ bytes: result.finalOutputBytes!.byteLength, sha256: expectedOutputSha });
  });

  it('fans out a shared external Blob across multiple streaming consumers in moonwater.nanopore-multimodal-bam-prep without copying', async () => {
    const recipe =
      publicCatalog.documents.recipes.find((item) => item.ref.id === 'moonwater.nanopore-multimodal-bam-prep')
      ?? (JSON.parse(readFileSync(nanoporeMultimodalBamPrepPath, 'utf8')) as Recipe);
    const plan = resolveRecipePipeline(publicCatalog, recipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const bamBytes = toUint8(
      readFileSync(join(publicCatalogDir, 'assets/moonwater.bam-allele-counts/1.0.0/sample-default.bam')),
    );
    const sitesBytes = toUint8(
      readFileSync(join(publicCatalogDir, 'assets/moonwater.bam-allele-counts/1.0.0/sites-default.vcf')),
    );
    const genomeBytes = new TextEncoder().encode('chr1\t500\nchr2\t300\nchrM\t200\n');
    const repeatsBytes = new TextEncoder().encode('chr1\t0\t50\n');

    const alignmentsBlob = new Blob([bamBytes.slice().buffer], { type: 'application/octet-stream' });
    const sitesBlob = new Blob([sitesBytes.slice().buffer], { type: 'text/plain' });

    const baseExecutor = createAdapterStepExecutor();
    const alignmentsSourceByStep = new Map<string, unknown>();
    const spyingExecutor: RecipeStepExecutor = async (params) => {
      if (params.step.stepId === 'bam_qc') {
        alignmentsSourceByStep.set('bam_qc', params.inputSource);
      } else if (params.step.stepId === 'binned_depth' || params.step.stepId === 'allele_counts') {
        alignmentsSourceByStep.set(params.step.stepId, params.inputPortSources?.alignments);
      }
      return baseExecutor(params);
    };
    Object.defineProperty(spyingExecutor, 'supportsStreaming', { value: true, enumerable: true });

    const result = await runRecipePipeline(
      plan.steps,
      {
        alignments: alignmentsBlob,
        genome: genomeBytes,
        repeats: repeatsBytes,
        sites: sitesBlob,
      },
      {
        loadModule: loadDiskModule(publicCatalogDir),
        executeStep: spyingExecutor,
        recipeRef: plan.recipeRef,
        chunkBytes: 128,
      },
    );

    expect(result.phase).toBe('completed');
    expect(result.steps.every((s) => s.status === 'ok')).toBe(true);

    // Same Blob handle reused zero-copy across all 3 streaming BAM consumers.
    expect(alignmentsSourceByStep.get('bam_qc')).toBe(alignmentsBlob);
    expect(alignmentsSourceByStep.get('binned_depth')).toBe(alignmentsBlob);
    expect(alignmentsSourceByStep.get('allele_counts')).toBe(alignmentsBlob);

    // Streaming telemetry tracks all 3 BAM streaming consumer steps.
    expect(result.streamingStepIds).toEqual(expect.arrayContaining(['allele_counts', 'bam_qc', 'binned_depth']));

    // Exact ADR-0008 multi-port input digests match independently hashed input bytes.
    expect(result.inputDigests).toEqual({
      alignments: { bytes: bamBytes.byteLength, sha256: await sha256Hex(bamBytes) },
      genome: { bytes: genomeBytes.byteLength, sha256: await sha256Hex(genomeBytes) },
      repeats: { bytes: repeatsBytes.byteLength, sha256: await sha256Hex(repeatsBytes) },
      sites: { bytes: sitesBytes.byteLength, sha256: await sha256Hex(sitesBytes) },
    });

    const bundle = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as {
      outputs: { bam_qc: unknown; binned_depth: unknown; allele_counts: unknown };
    };
    expect(bundle.outputs.bam_qc).toBeDefined();
    expect(bundle.outputs.binned_depth).toBeDefined();
    expect(bundle.outputs.allele_counts).toBeDefined();
  });

  it('guarantees chunk-size invariance across chunkBytes=13 vs chunkBytes=4096 with identical output bytes and ADR-0008 receipt JSON', async () => {
    const recipe = findRecipe(publicCatalog, 'moonwater.filter-revcomp-stats');
    const plan = resolveRecipePipeline(publicCatalog, recipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const fastaBlob = new Blob([toUint8(contigsFa).slice().buffer], { type: 'text/plain' });
    const loadModule = loadDiskModule(publicCatalogDir);

    const run13 = await runRecipePipeline(plan.steps, fastaBlob, {
      loadModule,
      executeStep: createAdapterStepExecutor(),
      recipeRef: plan.recipeRef,
      chunkBytes: 13,
    });
    const run4096 = await runRecipePipeline(plan.steps, fastaBlob, {
      loadModule,
      executeStep: createAdapterStepExecutor(),
      recipeRef: plan.recipeRef,
      chunkBytes: 4096,
    });

    expect(run13.phase).toBe('completed');
    expect(run4096.phase).toBe('completed');
    expect(run13.streamingStepIds).toEqual(['filter', 'revcomp', 'stats']);
    expect(run4096.streamingStepIds).toEqual(['filter', 'revcomp', 'stats']);
    expect(run13.finalOutputBytes).toEqual(run4096.finalOutputBytes);
    expect(run13.finalOutputSha256).toBe(run4096.finalOutputSha256);
    expect(run13.inputDigests).toEqual(run4096.inputDigests);

    const recipeSha = await sha256Hex(new TextEncoder().encode(canonicalJson(recipe)));
    const receipt13 = buildRecipeReceipt({
      recipe: { id: recipe.ref.id, version: recipe.ref.version, sha256: recipeSha },
      decompress: null,
      inputs: run13.inputDigests!,
      output: { bytes: run13.finalOutputByteLength!, sha256: run13.finalOutputSha256! },
    });
    const receipt4096 = buildRecipeReceipt({
      recipe: { id: recipe.ref.id, version: recipe.ref.version, sha256: recipeSha },
      decompress: null,
      inputs: run4096.inputDigests!,
      output: { bytes: run4096.finalOutputByteLength!, sha256: run4096.finalOutputSha256! },
    });
    expect(receipt13).toBe(receipt4096);
  });

  it('fails closed with a limit error when a >5 MiB Blob is fed into a non-streaming step without eager materialization', async () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.bed-merge-and-stats'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const oversizedBlob = new Blob([new Uint8Array(sitePolicy.maxInputBytes + 1)]);
    let arrayBufferCalled = false;
    oversizedBlob.arrayBuffer = async () => {
      arrayBufferCalled = true;
      throw new Error('Blob.arrayBuffer() must not be called before enforcing non-streaming 5 MiB limit');
    };

    const result = await runRecipePipeline(plan.steps, oversizedBlob, {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
      recipeRef: plan.recipeRef,
    });

    expect(result.phase).toBe('failed');
    expect(result.failure).toBe('limit');
    expect(result.failedStepId).toBe('merge');
    expect(result.summary).toContain('5 MiB');
    expect(result.steps[0].status).toBe('error');
    expect(result.steps[1].status).toBe('idle');
    expect(arrayBufferCalled).toBe(false);
  });
});

describe('ADR-0016 wave planning and lockstep multi-instance streaming', () => {
  const publicCatalog = loadCatalog(publicCatalogDir);

  it('plans execution waves and edge transfer modes across fan-out and multi-port StageCut recipes', () => {
    const bundlePlan = resolveRecipePipeline(publicCatalog, loadFastqQcBundleRecipe(publicCatalog));
    expect(bundlePlan.ok).toBe(true);
    if (!bundlePlan.ok) return;
    const bundleWaves = planBrowserRecipeWaves(bundlePlan.steps);
    expect(bundleWaves.numWaves).toBe(1);
    expect(bundleWaves.waveByStepId).toEqual({
      filter: 0,
      stats: 0,
      qual: 0,
      kmer: 0,
    });
    expect(bundleWaves.edgeKindByKey).toEqual({
      'filter->stats:sequences': 'stream-edge',
      'filter->qual:reads': 'stream-edge',
      'filter->kmer:sequences': 'stream-edge',
    });

    const clinicalPlan = resolveRecipePipeline(publicCatalog, loadClinicalPanelQcRecipe(publicCatalog));
    expect(clinicalPlan.ok).toBe(true);
    if (!clinicalPlan.ok) return;
    const clinicalWaves = planBrowserRecipeWaves(clinicalPlan.steps);
    expect(clinicalWaves.numWaves).toBe(2);
    expect(clinicalWaves.waveByStepId).toEqual({
      merge_panel: 0,
      filter_vcf: 1,
      intersect: 1,
      stats: 1,
    });
    expect(clinicalWaves.edgeKindByKey['merge_panel->intersect:regions']).toBe('stage-cut');
    expect(clinicalWaves.edgeKindByKey['filter_vcf->intersect:variants']).toBe('stream-edge');
    expect(clinicalWaves.edgeKindByKey['intersect->stats:variants']).toBe('stream-edge');

    const probePrepRecipe =
      publicCatalog.documents.recipes.find((item) => item.ref.id === 'moonwater.nanopore-methylation-probe-prep')
      ?? (JSON.parse(readFileSync(nanoporeMethylationProbePrepPath, 'utf8')) as Recipe);
    const probePrepPlan = resolveRecipePipeline(publicCatalog, probePrepRecipe);
    expect(probePrepPlan.ok).toBe(true);
    if (!probePrepPlan.ok) return;
    const probePrepWaves = planBrowserRecipeWaves(probePrepPlan.steps);
    expect(probePrepWaves.numWaves).toBe(2);
    expect(probePrepWaves.waveByStepId).toEqual({
      expand_probes: 0,
      pileup: 1,
      map_probes: 1,
      sample_probes: 1,
    });
    expect(probePrepWaves.edgeKindByKey['expand_probes->map_probes:targets']).toBe('stage-cut');
    expect(probePrepWaves.edgeKindByKey['pileup->map_probes:values']).toBe('stream-edge');
    expect(probePrepWaves.edgeKindByKey['map_probes->sample_probes:intervals']).toBe('stream-edge');
  });

  it('matches lockstep wave execution across tiny and default chunks bit-for-bit against non-fused fallback', async () => {
    const loadModule = loadDiskModule(publicCatalogDir);
    const fusedExecutor = createAdapterStepExecutor();
    const nonFusedExecutor: RecipeStepExecutor = (input) => fusedExecutor(input);
    Object.defineProperty(nonFusedExecutor, 'supportsStreaming', { value: true, enumerable: true });

    const readsBuffer = readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/1.0.0/reads.fq'));
    const readsBytes = new Uint8Array(
      readsBuffer.buffer.slice(readsBuffer.byteOffset, readsBuffer.byteOffset + readsBuffer.byteLength),
    );
    const bundlePlan = resolveRecipePipeline(publicCatalog, loadFastqQcBundleRecipe(publicCatalog));
    expect(bundlePlan.ok).toBe(true);
    if (!bundlePlan.ok) return;

    const bundleBaseline = await runRecipePipeline(
      bundlePlan.steps,
      new Blob([readsBytes], { type: 'text/plain' }),
      {
        loadModule,
        executeStep: nonFusedExecutor,
        recipeRef: bundlePlan.recipeRef,
        chunkBytes: 4096,
      },
    );
    expect(bundleBaseline.phase).toBe('completed');

    for (const chunkBytes of [17, 4096]) {
      const fused = await runRecipePipeline(
        bundlePlan.steps,
        new Blob([readsBytes], { type: 'text/plain' }),
        {
          loadModule,
          executeStep: fusedExecutor,
          recipeRef: bundlePlan.recipeRef,
          chunkBytes,
        },
      );
      expect(fused.phase).toBe('completed');
      expect(fused.finalOutputBytes).toEqual(bundleBaseline.finalOutputBytes);
      expect(fused.finalOutputSha256).toBe(bundleBaseline.finalOutputSha256);
      expect(fused.inputDigests).toEqual(bundleBaseline.inputDigests);
      expect(fused.streamingStepIds).toEqual(expect.arrayContaining(['filter', 'kmer', 'qual', 'stats']));
      expect(
        fused.steps.map((s) => ({
          stepId: s.stepId,
          outputBytes: s.outputBytes,
          outputSha256: s.outputSha256,
          preview: s.preview,
        })),
      ).toEqual(
        bundleBaseline.steps.map((s) => ({
          stepId: s.stepId,
          outputBytes: s.outputBytes,
          outputSha256: s.outputSha256,
          preview: s.preview,
        })),
      );
    }

    const vcfBytes = new TextEncoder().encode([
      '##fileformat=VCFv4.2',
      '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
      'chr1\t105\t.\tA\tG\t50\tPASS\t.',
      'chr1\t110\t.\tC\tT\t15\tPASS\t.',
      'chr1\t500\t.\tT\tC\t80\tPASS\t.',
      'chr2\t205\t.\tC\tG\t35\tPASS\t.',
      '',
    ].join('\n'));
    const panelBytes = new TextEncoder().encode('chr2\t200\t220\nchr1\t100\t120\n');
    const clinicalPlan = resolveRecipePipeline(publicCatalog, loadClinicalPanelQcRecipe(publicCatalog));
    expect(clinicalPlan.ok).toBe(true);
    if (!clinicalPlan.ok) return;

    const clinicalBaseline = await runRecipePipeline(
      clinicalPlan.steps,
      {
        variants: new Blob([vcfBytes], { type: 'text/plain' }),
        panel: new Blob([panelBytes], { type: 'text/plain' }),
      },
      {
        loadModule,
        executeStep: nonFusedExecutor,
        recipeRef: clinicalPlan.recipeRef,
        chunkBytes: 4096,
      },
    );
    expect(clinicalBaseline.phase).toBe('completed');

    for (const chunkBytes of [17, 4096]) {
      const fused = await runRecipePipeline(
        clinicalPlan.steps,
        {
          variants: new Blob([vcfBytes], { type: 'text/plain' }),
          panel: new Blob([panelBytes], { type: 'text/plain' }),
        },
        {
          loadModule,
          executeStep: fusedExecutor,
          recipeRef: clinicalPlan.recipeRef,
          chunkBytes,
        },
      );
      expect(fused.phase).toBe('completed');
      expect(fused.finalOutputBytes).toEqual(clinicalBaseline.finalOutputBytes);
      expect(fused.finalOutputSha256).toBe(clinicalBaseline.finalOutputSha256);
      expect(fused.inputDigests).toEqual(clinicalBaseline.inputDigests);
      expect(fused.streamingStepIds).toEqual(expect.arrayContaining(['filter_vcf', 'intersect', 'stats']));
      expect(
        fused.steps.map((s) => ({
          stepId: s.stepId,
          outputBytes: s.outputBytes,
          outputSha256: s.outputSha256,
          preview: s.preview,
        })),
      ).toEqual(
        clinicalBaseline.steps.map((s) => ({
          stepId: s.stepId,
          outputBytes: s.outputBytes,
          outputSha256: s.outputSha256,
          preview: s.preview,
        })),
      );
    }
  });
});

describe('OPFS StageCut checkpoints and streaming disk sinks', () => {
  const publicCatalog = loadCatalog(publicCatalogDir);

  it('writes StageCut checkpoints, resumes Wave 0 skipping WASM execution with identical output/receipt, misses on changed input/config, rejects corrupted checkpoints fail-closed, and clears cleanly', async () => {
    const {
      computeBrowserStageCutKey,
      createMemoryBrowserStageStore,
      createOpfsStageStore,
    } = await import('./opfsStageStore.ts');

    const loadModule = loadDiskModule(publicCatalogDir);
    const baseExecutor = createAdapterStepExecutor();
    const clinicalPlan = resolveRecipePipeline(publicCatalog, loadClinicalPanelQcRecipe(publicCatalog));
    expect(clinicalPlan.ok).toBe(true);
    if (!clinicalPlan.ok) return;

    const vcfBytes = new TextEncoder().encode([
      '##fileformat=VCFv4.2',
      '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
      'chr1\t105\t.\tA\tG\t50\tPASS\t.',
      'chr1\t110\t.\tC\tT\t15\tPASS\t.',
      'chr1\t500\t.\tT\tC\t80\tPASS\t.',
      'chr2\t205\t.\tC\tG\t35\tPASS\t.',
      '',
    ].join('\n'));
    const panelBytes = new TextEncoder().encode('chr2\t200\t220\nchr1\t100\t120\n');
    const panelBytesChanged = new TextEncoder().encode('chr2\t200\t230\nchr1\t100\t120\n');

    const executedStepIds: string[] = [];
    const countingExecutor: RecipeStepExecutor = async (input) => {
      executedStepIds.push(input.step.stepId);
      return baseExecutor(input);
    };
    Object.defineProperty(countingExecutor, 'supportsStreaming', { value: true, enumerable: true });
    Object.defineProperty(countingExecutor, 'createStreamSession', {
      value: baseExecutor.createStreamSession,
      enumerable: true,
    });

    const stageCutStore = createMemoryBrowserStageStore({ keepCheckpoints: true, verifyDigestOnResume: true });

    // Run 1: cold cache writes Wave 0 (`merge_panel`) checkpoint.
    const run1 = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(run1.phase).toBe('completed');
    expect(run1.checkpointCount).toBe(1);
    expect(run1.resumedStepIds).toBeUndefined();
    expect(executedStepIds).toContain('merge_panel');
    expect(run1.steps.find((s) => s.stepId === 'merge_panel')?.resumedFromCheckpoint).toBeUndefined();

    // Run 2: simulated reload skips Wave 0 WASM execution completely, bit-identical output & receipt digests!
    executedStepIds.length = 0;
    const run2 = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(run2.phase).toBe('completed');
    expect(executedStepIds).not.toContain('merge_panel');
    expect(run2.resumedStepIds).toEqual(['merge_panel']);
    expect(run2.checkpointCount).toBe(1);
    expect(run2.steps.find((s) => s.stepId === 'merge_panel')?.resumedFromCheckpoint).toBe(true);
    expect(run2.finalOutputBytes).toEqual(run1.finalOutputBytes);
    expect(run2.finalOutputSha256).toBe(run1.finalOutputSha256);
    expect(run2.inputDigests).toEqual(run1.inputDigests);

    // Run 3: changed panel input MUST miss cache and recompute Wave 0.
    executedStepIds.length = 0;
    const run3 = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytesChanged]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(run3.phase).toBe('completed');
    expect(executedStepIds).toContain('merge_panel');
    expect(run3.resumedStepIds).toBeUndefined();

    // Run 4: changed Wave 0 config MUST miss cache and recompute Wave 0.
    const modifiedSteps = clinicalPlan.steps.map((s) =>
      s.stepId === 'merge_panel' ? { ...s, config: { ...s.config, distance: 10 } } : s,
    );
    executedStepIds.length = 0;
    const run4 = await runRecipePipeline(
      modifiedSteps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(run4.phase).toBe('completed');
    expect(executedStepIds).toContain('merge_panel');
    expect(run4.resumedStepIds).toBeUndefined();

    // Run 5: clear() wipes all checkpoints so original inputs recompute Wave 0.
    await stageCutStore.clear();
    executedStepIds.length = 0;
    const run5 = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(run5.phase).toBe('completed');
    expect(executedStepIds).toContain('merge_panel');
    expect(run5.resumedStepIds).toBeUndefined();

    // Run 6: OPFS mock directory store rejects corrupted .bin bytes and truncated length fail-closed!
    const files = new Map<string, Uint8Array>();
    const mockDir = {
      async getFileHandle(name: string, opts?: { create?: boolean }) {
        if (!files.has(name)) {
          if (!opts?.create) throw new Error(`NotFoundError: ${name}`);
          files.set(name, new Uint8Array(0));
        }
        return {
          name,
          async getFile() {
            return new Blob([files.get(name)!.slice().buffer]);
          },
          async createWritable() {
            const chunks: Uint8Array[] = [];
            return {
              async write(data: Uint8Array) {
                chunks.push(data.slice());
              },
              async close() {
                const total = chunks.reduce((sum, c) => sum + c.byteLength, 0);
                const merged = new Uint8Array(total);
                let off = 0;
                for (const c of chunks) {
                  merged.set(c, off);
                  off += c.byteLength;
                }
                files.set(name, merged);
              },
              async abort() {},
            };
          },
        };
      },
      async removeEntry(name: string) {
        files.delete(name);
      },
      async *keys() {
        for (const k of files.keys()) yield k;
      },
    };
    const opfsStore = createOpfsStageStore(mockDir, {
      keepCheckpoints: true,
      verifyDigestOnResume: true,
      preferSyncAccessHandle: false,
    });
    const opfsRun1 = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore: opfsStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(opfsRun1.phase).toBe('completed');
    const binName = [...files.keys()].find((k) => k.endsWith('.bin'));
    expect(binName).toBeDefined();

    // Flip 1 byte in .bin -> fail-closed null -> recomputes Wave 0 cleanly.
    const tampered = files.get(binName!)!.slice();
    tampered[0] ^= 0xff;
    files.set(binName!, tampered);
    executedStepIds.length = 0;
    const opfsRun2 = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore: opfsStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(opfsRun2.phase).toBe('completed');
    expect(executedStepIds).toContain('merge_panel');
    expect(opfsRun2.resumedStepIds).toBeUndefined();
    expect(opfsRun2.finalOutputSha256).toBe(opfsRun1.finalOutputSha256);

    // Truncate .bin -> fail-closed null -> recomputes Wave 0 cleanly.
    files.set(binName!, files.get(binName!)!.subarray(0, 2));
    executedStepIds.length = 0;
    const opfsRun3 = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: countingExecutor,
        recipeRef: clinicalPlan.recipeRef,
        stageCutStore: opfsStore,
        resumeFromCheckpoints: true,
      },
    );
    expect(opfsRun3.phase).toBe('completed');
    expect(executedStepIds).toContain('merge_panel');
    expect(opfsRun3.finalOutputSha256).toBe(opfsRun1.finalOutputSha256);

    // Confirm key formula is deterministic and sensitive to recipeVersion.
    const k1 = computeBrowserStageCutKey({
      recipeId: 'r',
      recipeVersion: '1.0.0',
      stepId: 's',
      toolId: 't',
      toolVersion: '1.0.0',
      config: { b: 1, a: 2 },
      upstreamDigests: { input: { bytes: 3, sha256: 'a'.repeat(64) } },
    });
    const k2 = computeBrowserStageCutKey({
      recipeId: 'r',
      recipeVersion: '1.0.0',
      stepId: 's',
      toolId: 't',
      toolVersion: '1.0.0',
      config: { a: 2, b: 1 },
      upstreamDigests: { input: { bytes: 3, sha256: 'a'.repeat(64) } },
    });
    const k3 = computeBrowserStageCutKey({
      recipeId: 'r',
      recipeVersion: '2.0.0',
      stepId: 's',
      toolId: 't',
      toolVersion: '1.0.0',
      config: { a: 2, b: 1 },
      upstreamDigests: { input: { bytes: 3, sha256: 'a'.repeat(64) } },
    });
    expect(k1).toBe(k2);
    expect(k1).not.toBe(k3);
  });

  it('streams single-sink lockstep and multi-sink JSON bundle outputs directly through onOutputChunk without retaining finalOutputBytes/Blob', async () => {
    const loadModule = loadDiskModule(publicCatalogDir);
    const executor = createAdapterStepExecutor();

    // 1. Single-sink multi-wave lockstep recipe (clinical-panel-vcf-qc)
    const clinicalPlan = resolveRecipePipeline(publicCatalog, loadClinicalPanelQcRecipe(publicCatalog));
    expect(clinicalPlan.ok).toBe(true);
    if (!clinicalPlan.ok) return;
    const vcfBytes = new TextEncoder().encode([
      '##fileformat=VCFv4.2',
      '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
      'chr1\t105\t.\tA\tG\t50\tPASS\t.',
      'chr2\t205\t.\tC\tG\t35\tPASS\t.',
      '',
    ].join('\n'));
    const panelBytes = new TextEncoder().encode('chr2\t200\t220\nchr1\t100\t120\n');

    const baseline = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      { loadModule, executeStep: executor, recipeRef: clinicalPlan.recipeRef },
    );
    const chunks: Uint8Array[] = [];
    const streamed = await runRecipePipeline(
      clinicalPlan.steps,
      { variants: new Blob([vcfBytes]), panel: new Blob([panelBytes]) },
      {
        loadModule,
        executeStep: executor,
        recipeRef: clinicalPlan.recipeRef,
        streamToSink: true,
        onOutputChunk: async (chunk) => {
          chunks.push(chunk.slice());
        },
      },
    );
    const reassembled = new Uint8Array(chunks.reduce((s, c) => s + c.byteLength, 0));
    let off = 0;
    for (const c of chunks) {
      reassembled.set(c, off);
      off += c.byteLength;
    }
    expect(streamed.phase).toBe('completed');
    expect(streamed.streamedToSink).toBe(true);
    expect(streamed.finalOutputBytes).toBeUndefined();
    expect(streamed.finalOutputBlob).toBeUndefined();
    expect(reassembled).toEqual(baseline.finalOutputBytes);
    expect(streamed.finalOutputSha256).toBe(baseline.finalOutputSha256);
    expect(streamed.inputDigests).toEqual(baseline.inputDigests);

    // 2. Multi-sink JSON bundle recipe (fastq-qc-bundle)
    const bundlePlan = resolveRecipePipeline(publicCatalog, loadFastqQcBundleRecipe(publicCatalog));
    expect(bundlePlan.ok).toBe(true);
    if (!bundlePlan.ok) return;
    const readsBytes = new Uint8Array(readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-filter/1.0.0/reads.fq')));
    const bundleBaseline = await runRecipePipeline(
      bundlePlan.steps,
      new Blob([readsBytes]),
      { loadModule, executeStep: executor, recipeRef: bundlePlan.recipeRef },
    );
    const bundleChunks: Uint8Array[] = [];
    const bundleStreamed = await runRecipePipeline(
      bundlePlan.steps,
      new Blob([readsBytes]),
      {
        loadModule,
        executeStep: executor,
        recipeRef: bundlePlan.recipeRef,
        streamToSink: true,
        chunkBytes: 64,
        onOutputChunk: async (chunk) => {
          bundleChunks.push(chunk.slice());
        },
      },
    );
    const reassembledBundle = new Uint8Array(bundleChunks.reduce((s, c) => s + c.byteLength, 0));
    let bOff = 0;
    for (const c of bundleChunks) {
      reassembledBundle.set(c, bOff);
      bOff += c.byteLength;
    }
    expect(bundleStreamed.phase).toBe('completed');
    expect(bundleStreamed.streamedToSink).toBe(true);
    expect(bundleStreamed.finalOutputBytes).toBeUndefined();
    expect(bundleStreamed.finalOutputBlob).toBeUndefined();
    expect(bundleChunks.length).toBeGreaterThan(1);
    expect(reassembledBundle).toEqual(bundleBaseline.finalOutputBytes);
    expect(bundleStreamed.finalOutputSha256).toBe(bundleBaseline.finalOutputSha256);
    expect(bundleStreamed.inputDigests).toEqual(bundleBaseline.inputDigests);
  });

  it('plans and streams moonwater.bam-cat-and-index variadic inputs and named binary outputs (alignments + index) with per-port disk sinks', async () => {
    const publicCatalog = loadCatalog(publicCatalogDir);
    const bamCatRecipe = publicCatalog.documents.recipes.find(
      (r) => r.ref.id === 'moonwater.bam-cat-and-index',
    );
    expect(bamCatRecipe).toBeDefined();
    if (!bamCatRecipe) return;

    const plan = resolveRecipePipeline(publicCatalog, bamCatRecipe);
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;
    expect(plan.hasExplicitInputs).toBe(true);
    expect(plan.hasExplicitOutputs).toBe(true);
    expect(plan.hasVariadicInputs).toBe(true);
    expect(plan.recipeOutputs?.map((o) => o.name)).toEqual(['alignments', 'index']);

    const presets = recipeInputPresetsForPort(publicCatalog, plan.steps[0], 'alignments');
    expect(presets.length).toBeGreaterThanOrEqual(1);
    expect(presets[0].assets?.length).toBe(2);

    const loadModule = async (artifact: Artifact) =>
      new Uint8Array(readFileSync(join(publicCatalogDir, artifact.asset.path)));
    const executor = createAdapterStepExecutor();

    const batch1 = new Uint8Array(
      readFileSync(join(publicCatalogDir, 'assets/moonwater.bam-cat/0.1.0/dorado_batch1.bam')),
    );
    const batch2 = new Uint8Array(
      readFileSync(join(publicCatalogDir, 'assets/moonwater.bam-cat/0.1.0/dorado_batch2.bam')),
    );
    const expectedBam = new Uint8Array(
      readFileSync(join(publicCatalogDir, 'assets/moonwater.bam-cat/0.1.0/dorado_expected.bam')),
    );
    const expectedBai = new Uint8Array(
      readFileSync(join(publicCatalogDir, 'assets/moonwater.bam-index/0.1.0/dorado_unaligned.bam.bai')),
    );

    const inMem = await runRecipePipeline(
      plan.steps,
      { alignments: [new Blob([batch1]), new Blob([batch2])] },
      {
        loadModule,
        executeStep: executor,
        recipeRef: plan.recipeRef,
        recipeOutputs: bamCatRecipe.outputs,
        chunkBytes: 128,
      },
    );

    expect(inMem.phase).toBe('completed');
    expect(inMem.namedOutputs?.alignments?.bytes).toEqual(expectedBam);
    expect(inMem.namedOutputs?.index?.bytes).toEqual(expectedBai);
    expect(inMem.inputDigests?.alignments).toBeDefined();

    // Multi-sink streaming mode: both outputs stream straight to per-port callbacks without buffering bytes in RAM.
    const sinkChunks: Record<string, Uint8Array[]> = { alignments: [], index: [] };
    const streamed = await runRecipePipeline(
      plan.steps,
      { alignments: [new Blob([batch1]), new Blob([batch2])] },
      {
        loadModule,
        executeStep: executor,
        recipeRef: plan.recipeRef,
        recipeOutputs: bamCatRecipe.outputs,
        outputSinkNames: ['alignments', 'index'],
        chunkBytes: 64,
        onNamedOutputChunk: async (port, chunk) => {
          sinkChunks[port].push(chunk.slice());
        },
      },
    );

    const concat = (parts: Uint8Array[]) => {
      const out = new Uint8Array(parts.reduce((s, c) => s + c.byteLength, 0));
      let off = 0;
      for (const c of parts) {
        out.set(c, off);
        off += c.byteLength;
      }
      return out;
    };

    expect(streamed.phase).toBe('completed');
    expect(streamed.streamedToSink).toBe(true);
    expect(streamed.namedOutputs?.alignments?.streamedToSink).toBe(true);
    expect(streamed.namedOutputs?.index?.streamedToSink).toBe(true);
    expect(streamed.namedOutputs?.alignments?.bytes).toBeUndefined();
    expect(streamed.namedOutputs?.index?.bytes).toBeUndefined();
    expect(concat(sinkChunks.alignments)).toEqual(expectedBam);
    expect(concat(sinkChunks.index)).toEqual(expectedBai);
    expect(streamed.namedOutputs?.alignments?.sha256).toBe(inMem.namedOutputs?.alignments?.sha256);
    expect(streamed.namedOutputs?.index?.sha256).toBe(inMem.namedOutputs?.index?.sha256);
    expect(streamed.inputDigests).toEqual(inMem.inputDigests);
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

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import type { Catalog, CatalogSnapshot, Documents, Recipe } from '../catalog/types.ts';
import {
  GZIP_DECOMPRESS_ABI,
  GZIP_DECOMPRESS_TOOL_ID,
  executeToolWithOptionalGzip,
  findGzipDecompressArtifact,
  formatGzipDecompressionNotice,
  hasGzipExtension,
  hasGzipMagic,
  isBinaryUpload,
} from './gzipBoundary.ts';
import {
  RecipeTimeoutError,
  createAdapterStepExecutor,
  resolveRecipePipeline,
  runRecipePipeline,
} from './recipeRunner.ts';

const publicCatalogDir = fileURLToPath(new URL('../../public/catalog/', import.meta.url));
const gzipFixturesDir = fileURLToPath(new URL('../../../crates/gzip-decompress/fixtures/', import.meta.url));

function loadCatalog(dir: string): Catalog {
  const snapshot = JSON.parse(readFileSync(join(dir, 'snapshot.json'), 'utf8')) as CatalogSnapshot;
  const documents = JSON.parse(readFileSync(join(dir, 'documents.json'), 'utf8')) as Documents;
  return { snapshot, documents };
}

function toUint8(buf: Buffer): Uint8Array {
  return new Uint8Array(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength));
}

function loadDiskModule(dir: string) {
  return async (artifact: { asset: { path: string } }) => toUint8(readFileSync(join(dir, artifact.asset.path)));
}

function findRecipe(catalog: Catalog, id: string): Recipe {
  const recipe = catalog.documents.recipes.find((item) => item.ref.id === id);
  if (!recipe) throw new Error(`Recipe ${id} not found in catalog`);
  return recipe;
}

describe('gzipBoundary helpers', () => {
  const publicCatalog = loadCatalog(publicCatalogDir);

  it('resolves the redistributable moonwater.gzip-decompress browser WASM artifact and refuses restricted copies', () => {
    const artifact = findGzipDecompressArtifact(publicCatalog);
    expect(artifact).toBeDefined();
    expect(artifact?.id).toBe('art-gzip-decompress-wasm');
    expect(artifact?.subject.id).toBe(GZIP_DECOMPRESS_TOOL_ID);
    expect(artifact?.interface).toBe(GZIP_DECOMPRESS_ABI);

    const restricted: Catalog = {
      ...publicCatalog,
      snapshot: {
        ...publicCatalog.snapshot,
        artifacts: publicCatalog.snapshot.artifacts.map((item) =>
          item.id === 'art-gzip-decompress-wasm'
            ? { ...item, asset: { ...item.asset, redistribution: 'restricted' as const } }
            : item,
        ),
      },
    };
    expect(findGzipDecompressArtifact(restricted)).toBeUndefined();
  });

  it('classifies binary/gzip uploads without UTF-8 corruption while keeping plain text editable', () => {
    const sampleGz = toUint8(readFileSync(join(gzipFixturesDir, 'sample.fa.gz')));
    const plainFa = new TextEncoder().encode('>c1\nACGT\n');

    expect(hasGzipExtension('sample.fa.gz')).toBe(true);
    expect(hasGzipExtension('bgzf-multi.bed.bgz')).toBe(true);
    expect(hasGzipExtension('reads.fq.BGZF')).toBe(true);
    expect(hasGzipExtension('sample.fa')).toBe(false);

    expect(hasGzipMagic(sampleGz)).toBe(true);
    expect(hasGzipMagic(plainFa)).toBe(false);

    expect(isBinaryUpload('sample.fa.gz', sampleGz)).toBe(true);
    expect(isBinaryUpload('renamed.bin', sampleGz)).toBe(true);
    expect(isBinaryUpload('nul.dat', new Uint8Array([0x41, 0x00, 0x42]))).toBe(true);
    expect(isBinaryUpload('sample.fa', plainFa)).toBe(false);
  });
});

describe.runIf(typeof WebAssembly === 'object')('end-to-end sealed WASM opt-in gzip decompression boundary', () => {
  const publicCatalog = loadCatalog(publicCatalogDir);
  const gzipArtifact = findGzipDecompressArtifact(publicCatalog);
  if (!gzipArtifact) throw new Error('Expected art-gzip-decompress-wasm in public catalog');

  const gzipWasm = toUint8(readFileSync(join(publicCatalogDir, gzipArtifact.asset.path)));
  const seqStatsWasm = toUint8(
    readFileSync(join(publicCatalogDir, 'assets/moonwater.seq-stats/1.0.0/moonwater_seq_stats_wasm.wasm')),
  );
  const sampleFaGz = toUint8(readFileSync(join(gzipFixturesDir, 'sample.fa.gz')));
  const bgzfBedGz = toUint8(readFileSync(join(gzipFixturesDir, 'bgzf-multi.bed.gz')));
  const plainText = toUint8(readFileSync(join(gzipFixturesDir, 'invalid-plain.txt')));

  it('chains sealed moonwater.gzip-decompress into moonwater.seq-stats on sample.fa.gz', async () => {
    let tick = 10;
    const result = await executeToolWithOptionalGzip({
      toolId: 'moonwater.seq-stats',
      adapterId: GZIP_DECOMPRESS_ABI,
      moduleBytes: seqStatsWasm,
      inputBytes: sampleFaGz,
      config: { format: 'fasta' },
      gzipDecompress: { artifact: gzipArtifact, moduleBytes: gzipWasm },
      now: () => {
        tick += 4;
        return tick;
      },
    });

    expect(result.decompression).toBeDefined();
    expect(result.decompression?.inputBytes).toBe(49);
    expect(result.decompression?.outputBytes).toBe(36);
    expect(result.decompression?.artifactSha256).toBe(gzipArtifact.asset.sha256);
    expect(result.decompression?.decompressedSha256).toHaveLength(64);
    expect(formatGzipDecompressionNotice(result.decompression!)).toBe(
      'Decompressed via moonwater.gzip-decompress (49 B → 36 B in 4 ms)',
    );

    const stats = JSON.parse(new TextDecoder().decode(result.outputBytes)) as Record<string, unknown>;
    expect(stats).toEqual({
      baseCounts: { a: 4, c: 4, g: 4, n: 0, other: 0, t: 4, u: 0 },
      calledBases: 16,
      emptyRecordCount: 0,
      gcBases: 8,
      l50: 1,
      maxLength: 8,
      minLength: 8,
      n50: 8,
      recordCount: 2,
      totalBases: 16,
    });
  });

  it('keeps default behavior unchanged (compressed_input) and fails fast on non-gzip/empty/self-combination', async () => {
    // Without opt-in, seq-stats still rejects .gz with compressed_input.
    await expect(
      executeToolWithOptionalGzip({
        toolId: 'moonwater.seq-stats',
        adapterId: GZIP_DECOMPRESS_ABI,
        moduleBytes: seqStatsWasm,
        inputBytes: sampleFaGz,
        config: { format: 'fasta' },
      }),
    ).rejects.toMatchObject({
      failure: 'input',
      message: expect.stringContaining('compressed_input'),
    });

    // With opt-in on plain text -> invalid_gzip.
    await expect(
      executeToolWithOptionalGzip({
        toolId: 'moonwater.seq-stats',
        adapterId: GZIP_DECOMPRESS_ABI,
        moduleBytes: seqStatsWasm,
        inputBytes: plainText,
        config: { format: 'fasta' },
        gzipDecompress: { artifact: gzipArtifact, moduleBytes: gzipWasm },
      }),
    ).rejects.toMatchObject({
      failure: 'input',
      message: expect.stringContaining('invalid_gzip'),
    });

    // With opt-in on empty bytes -> empty_input.
    await expect(
      executeToolWithOptionalGzip({
        toolId: 'moonwater.seq-stats',
        adapterId: GZIP_DECOMPRESS_ABI,
        moduleBytes: seqStatsWasm,
        inputBytes: new Uint8Array(0),
        config: { format: 'fasta' },
        gzipDecompress: { artifact: gzipArtifact, moduleBytes: gzipWasm },
      }),
    ).rejects.toMatchObject({
      failure: 'input',
      message: expect.stringContaining('empty_input'),
    });

    // Combining opt-in decompression with moonwater.gzip-decompress itself -> config error.
    await expect(
      executeToolWithOptionalGzip({
        toolId: GZIP_DECOMPRESS_TOOL_ID,
        adapterId: GZIP_DECOMPRESS_ABI,
        moduleBytes: gzipWasm,
        inputBytes: sampleFaGz,
        config: {},
        gzipDecompress: { artifact: gzipArtifact, moduleBytes: gzipWasm },
      }),
    ).rejects.toMatchObject({ failure: 'config' });
  });

  it('chains sealed moonwater.gzip-decompress into moonwater.bed-merge-and-stats on bgzf-multi.bed.gz', async () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.bed-merge-and-stats'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const result = await runRecipePipeline(plan.steps, bgzfBedGz, {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
      gzipDecompressArtifact: gzipArtifact,
    });

    expect(result.phase).toBe('completed');
    expect(result.decompression).toBeDefined();
    expect(result.decompression?.inputBytes).toBe(116);
    expect(result.decompression?.outputBytes).toBe(35);
    expect(result.decompression?.decompressedSha256).toHaveLength(64);
    expect(result.steps.map((s) => s.status)).toEqual(['ok', 'ok']);
    expect(result.steps[0].inputBytes).toBe(35);
    expect(result.steps[0].preview).toBe('chr1\t10\t40\nchr2\t100\t150\n');

    const bedStats = JSON.parse(new TextDecoder().decode(result.finalOutputBytes)) as Record<string, unknown>;
    expect(bedStats).toEqual({
      chromCount: 2,
      chromosomes: [
        { chrom: 'chr1', intervalCount: 1, mergedBases: 30, mergedIntervalCount: 1, totalBases: 30 },
        { chrom: 'chr2', intervalCount: 1, mergedBases: 50, mergedIntervalCount: 1, totalBases: 50 },
      ],
      intervalCount: 2,
      maxLength: 50,
      medianLength: 30,
      mergedBases: 80,
      mergedIntervalCount: 2,
      minLength: 30,
      totalBases: 80,
    });
  });

  it('fails fast before step 1 when recipe opt-in gzip decompression receives plain text, empty bytes, cancellation, or timeout', async () => {
    const plan = resolveRecipePipeline(publicCatalog, findRecipe(publicCatalog, 'moonwater.bed-merge-and-stats'));
    expect(plan.ok).toBe(true);
    if (!plan.ok) return;

    const plainFailed = await runRecipePipeline(plan.steps, plainText, {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
      gzipDecompressArtifact: gzipArtifact,
    });
    expect(plainFailed.phase).toBe('failed');
    expect(plainFailed.failure).toBe('input');
    expect(plainFailed.failedStepId).toBe('gzip-decompress');
    expect(plainFailed.summary).toContain('invalid_gzip');
    expect(plainFailed.steps.map((s) => s.status)).toEqual(['idle', 'idle']);

    const emptyFailed = await runRecipePipeline(plan.steps, new Uint8Array(0), {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: createAdapterStepExecutor(),
      gzipDecompressArtifact: gzipArtifact,
    });
    expect(emptyFailed.phase).toBe('failed');
    expect(emptyFailed.failure).toBe('input');
    expect(emptyFailed.failedStepId).toBe('gzip-decompress');
    expect(emptyFailed.summary).toContain('empty_input');
    expect(emptyFailed.steps.map((s) => s.status)).toEqual(['idle', 'idle']);

    const abort = new AbortController();
    const canceled = await runRecipePipeline(plan.steps, bgzfBedGz, {
      signal: abort.signal,
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: async ({ step }) => {
        if (step.stepId === 'gzip-decompress') abort.abort();
        return { outputBytes: new Uint8Array(0), warnings: [] };
      },
      gzipDecompressArtifact: gzipArtifact,
    });
    expect(canceled.phase).toBe('canceled');
    expect(canceled.steps.map((s) => s.status)).toEqual(['idle', 'idle']);

    const timedOut = await runRecipePipeline(plan.steps, bgzfBedGz, {
      loadModule: loadDiskModule(publicCatalogDir),
      executeStep: async ({ step }) => {
        if (step.stepId === 'gzip-decompress') {
          throw new RecipeTimeoutError('Timed out while running step "gzip-decompress". The execution worker was terminated.');
        }
        return { outputBytes: new Uint8Array(0), warnings: [] };
      },
      gzipDecompressArtifact: gzipArtifact,
    });
    expect(timedOut.phase).toBe('timed-out');
    expect(timedOut.failedStepId).toBe('gzip-decompress');
    expect(timedOut.steps.map((s) => s.status)).toEqual(['idle', 'idle']);
  });
});

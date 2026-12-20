import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import { MoonwaterWasmError, runMoonwaterTool } from '../dist/abi.js';
import { runMoonwaterRecipe } from '../dist/recipe.js';
import { sha256Hex } from '../dist/sha256.js';
import {
  createMemoryStageStore,
  createOpfsFileSink,
  createOpfsStageStore,
  createSyncAccessSource,
  createWritableStreamSink,
} from '../dist/sink.js';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const assetsDir = join(repoRoot, 'web/public/catalog/assets');
const recipesDir = join(repoRoot, 'recipes');

function readAsset(relPath) {
  const buf = readFileSync(join(assetsDir, relPath));
  return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
}

function wasmPathForTool(toolId, version) {
  const stem = `${toolId.replace(/^moonwater\./, 'moonwater_').replaceAll('-', '_')}_wasm.wasm`;
  return join(assetsDir, toolId, version, stem);
}

function readToolWasm(toolId, version = '1.0.0') {
  const buf = readFileSync(wasmPathForTool(toolId, version));
  return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
}

function concatBytes(chunks) {
  let total = 0;
  for (const c of chunks) total += c.byteLength;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.byteLength;
  }
  return out;
}

/**
 * Create a collector StreamOutputSink that optionally simulates async backpressure
 * and records every lifecycle event.
 */
function createCollectorSink(options = {}) {
  const chunks = [];
  let finished = false;
  let aborted = false;
  let abortReason;
  let activeWrites = 0;
  let maxConcurrentWrites = 0;
  let writeCount = 0;

  const sink = {
    async write(chunk) {
      activeWrites += 1;
      if (activeWrites > maxConcurrentWrites) maxConcurrentWrites = activeWrites;
      writeCount += 1;
      try {
        if (options.failOnWriteNumber === writeCount) {
          throw new Error(options.failMessage ?? 'Simulated sink write power loss');
        }
        if (options.asyncDelayMs) {
          await new Promise((resolve) => setTimeout(resolve, options.asyncDelayMs));
        } else {
          await Promise.resolve();
        }
        chunks.push(new Uint8Array(chunk));
      } finally {
        activeWrites -= 1;
      }
    },
    async finish() {
      finished = true;
    },
    async abort(reason) {
      aborted = true;
      abortReason = reason;
    },
  };

  return {
    sink,
    getBytes: () => concatBytes(chunks),
    get chunkCount() {
      return chunks.length;
    },
    get finished() {
      return finished;
    },
    get aborted() {
      return aborted;
    },
    get abortReason() {
      return abortReason;
    },
    get maxConcurrentWrites() {
      return maxConcurrentWrites;
    },
  };
}

/**
 * Realistic in-memory OPFS directory mock supporting:
 * - mode `'sync'`: `createSyncAccessHandle()` (exclusive lock) + `getFile()`
 * - mode `'writable'`: `createWritable()` + `getFile()`
 * - mode `'sync-only'`: `createSyncAccessHandle()` only (no `getFile()`)
 */
function createMockOpfsDirectory(options = {}) {
  const mode = options.mode ?? 'sync';
  const maxWriteBytesPerCall = options.maxWriteBytesPerCall ?? Number.POSITIVE_INFINITY;
  const files = new Map(); // name -> Uint8Array
  const locked = new Set();
  const stats = {
    syncOpenCount: 0,
    writableOpenCount: 0,
    flushCount: 0,
    closeCount: 0,
    removeCount: 0,
    getFileCount: 0,
  };

  const makeFileHandle = (name) => {
    const handle = { name };

    if (mode !== 'sync-only') {
      handle.getFile = async () => {
        if (locked.has(name)) {
          throw new Error(`OPFS file "${name}" is exclusively locked by an open SyncAccessHandle.`);
        }
        stats.getFileCount += 1;
        const data = files.get(name);
        if (!data) throw new Error(`NotFoundError: ${name}`);
        return new Blob([new Uint8Array(data)], { type: 'application/octet-stream' });
      };
    }

    if (mode === 'sync' || mode === 'sync-only') {
      handle.createSyncAccessHandle = async () => {
        if (locked.has(name)) {
          throw new Error(`NoModificationAllowedError: "${name}" already has an open SyncAccessHandle.`);
        }
        locked.add(name);
        stats.syncOpenCount += 1;
        let closed = false;
        let buf = new Uint8Array(files.get(name) ?? 0);

        const ensureOpen = () => {
          if (closed) throw new Error(`InvalidStateError: SyncAccessHandle for "${name}" is closed.`);
        };

        return {
          write(src, opts = {}) {
            ensureOpen();
            const at = opts.at ?? 0;
            const take = Math.min(src.byteLength, maxWriteBytesPerCall);
            const needed = at + take;
            if (needed > buf.byteLength) {
              const next = new Uint8Array(needed);
              next.set(buf);
              buf = next;
            }
            buf.set(src.subarray(0, take), at);
            files.set(name, buf);
            return take;
          },
          read(dst, opts = {}) {
            ensureOpen();
            const at = opts.at ?? 0;
            if (at >= buf.byteLength) return 0;
            const avail = Math.min(dst.byteLength, buf.byteLength - at);
            dst.set(buf.subarray(at, at + avail), 0);
            return avail;
          },
          truncate(newSize) {
            ensureOpen();
            const next = new Uint8Array(newSize);
            next.set(buf.subarray(0, Math.min(newSize, buf.byteLength)));
            buf = next;
            files.set(name, buf);
          },
          getSize() {
            ensureOpen();
            return buf.byteLength;
          },
          flush() {
            ensureOpen();
            stats.flushCount += 1;
            files.set(name, new Uint8Array(buf));
          },
          close() {
            if (closed) return;
            closed = true;
            stats.closeCount += 1;
            files.set(name, new Uint8Array(buf));
            locked.delete(name);
          },
        };
      };
    }

    if (mode === 'writable') {
      handle.createWritable = async (opts = {}) => {
        stats.writableOpenCount += 1;
        let closed = false;
        const staged = opts.keepExistingData && files.has(name) ? [new Uint8Array(files.get(name))] : [];
        return {
          async write(chunk) {
            if (closed) throw new Error('Writable stream is closed.');
            staged.push(new Uint8Array(chunk));
          },
          async close() {
            if (closed) return;
            closed = true;
            stats.closeCount += 1;
            files.set(name, concatBytes(staged));
          },
          async abort() {
            if (closed) return;
            closed = true;
            staged.length = 0;
          },
        };
      };
    }

    return handle;
  };

  const directory = {
    name: `mock-opfs-${mode}`,
    async getFileHandle(name, opts = {}) {
      if (!files.has(name)) {
        if (!opts.create) {
          throw new Error(`NotFoundError: ${name}`);
        }
        files.set(name, new Uint8Array(0));
      }
      return makeFileHandle(name);
    },
    async removeEntry(name) {
      if (!files.has(name)) {
        throw new Error(`NotFoundError: ${name}`);
      }
      if (locked.has(name)) {
        throw new Error(`NoModificationAllowedError: "${name}" is locked.`);
      }
      files.delete(name);
      stats.removeCount += 1;
    },
    async *keys() {
      for (const key of files.keys()) {
        yield key;
      }
    },
  };

  return {
    directory,
    stats,
    listFiles: () => [...files.keys()].sort(),
    readRaw: (name) => (files.has(name) ? new Uint8Array(files.get(name)) : null),
    writeRaw: (name, bytes) => {
      files.set(name, new Uint8Array(bytes));
    },
    deleteRaw: (name) => {
      files.delete(name);
    },
    isLocked: (name) => locked.has(name),
  };
}

describe('StreamOutputSink adapters (WritableStream & OPFS handles)', () => {
  it('streams through native Web WritableStream with backpressure and releases lock on finish and abort', async () => {
    const received = [];
    let closed = false;
    let inFlight = 0;
    let maxInFlight = 0;

    const writable = new WritableStream({
      async write(chunk) {
        inFlight += 1;
        if (inFlight > maxInFlight) maxInFlight = inFlight;
        await new Promise((resolve) => setTimeout(resolve, 2));
        received.push(new Uint8Array(chunk));
        inFlight -= 1;
      },
      close() {
        closed = true;
      },
    });

    const sink = createWritableStreamSink(writable);
    await sink.write(new TextEncoder().encode('hello '));
    await sink.write(new Uint8Array(0));
    await sink.write(new TextEncoder().encode('moonwater'));
    await sink.finish();
    // Idempotent second finish
    await sink.finish();

    assert.equal(closed, true);
    assert.equal(writable.locked, false);
    assert.equal(maxInFlight, 1);
    assert.equal(new TextDecoder().decode(concatBytes(received)), 'hello moonwater');

    // Abort path with explicit WritableStreamDefaultWriter
    let abortSeen = null;
    const abortableStream = new WritableStream({
      abort(reason) {
        abortSeen = reason;
      },
    });
    const writer = abortableStream.getWriter();
    const writerSink = createWritableStreamSink(writer);
    await writerSink.abort(new Error('boom'));
    assert.equal(abortableStream.locked, false);
    assert.ok(abortSeen instanceof Error && abortSeen.message === 'boom');
  });

  it('writes sequentially with createOpfsFileSink on SyncAccessHandle (handling partial writes & stale data)', async () => {
    const mock = createMockOpfsDirectory({ mode: 'sync', maxWriteBytesPerCall: 5 });
    mock.writeRaw('out.bin', new TextEncoder().encode('STALE_DATA_THAT_MUST_BE_TRUNCATED_COMPLETELY'));

    const fh = await mock.directory.getFileHandle('out.bin', { create: false });
    const syncHandle = await fh.createSyncAccessHandle();
    const sink = createOpfsFileSink(syncHandle);

    await sink.write(new TextEncoder().encode('0123456789ABCDEF'));
    await sink.write(new TextEncoder().encode('GHIJ'));
    await sink.finish();

    assert.equal(mock.isLocked('out.bin'), false);
    assert.equal(mock.stats.flushCount, 1);
    assert.equal(mock.stats.closeCount, 1);
    assert.equal(new TextDecoder().decode(mock.readRaw('out.bin')), '0123456789ABCDEFGHIJ');
  });

  it('supports createSyncAccessSource as a StreamInputSource for O(1) RAM reads', async () => {
    const wasm = readToolWasm('moonwater.seq-filter');
    const reads = readAsset('moonwater.seq-filter/1.0.0/reads.fq');
    const mock = createMockOpfsDirectory({ mode: 'sync' });
    mock.writeRaw('reads.fq', reads);

    const fh = await mock.directory.getFileHandle('reads.fq', { create: false });
    const handle = await fh.createSyncAccessHandle();
    try {
      const source = createSyncAccessSource(handle, handle.getSize());
      const fromSync = await runMoonwaterTool({
        module: wasm,
        tool: { id: 'moonwater.seq-filter', version: '1.0.0' },
        input: source,
        config: { format: 'fastq', lineWidth: 0, maxLength: 1000, maxNBases: 10, minLength: 1 },
        chunkBytes: 19,
      });
      const fromMem = await runMoonwaterTool({
        module: wasm,
        tool: { id: 'moonwater.seq-filter', version: '1.0.0' },
        input: reads,
        config: { format: 'fastq', lineWidth: 0, maxLength: 1000, maxNBases: 10, minLength: 1 },
        chunkBytes: 4096,
      });
      assert.deepEqual(fromSync.outputBytes, fromMem.outputBytes);
      assert.deepEqual(fromSync.outputDigest, fromMem.outputDigest);
      assert.equal(fromSync.receiptJson, fromMem.receiptJson);
    } finally {
      handle.close();
    }
  });
});

describe('runMoonwaterTool with streaming outputSink on real sealed WASM modules', () => {
  it('streams moonwater.seq-filter directly to outputSink with byte-for-byte identical bytes, digest, preview, and receipt', async () => {
    const wasm = readToolWasm('moonwater.seq-filter');
    const reads = readAsset('moonwater.seq-filter/1.0.0/reads.fq');
    const config = { format: 'fastq', lineWidth: 0, maxLength: 1000, maxNBases: 10, minLength: 1 };

    const buffered = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.seq-filter', version: '1.0.0' },
      input: new Blob([reads]),
      config,
      chunkBytes: 17,
    });

    const collector = createCollectorSink({ asyncDelayMs: 1 });
    const streamed = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.seq-filter', version: '1.0.0' },
      input: new Blob([reads]),
      config,
      chunkBytes: 17,
      outputSink: collector.sink,
    });

    assert.equal(streamed.streamed, true);
    assert.equal(streamed.outputStreamedToSink, true);
    assert.equal(streamed.outputBytes, undefined);
    assert.equal(streamed.outputBlob.size, 0);
    assert.equal(collector.finished, true);
    assert.equal(collector.aborted, false);
    assert.equal(collector.maxConcurrentWrites, 1);

    assert.deepEqual(collector.getBytes(), buffered.outputBytes);
    assert.deepEqual(streamed.outputDigest, buffered.outputDigest);
    assert.deepEqual(streamed.inputDigests, buffered.inputDigests);
    assert.equal(streamed.outputTextPreview, buffered.outputTextPreview);
    assert.equal(streamed.receiptJson, buffered.receiptJson);
  });

  it('streams moonwater.seq-trim through native Web WritableStream sink', async () => {
    const wasm = readToolWasm('moonwater.seq-trim');
    const reads = readAsset('moonwater.seq-trim/1.0.0/reads-mott-adapter.fq');
    const config = {
      adapter3Prime: 'AGATCGGAAGAGC',
      adapterMaxEdits: 0,
      adapterMinOverlap: 5,
      minLength: 5,
      phredOffset: 33,
      polyGMaxMismatches: 0,
      polyGMinLen: null,
      qualityThreshold: 20,
      qualityTrimMode: 'mott',
      trim5PrimeQuality: false,
      trimLeft: 0,
      trimRight: 0,
    };

    const buffered = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.seq-trim', version: '1.0.0' },
      input: reads,
      config,
      chunkBytes: 23,
    });

    const outChunks = [];
    const writable = new WritableStream({
      write(chunk) {
        outChunks.push(new Uint8Array(chunk));
      },
    });
    const streamed = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.seq-trim', version: '1.0.0' },
      input: new Blob([reads]),
      config,
      chunkBytes: 23,
      outputSink: createWritableStreamSink(writable),
    });

    assert.equal(writable.locked, false);
    assert.equal(streamed.outputStreamedToSink, true);
    assert.equal(streamed.outputBlob.size, 0);
    assert.deepEqual(concatBytes(outChunks), buffered.outputBytes);
    assert.deepEqual(streamed.outputDigest, buffered.outputDigest);
    assert.equal(streamed.receiptJson, buffered.receiptJson);
  });

  it('streams moonwater.redact to OPFS SyncAccessHandle sink and moonwater.bam-redact (binary BGZF BAM) to OPFS WritableFileStream sink', async () => {
    // 1. moonwater.redact -> OPFS SyncAccessHandle
    const redactWasm = readToolWasm('moonwater.redact');
    const sampleFq = readAsset('moonwater.redact/1.0.0/sample.fq');
    const redactConfig = {
      chromPolicy: 'keep',
      coordinateShift: 'random_offset',
      format: 'fastq',
      infoPolicy: 'clear',
      preserveMateSuffix: true,
      qualities: 'keep',
      seed: 42,
    };
    const redactBuffered = await runMoonwaterTool({
      module: redactWasm,
      tool: { id: 'moonwater.redact', version: '1.0.0' },
      input: sampleFq,
      config: redactConfig,
      chunkBytes: 31,
    });

    const syncMock = createMockOpfsDirectory({ mode: 'sync' });
    const syncFh = await syncMock.directory.getFileHandle('redacted.fq', { create: true });
    const syncHandle = await syncFh.createSyncAccessHandle();
    const redactStreamed = await runMoonwaterTool({
      module: redactWasm,
      tool: { id: 'moonwater.redact', version: '1.0.0' },
      input: new Blob([sampleFq]),
      config: redactConfig,
      chunkBytes: 31,
      outputSink: createOpfsFileSink(syncHandle),
    });

    assert.equal(syncMock.isLocked('redacted.fq'), false);
    assert.equal(redactStreamed.outputStreamedToSink, true);
    assert.equal(redactStreamed.outputBlob.size, 0);
    assert.deepEqual(syncMock.readRaw('redacted.fq'), redactBuffered.outputBytes);
    assert.deepEqual(redactStreamed.outputDigest, redactBuffered.outputDigest);
    assert.equal(redactStreamed.receiptJson, redactBuffered.receiptJson);

    // 2. moonwater.bam-redact (1.0.0, binary BGZF BAM) -> OPFS WritableFileStream
    const bamRedactWasm = readToolWasm('moonwater.bam-redact', '1.0.0');
    const sampleBam = readAsset('moonwater.bam-redact/1.0.0/sample-phi-full.bam');
    const bamConfig = {
      auxTagPolicy: 'strip_identifying',
      compressionLevel: 6,
      requireBgzfEof: false,
      scrubHeaders: true,
      scrubReadNames: true,
      scrubSequences: true,
      seed: 20261215,
    };
    const bamBuffered = await runMoonwaterTool({
      module: bamRedactWasm,
      tool: { id: 'moonwater.bam-redact', version: '1.0.0' },
      input: sampleBam,
      config: bamConfig,
      chunkBytes: 128,
    });

    const writableMock = createMockOpfsDirectory({ mode: 'writable' });
    const writableFh = await writableMock.directory.getFileHandle('redacted.bam', { create: true });
    const writableHandle = await writableFh.createWritable({ keepExistingData: false });
    const bamStreamed = await runMoonwaterTool({
      module: bamRedactWasm,
      tool: { id: 'moonwater.bam-redact', version: '1.0.0' },
      input: new Blob([sampleBam]),
      config: bamConfig,
      chunkBytes: 128,
      outputSink: createOpfsFileSink(writableHandle),
    });

    assert.equal(bamStreamed.streamed, true);
    assert.equal(bamStreamed.outputStreamedToSink, true);
    assert.equal(bamStreamed.outputBytes, undefined);
    assert.equal(bamStreamed.outputBlob.size, 0);
    assert.deepEqual(writableMock.readRaw('redacted.bam'), bamBuffered.outputBytes);
    assert.deepEqual(bamStreamed.outputDigest, bamBuffered.outputDigest);
    assert.equal(bamStreamed.receiptJson, bamBuffered.receiptJson);
  });

  it('supports outputSink on single-shot mw_execute fallback (moonwater.bed-merge) and aborts sink cleanly on malformed input', async () => {
    // Non-streaming fallback path
    const bedWasm = readToolWasm('moonwater.bed-merge');
    const bed = readAsset('moonwater.bed-merge/1.0.0/unsorted.bed');
    const buffered = await runMoonwaterTool({
      module: bedWasm,
      tool: { id: 'moonwater.bed-merge', version: '1.0.0' },
      input: bed,
      config: { distance: 0 },
    });

    const collector = createCollectorSink();
    const streamed = await runMoonwaterTool({
      module: bedWasm,
      tool: { id: 'moonwater.bed-merge', version: '1.0.0' },
      input: new Blob([bed]),
      config: { distance: 0 },
      outputSink: collector.sink,
    });

    assert.equal(streamed.streamed, false);
    assert.equal(streamed.outputStreamedToSink, true);
    assert.equal(streamed.outputBytes, undefined);
    assert.equal(streamed.outputBlob.size, 0);
    assert.equal(collector.finished, true);
    assert.equal(collector.aborted, false);
    assert.deepEqual(collector.getBytes(), buffered.outputBytes);
    assert.deepEqual(streamed.outputDigest, buffered.outputDigest);
    assert.equal(streamed.receiptJson, buffered.receiptJson);

    // Malformed input error -> must call outputSink.abort(err) and NOT finish()
    const seqFilterWasm = readToolWasm('moonwater.seq-filter');
    const malformedFq = readAsset('moonwater.seq-filter/1.0.0/malformed-length.fq');
    const errCollector = createCollectorSink();

    await assert.rejects(
      () => runMoonwaterTool({
        module: seqFilterWasm,
        tool: { id: 'moonwater.seq-filter', version: '1.0.0' },
        input: malformedFq,
        config: { format: 'fastq', lineWidth: 0, maxLength: 1000, maxNBases: 10, minLength: 1 },
        chunkBytes: 11,
        outputSink: errCollector.sink,
      }),
      (err) => err instanceof MoonwaterWasmError && err.status === 2,
    );

    assert.equal(errCollector.finished, false);
    assert.equal(errCollector.aborted, true);
    assert.ok(errCollector.abortReason instanceof MoonwaterWasmError);
  });
});

describe('runMoonwaterRecipe with outputSink, OPFS StageCutStore, and crash/power-loss resume', () => {
  const resolveModule = (toolId, version) => readToolWasm(toolId, version);

  it('streams 2-wave clinical-panel-vcf-qc through OPFS StageCutStore (sync, writable, sync-only) + outputSink and deletes StageCut files on release', async () => {
    const recipeText = readFileSync(join(recipesDir, 'clinical-panel-vcf-qc.json'), 'utf8');
    const vcf = new Uint8Array(readFileSync(join(repoRoot, 'crates/vcf-filter/fixtures/sample.vcf')));
    const bed = new Uint8Array(readFileSync(join(repoRoot, 'crates/bed-merge/fixtures/unsorted.bed')));

    const baseline = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { variants: new Blob([vcf]), panel: new Blob([bed]) },
      chunkBytes: 29,
    });
    assert.equal(baseline.wavePlan.numWaves, 2);

    for (const mode of ['sync', 'writable', 'sync-only']) {
      const mockDir = createMockOpfsDirectory({ mode });
      const stageStore = createOpfsStageStore(mockDir.directory, {
        namespace: `panel-${mode}`,
        keepCheckpoints: false,
      });

      const outChunks = [];
      const outStream = new WritableStream({
        write(chunk) {
          outChunks.push(new Uint8Array(chunk));
        },
      });

      const run = await runMoonwaterRecipe({
        recipe: recipeText,
        resolveModule,
        inputs: { variants: new Blob([vcf]), panel: new Blob([bed]) },
        chunkBytes: 29,
        outputSink: createWritableStreamSink(outStream),
        stageStore,
      });

      assert.equal(outStream.locked, false, `mode=${mode} must release WritableStream lock`);
      assert.equal(run.outputStreamedToSink, true, `mode=${mode} must set outputStreamedToSink`);
      assert.equal(run.outputBytes, undefined);
      assert.equal(run.outputBlob.size, 0);

      assert.deepEqual(concatBytes(outChunks), baseline.outputBytes, `mode=${mode} output bytes mismatch`);
      assert.deepEqual(run.outputDigest, baseline.outputDigest);
      assert.equal(run.outputTextPreview, baseline.outputTextPreview);
      assert.deepEqual(run.inputDigests, baseline.inputDigests);
      assert.deepEqual(run.steps, baseline.steps);
      assert.equal(run.receiptJson, baseline.receiptJson);

      // Zero-leftover privacy: release() deleted both .bin and .meta.json once Wave 1 finished!
      assert.deepEqual(mockDir.listFiles(), [], `mode=${mode} must clean up StageCut files after release`);
      assert.ok(mockDir.stats.removeCount >= 2, `mode=${mode} should have removed .bin and .meta.json`);
    }

    // Also verify createMemoryStageStore reference implementation
    const memStore = createMemoryStageStore({ keepCheckpoints: false });
    const memCollector = createCollectorSink();
    const memRun = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { variants: vcf, panel: bed },
      chunkBytes: 29,
      outputSink: memCollector.sink,
      stageStore: memStore,
    });
    assert.deepEqual(memCollector.getBytes(), baseline.outputBytes);
    assert.equal(memRun.receiptJson, baseline.receiptJson);
  });

  it('streams single-sink linear recipe (filter-revcomp-stats) and multi-sink bundle recipe (fastq-qc-bundle) to outputSink', async () => {
    // Single-sink 1-wave lockstep chain
    const linearRecipe = readFileSync(join(recipesDir, 'filter-revcomp-stats.json'), 'utf8');
    const fasta = new Uint8Array(readFileSync(join(repoRoot, 'crates/seq-filter/fixtures/contigs.fa')));
    const linearBase = await runMoonwaterRecipe({
      recipe: linearRecipe,
      resolveModule,
      inputs: { input: fasta },
      chunkBytes: 19,
    });
    const linearCollector = createCollectorSink();
    const linearStream = await runMoonwaterRecipe({
      recipe: linearRecipe,
      resolveModule,
      inputs: { input: new Blob([fasta]) },
      chunkBytes: 19,
      outputSink: linearCollector.sink,
    });
    assert.equal(linearStream.outputStreamedToSink, true);
    assert.equal(linearStream.outputBlob.size, 0);
    assert.equal(linearCollector.finished, true);
    assert.deepEqual(linearCollector.getBytes(), linearBase.outputBytes);
    assert.deepEqual(linearStream.outputDigest, linearBase.outputDigest);
    assert.equal(linearStream.receiptJson, linearBase.receiptJson);

    // Multi-sink fan-out ADR-0009 JSON bundle
    const fanRecipe = readFileSync(join(recipesDir, 'fastq-qc-bundle.json'), 'utf8');
    const fastq = readAsset('moonwater.seq-filter/1.0.0/reads.fq');
    const fanBase = await runMoonwaterRecipe({
      recipe: fanRecipe,
      resolveModule,
      inputs: { input: fastq },
      chunkBytes: 23,
    });
    const fanCollector = createCollectorSink();
    const fanStream = await runMoonwaterRecipe({
      recipe: fanRecipe,
      resolveModule,
      inputs: { input: new Blob([fastq]) },
      chunkBytes: 23,
      outputSink: fanCollector.sink,
    });
    assert.equal(fanStream.outputStreamedToSink, true);
    assert.equal(fanStream.outputBlob.size, 0);
    assert.equal(fanCollector.finished, true);
    assert.deepEqual(fanCollector.getBytes(), fanBase.outputBytes);
    assert.deepEqual(fanStream.outputDigest, fanBase.outputDigest);
    assert.equal(fanStream.receiptJson, fanBase.receiptJson);
  });

  it('recovers from simulated crash/power-loss via OPFS checkpoints without re-executing Wave 0 and fails closed on corruption', async () => {
    const recipeText = readFileSync(join(recipesDir, 'clinical-panel-vcf-qc.json'), 'utf8');
    const vcf = new Uint8Array(readFileSync(join(repoRoot, 'crates/vcf-filter/fixtures/sample.vcf')));
    const bed = new Uint8Array(readFileSync(join(repoRoot, 'crates/bed-merge/fixtures/unsorted.bed')));

    const baseline = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { variants: vcf, panel: bed },
      chunkBytes: 37,
    });

    // Instrument WebAssembly.instantiate to verify Wave 0 (`bed-merge`, mw_execute) is NOT executed on resume!
    const bedMergeModule = await WebAssembly.compile(readToolWasm('moonwater.bed-merge'));
    const vcfFilterModule = await WebAssembly.compile(readToolWasm('moonwater.vcf-filter'));
    const vcfBedIntersectModule = await WebAssembly.compile(readToolWasm('moonwater.vcf-bed-intersect'));
    const vcfStatsModule = await WebAssembly.compile(readToolWasm('moonwater.vcf-stats'));

    const moduleMap = new Map([
      ['moonwater.bed-merge@1.0.0', bedMergeModule],
      ['moonwater.vcf-filter@1.0.0', vcfFilterModule],
      ['moonwater.vcf-bed-intersect@1.0.0', vcfBedIntersectModule],
      ['moonwater.vcf-stats@1.0.0', vcfStatsModule],
    ]);
    const resolveCompiled = (id, version) => moduleMap.get(`${id}@${version}`);

    let bedMergeExecutions = 0;
    const origInstantiate = WebAssembly.instantiate;
    WebAssembly.instantiate = async function patchedInstantiate(mod, imports) {
      const inst = await origInstantiate.call(WebAssembly, mod, imports);
      if (mod === bedMergeModule && inst && inst.exports && typeof inst.exports.mw_execute === 'function') {
        const origExec = inst.exports.mw_execute;
        const wrappedExports = {
          ...inst.exports,
          mw_execute: (...args) => {
            bedMergeExecutions += 1;
            return origExec(...args);
          },
        };
        return { exports: wrappedExports };
      }
      return inst;
    };

    try {
      const mockDir = createMockOpfsDirectory({ mode: 'sync' });
      const stageStore = createOpfsStageStore(mockDir.directory, {
        namespace: 'crash-test',
        keepCheckpoints: true,
        verifyDigestOnResume: true,
      });

      // Step 1: Simulate crash in Wave 1 (outputSink throws on first write AFTER Wave 0 committed!).
      const crashingCollector = createCollectorSink({
        failOnWriteNumber: 1,
        failMessage: 'Simulated power loss in Wave 1',
      });

      await assert.rejects(
        () => runMoonwaterRecipe({
          recipe: recipeText,
          resolveModule: resolveCompiled,
          inputs: { variants: new Blob([vcf]), panel: new Blob([bed]) },
          chunkBytes: 37,
          outputSink: crashingCollector.sink,
          stageStore,
        }),
        /Simulated power loss in Wave 1/,
      );

      assert.equal(bedMergeExecutions, 1, 'Wave 0 (merge_panel) ran once before Wave 1 crashed');
      assert.equal(crashingCollector.aborted, true, 'Crashing run must abort final outputSink');

      const filesAfterCrash = mockDir.listFiles();
      const binFile = filesAfterCrash.find((f) => f.endsWith('.bin'));
      const metaFile = filesAfterCrash.find((f) => f.endsWith('.meta.json'));
      assert.ok(binFile && metaFile, 'Wave 0 checkpoint (.bin + .meta.json) must persist after Wave 1 crash');

      // Step 2: Resume with resumeFromCheckpoints: true -> Wave 0 MUST be skipped (0 WASM executions!).
      bedMergeExecutions = 0;
      const resumedCollector = createCollectorSink();
      const resumed = await runMoonwaterRecipe({
        recipe: recipeText,
        resolveModule: resolveCompiled,
        inputs: { variants: new Blob([vcf]), panel: new Blob([bed]) },
        chunkBytes: 37,
        outputSink: resumedCollector.sink,
        stageStore,
        resumeFromCheckpoints: true,
      });

      assert.deepEqual(resumed.resumedStepIds, ['merge_panel']);
      assert.equal(bedMergeExecutions, 0, 'Wave 0 WASM module must NOT be re-executed on verified checkpoint resume');
      assert.equal(resumed.outputStreamedToSink, true);
      assert.deepEqual(resumedCollector.getBytes(), baseline.outputBytes);
      assert.deepEqual(resumed.outputDigest, baseline.outputDigest);
      assert.deepEqual(resumed.inputDigests, baseline.inputDigests);
      assert.deepEqual(resumed.steps, baseline.steps);
      assert.equal(resumed.receiptJson, baseline.receiptJson);

      // Step 3: Corrupt 1 byte inside persisted .bin (same length -> caught ONLY by SHA-256 verification!).
      const rawBin = mockDir.readRaw(binFile);
      rawBin[0] ^= 0xff;
      mockDir.writeRaw(binFile, rawBin);

      bedMergeExecutions = 0;
      const recoveredBitFlipCollector = createCollectorSink();
      const recoveredBitFlip = await runMoonwaterRecipe({
        recipe: recipeText,
        resolveModule: resolveCompiled,
        inputs: { variants: new Blob([vcf]), panel: new Blob([bed]) },
        chunkBytes: 37,
        outputSink: recoveredBitFlipCollector.sink,
        stageStore,
        resumeFromCheckpoints: true,
      });

      assert.deepEqual(recoveredBitFlip.resumedStepIds, [], 'Corrupted .bin must fail closed and NOT resume');
      assert.equal(bedMergeExecutions, 1, 'Corrupted .bin must trigger safe Wave 0 recomputation');
      assert.deepEqual(recoveredBitFlipCollector.getBytes(), baseline.outputBytes);
      assert.equal(recoveredBitFlip.receiptJson, baseline.receiptJson);

      // Step 4: Corrupt sidecar (.meta.json truncated mid-write during power loss).
      mockDir.writeRaw(metaFile, new TextEncoder().encode('{"bytes":'));

      bedMergeExecutions = 0;
      const recoveredMetaCollector = createCollectorSink();
      const recoveredMeta = await runMoonwaterRecipe({
        recipe: recipeText,
        resolveModule: resolveCompiled,
        inputs: { variants: new Blob([vcf]), panel: new Blob([bed]) },
        chunkBytes: 37,
        outputSink: recoveredMetaCollector.sink,
        stageStore,
        resumeFromCheckpoints: true,
      });

      assert.deepEqual(recoveredMeta.resumedStepIds, [], 'Corrupted .meta.json must fail closed and NOT resume');
      assert.equal(bedMergeExecutions, 1, 'Corrupted .meta.json must trigger safe Wave 0 recomputation');
      assert.deepEqual(recoveredMetaCollector.getBytes(), baseline.outputBytes);
      assert.equal(recoveredMeta.receiptJson, baseline.receiptJson);

      // Step 5: Missing sidecar (power loss after .bin write before commit wrote .meta.json).
      mockDir.deleteRaw(metaFile);

      bedMergeExecutions = 0;
      const recoveredMissingMetaCollector = createCollectorSink();
      const recoveredMissingMeta = await runMoonwaterRecipe({
        recipe: recipeText,
        resolveModule: resolveCompiled,
        inputs: { variants: new Blob([vcf]), panel: new Blob([bed]) },
        chunkBytes: 37,
        outputSink: recoveredMissingMetaCollector.sink,
        stageStore,
        resumeFromCheckpoints: true,
      });

      assert.deepEqual(recoveredMissingMeta.resumedStepIds, []);
      assert.equal(bedMergeExecutions, 1);
      assert.deepEqual(recoveredMissingMetaCollector.getBytes(), baseline.outputBytes);
      assert.equal(recoveredMissingMeta.receiptJson, baseline.receiptJson);

      // Step 6: clear() removes all managed OPFS checkpoint files.
      await stageStore.clear();
      assert.deepEqual(mockDir.listFiles(), []);
    } finally {
      WebAssembly.instantiate = origInstantiate;
    }
  });

  it('resumes 3-wave recipe (gff-exon-panel-vcf-stats) across multiple StageCut waves without re-executing Wave 0 or Wave 1', async () => {
    const recipeText = readFileSync(join(recipesDir, 'gff-exon-panel-vcf-stats.json'), 'utf8');
    const gff = readAsset('moonwater.gff-to-bed/1.0.0/sample-bed3.gff3');
    const vcf = new Uint8Array(readFileSync(join(repoRoot, 'crates/vcf-filter/fixtures/sample.vcf')));

    const baseline = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { annotations: gff, variants: vcf },
      chunkBytes: 41,
    });
    assert.equal(baseline.wavePlan.numWaves, 3);

    const gffToBedMod = await WebAssembly.compile(readToolWasm('moonwater.gff-to-bed'));
    const bedMergeMod = await WebAssembly.compile(readToolWasm('moonwater.bed-merge'));
    const intersectMod = await WebAssembly.compile(readToolWasm('moonwater.vcf-bed-intersect'));
    const statsMod = await WebAssembly.compile(readToolWasm('moonwater.vcf-stats'));
    const modByTool = new Map([
      ['moonwater.gff-to-bed@1.0.0', gffToBedMod],
      ['moonwater.bed-merge@1.0.0', bedMergeMod],
      ['moonwater.vcf-bed-intersect@1.0.0', intersectMod],
      ['moonwater.vcf-stats@1.0.0', statsMod],
    ]);

    const execCounts = { gffToBed: 0, bedMerge: 0 };
    const origInstantiate = WebAssembly.instantiate;
    WebAssembly.instantiate = async function patchedInstantiate(mod, imports) {
      const inst = await origInstantiate.call(WebAssembly, mod, imports);
      if ((mod === gffToBedMod || mod === bedMergeMod) && inst?.exports) {
        const origExec = inst.exports.mw_execute;
        const origBegin = inst.exports.mw_stream_begin;
        const wrapped = { ...inst.exports };
        if (typeof origExec === 'function') {
          wrapped.mw_execute = (...args) => {
            if (mod === gffToBedMod) execCounts.gffToBed += 1;
            else execCounts.bedMerge += 1;
            return origExec(...args);
          };
        }
        if (typeof origBegin === 'function') {
          wrapped.mw_stream_begin = (...args) => {
            if (mod === gffToBedMod) execCounts.gffToBed += 1;
            else execCounts.bedMerge += 1;
            return origBegin(...args);
          };
        }
        return { exports: wrapped };
      }
      return inst;
    };

    try {
      const mockDir = createMockOpfsDirectory({ mode: 'writable' });
      const stageStore = createOpfsStageStore(mockDir.directory, {
        namespace: 'gff-resume',
        keepCheckpoints: true,
      });

      // First run populates Wave 0 (`exons`) and Wave 1 (`merge_exons`) checkpoints.
      const firstCollector = createCollectorSink();
      const firstRun = await runMoonwaterRecipe({
        recipe: recipeText,
        resolveModule: (id, ver) => modByTool.get(`${id}@${ver}`),
        inputs: { annotations: new Blob([gff]), variants: new Blob([vcf]) },
        chunkBytes: 41,
        outputSink: firstCollector.sink,
        stageStore,
      });
      assert.equal(execCounts.gffToBed, 1);
      assert.equal(execCounts.bedMerge, 1);
      assert.deepEqual(firstCollector.getBytes(), baseline.outputBytes);
      assert.equal(firstRun.receiptJson, baseline.receiptJson);

      // Second run with resumeFromCheckpoints: true resumes both Wave 0 (`exons`) and Wave 1 (`merge_exons`)!
      execCounts.gffToBed = 0;
      execCounts.bedMerge = 0;
      const secondCollector = createCollectorSink();
      const secondRun = await runMoonwaterRecipe({
        recipe: recipeText,
        resolveModule: (id, ver) => modByTool.get(`${id}@${ver}`),
        inputs: { annotations: new Blob([gff]), variants: new Blob([vcf]) },
        chunkBytes: 41,
        outputSink: secondCollector.sink,
        stageStore,
        resumeFromCheckpoints: true,
      });

      assert.deepEqual(secondRun.resumedStepIds, ['exons', 'merge_exons']);
      assert.equal(execCounts.gffToBed, 0, 'Resumed Wave 0 step must not re-execute');
      assert.equal(execCounts.bedMerge, 0, 'Resumed Wave 1 step must not re-execute');
      assert.equal(sha256Hex(secondCollector.getBytes()), baseline.outputDigest.sha256);
      assert.deepEqual(secondRun.outputDigest, baseline.outputDigest);
      assert.deepEqual(secondRun.inputDigests, baseline.inputDigests);
      assert.deepEqual(secondRun.steps, baseline.steps);
      assert.equal(secondRun.receiptJson, baseline.receiptJson);

      await stageStore.clear();
      assert.deepEqual(mockDir.listFiles(), []);
    } finally {
      WebAssembly.instantiate = origInstantiate;
    }
  });
});

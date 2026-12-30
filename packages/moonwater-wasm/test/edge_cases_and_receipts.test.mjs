import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';

import {
  MoonwaterWasmError,
  buildRecipeReceipt,
  buildToolReceipt,
  compareReceiptVerification,
  createMemoryStageStore,
  createMoonwaterStreamSession,
  createOpfsFileSink,
  createWritableStreamSink,
  inspectMoonwaterModule,
  parseReceiptJson,
  runMoonwaterRecipe,
  runMoonwaterTool,
  sha256Hex,
  tryCreateMoonwaterStreamSession,
} from '../dist/index.js';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const assetsDir = join(repoRoot, 'web/public/catalog/assets');
const recipesDir = join(repoRoot, 'recipes');

function readToolWasm(toolId, version = '1.0.0') {
  const stem = `${toolId.replace(/^moonwater\./, 'moonwater_').replaceAll('-', '_')}_wasm.wasm`;
  const buf = readFileSync(join(assetsDir, toolId, version, stem));
  return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
}

function resolveCatalogWasm(toolId, version) {
  return readToolWasm(toolId, version);
}

function findCliBin() {
  for (const cand of [
    join(repoRoot, 'target/release/moonwater'),
    join(repoRoot, 'target/debug/moonwater'),
  ]) {
    if (existsSync(cand)) return cand;
  }
  return null;
}

function makeTrackingSink() {
  const chunks = [];
  let finished = false;
  let aborted = false;
  let abortReason;
  return {
    sink: {
      async write(chunk) {
        chunks.push(new Uint8Array(chunk));
      },
      async finish() {
        finished = true;
      },
      async abort(reason) {
        aborted = true;
        abortReason = reason;
      },
    },
    getBytes() {
      const total = chunks.reduce((sum, c) => sum + c.byteLength, 0);
      const out = new Uint8Array(total);
      let off = 0;
      for (const c of chunks) {
        out.set(c, off);
        off += c.byteLength;
      }
      return out;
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
  };
}

describe('@moonwater/wasm Wave 3 edge cases, receipts, sessions, and sinks', () => {
  it('verifies ADR-0008 receipt parsing, tamper detection, and malformed receipt rejection', () => {
    const validSha = 'a'.repeat(64);
    const otherSha = 'b'.repeat(64);
    const tool = { id: 'moonwater.seq-stats', version: '1.0.0' };
    const config = { format: 'fasta' };
    const inputs = { sequences: { bytes: 12, sha256: validSha } };
    const output = { bytes: 99, sha256: otherSha };

    const receiptStr = buildToolReceipt({
      tool,
      config,
      decompress: null,
      inputs,
      output,
    });
    const parsed = parseReceiptJson(receiptStr);
    assert.equal(parsed.ok, true);

    const okRes = compareReceiptVerification(parsed.receipt, inputs, output, output, {
      tool,
      config,
      decompress: null,
    });
    assert.deepEqual(okRes, {
      verified: true,
      inputMatch: true,
      recomputedMatch: true,
      outputMatch: true,
      mismatches: [],
    });

    // Tampered input sha256
    const badInSha = compareReceiptVerification(
      parsed.receipt,
      { sequences: { bytes: 12, sha256: 'c'.repeat(64) } },
      output,
      output,
      { tool, config, decompress: null },
    );
    assert.equal(badInSha.verified, false);
    assert.equal(badInSha.inputMatch, false);
    assert.ok(badInSha.mismatches.length > 0);

    // Tampered input bytes
    const badInBytes = compareReceiptVerification(
      parsed.receipt,
      { sequences: { bytes: 13, sha256: validSha } },
      output,
      output,
      { tool, config, decompress: null },
    );
    assert.equal(badInBytes.verified, false);
    assert.equal(badInBytes.inputMatch, false);
    assert.ok(badInBytes.mismatches.length > 0);

    // Tampered output sha256 (supplied)
    const badOutSha = compareReceiptVerification(
      parsed.receipt,
      inputs,
      output,
      { bytes: 99, sha256: 'd'.repeat(64) },
      { tool, config, decompress: null },
    );
    assert.equal(badOutSha.verified, false);
    assert.equal(badOutSha.outputMatch, false);
    assert.ok(badOutSha.mismatches.length > 0);

    // Tampered config
    const badCfg = compareReceiptVerification(parsed.receipt, inputs, output, output, {
      tool,
      config: { format: 'fastq' },
      decompress: null,
    });
    assert.equal(badCfg.verified, false);
    assert.ok(badCfg.mismatches.some((m) => m.includes('config mismatch')));

    // Tampered tool.version
    const badVer = compareReceiptVerification(parsed.receipt, inputs, output, output, {
      tool: { id: tool.id, version: '2.0.0' },
      config,
      decompress: null,
    });
    assert.equal(badVer.verified, false);
    assert.ok(badVer.mismatches.some((m) => m.includes('tool mismatch')));

    // Tampered decompress
    const badDec = compareReceiptVerification(parsed.receipt, inputs, output, output, {
      tool,
      config,
      decompress: 'gzip',
    });
    assert.equal(badDec.verified, false);
    assert.ok(badDec.mismatches.some((m) => m.includes('decompress mismatch')));

    // Malformed receipt rejections in parseReceiptJson
    const baseObj = JSON.parse(receiptStr);
    const badCases = [
      '{not-json',
      JSON.stringify({ ...baseObj, output: undefined }),
      JSON.stringify({ ...baseObj, extraField: 123 }),
      JSON.stringify({ ...baseObj, output: { bytes: 99, sha256: 'XYZ' } }),
      JSON.stringify({ ...baseObj, output: { bytes: 99, sha256: 'A'.repeat(64) } }),
      JSON.stringify({ ...baseObj, output: { bytes: -1, sha256: otherSha } }),
      JSON.stringify({ ...baseObj, output: { bytes: 1.5, sha256: otherSha } }),
      JSON.stringify({ ...baseObj, decompress: {} }),
      JSON.stringify({ ...baseObj, decompress: { bogus: 'gzip' } }),
      JSON.stringify({ ...baseObj, decompress: 'zstd' }),
    ];
    for (const raw of badCases) {
      const res = parseReceiptJson(raw);
      assert.equal(res.ok, false, `expected parseReceiptJson to reject: ${raw}`);
    }

    // buildRecipeReceipt rejections
    const recipeRef = { id: 'moonwater.test', version: '1.0.0', sha256: validSha };
    assert.throws(() =>
      buildRecipeReceipt({ recipe: recipeRef, decompress: null, inputs: {}, output }),
    );
    assert.throws(() =>
      buildRecipeReceipt({
        recipe: recipeRef,
        decompress: null,
        inputs: { input: { bytes: -1, sha256: validSha } },
        output,
      }),
    );
    assert.throws(() =>
      buildRecipeReceipt({
        recipe: recipeRef,
        decompress: { nonexistent: 'gzip' },
        inputs: { input: { bytes: 5, sha256: validSha } },
        output,
      }),
    );
    assert.throws(() =>
      buildRecipeReceipt({
        recipe: recipeRef,
        decompress: 'zstd',
        inputs: { input: { bytes: 5, sha256: validSha } },
        output,
      }),
    );
  });

  it('enforces tryCreateMoonwaterStreamSession/createMoonwaterStreamSession lifecycle and error handling', async () => {
    const bedMergeWasm = readToolWasm('moonwater.bed-merge');
    const seqStatsWasm = readToolWasm('moonwater.seq-stats');

    const nonStreamSession = await tryCreateMoonwaterStreamSession(bedMergeWasm, {
      config: { distance: 0 },
    });
    assert.equal(nonStreamSession, null);

    const session = await createMoonwaterStreamSession(seqStatsWasm, {
      config: { format: 'fastq' },
    });
    session.dispose();
    session.dispose(); // idempotent

    assert.throws(
      () => session.push('sequences', new Uint8Array([1, 2, 3])),
      (err) => err instanceof MoonwaterWasmError,
    );
    assert.throws(
      () => session.endPort('sequences'),
      (err) => err instanceof MoonwaterWasmError,
    );
    assert.throws(
      () => session.finish(),
      (err) => err instanceof MoonwaterWasmError,
    );

    // Undeclared port must throw MoonwaterWasmError (never a WASM trap)
    const badPortSession = await createMoonwaterStreamSession(seqStatsWasm, {
      config: { format: 'fastq' },
    });
    try {
      assert.throws(
        () => badPortSession.push('wrong_port', new TextEncoder().encode('>r1\nACGT\n')),
        (err) =>
          err instanceof MoonwaterWasmError
          && err.kind !== 'trap'
          && err.status === 3
          && (err.kind === 'invalid_config' || err.kind === 'config' || err.kind === 'preparation'),
      );
    } finally {
      badPortSession.dispose();
    }

    // Malformed FASTQ throws clean status=2 (not trap) and dispose() cleans up cleanly
    const errSession = await createMoonwaterStreamSession(seqStatsWasm, {
      config: { format: 'fastq' },
    });
    assert.throws(
      () => {
        errSession.push('sequences', new TextEncoder().encode('@r1\nACGT\n+\nII\n'));
        errSession.endPort('sequences');
        errSession.finish();
      },
      (err) => err instanceof MoonwaterWasmError && err.status === 2 && err.kind !== 'trap',
    );
    errSession.dispose();
  });

  it('enforces maxDecompressedBytes with outputSink.abort and respects previewLimitBytes', async () => {
    const gzWasm = readToolWasm('moonwater.gzip-decompress');
    const seqStatsWasm = readToolWasm('moonwater.seq-stats');
    const seqFilterWasm = readToolWasm('moonwater.seq-filter');

    // 4 KiB FASTA compressed to gzip, run with tight 512 B decompressed limit
    const bigFasta = new TextEncoder().encode(`>big\n${'ACGT'.repeat(1024)}\n`);
    const bigFastaGz = new Uint8Array(gzipSync(bigFasta));
    const bombSink = makeTrackingSink();

    await assert.rejects(
      () =>
        runMoonwaterTool({
          module: seqStatsWasm,
          tool: { id: 'moonwater.seq-stats', version: '1.0.0' },
          input: new Blob([bigFastaGz]),
          config: { format: 'fasta' },
          decompress: 'gzip',
          gzipDecompressModule: gzWasm,
          meta: { maxDecompressedBytes: 512 },
          outputSink: bombSink.sink,
        }),
      (err) => err instanceof MoonwaterWasmError && err.status === 4 && err.kind !== 'trap',
    );
    assert.equal(bombSink.aborted, true, 'outputSink.abort must be called on decompression limit error');
    assert.equal(bombSink.finished, false, 'outputSink.finish must NOT be called on error');

    // previewLimitBytes truncates only outputTextPreview, keeping full outputBytes/digest/receipt intact
    const fq = new TextEncoder().encode(
      '@r1\nACGTACGTACGTACGT\n+\nIIIIIIIIIIIIIIII\n'
      + '@r2\nGGGGCCCCAAAATTTT\n+\nHHHHHHHHHHHHHHHH\n',
    );
    const filterConfig = {
      format: 'fastq',
      lineWidth: 0,
      maxLength: 1000000000,
      maxNBases: 1000000000,
      minLength: 1,
    };
    const fullRun = await runMoonwaterTool({
      module: seqFilterWasm,
      tool: { id: 'moonwater.seq-filter', version: '1.0.0' },
      input: fq,
      config: filterConfig,
    });
    const previewRun = await runMoonwaterTool({
      module: seqFilterWasm,
      tool: { id: 'moonwater.seq-filter', version: '1.0.0' },
      input: fq,
      config: filterConfig,
      previewLimitBytes: 16,
    });
    assert.ok(previewRun.outputTextPreview.length <= 16);
    assert.deepEqual(previewRun.outputBytes, fullRun.outputBytes);
    assert.deepEqual(previewRun.outputDigest, fullRun.outputDigest);
    assert.equal(previewRun.receiptJson, fullRun.receiptJson);
  });

  it('streams variadic moonwater.vcf-concat@0.1.0 (stream-v2) with chunk invariance, outputSink, and CLI receipt parity', async () => {
    const vcfConcatWasm = readToolWasm('moonwater.vcf-concat', '0.1.0');
    const info = await inspectMoonwaterModule(vcfConcatWasm);
    assert.equal(info.importCount, 0);
    assert.equal(info.supportsStreaming, true);
    assert.equal(info.streamAbiVersion, 2);

    const fxDir = join(repoRoot, 'crates/vcf-concat/fixtures');
    const s1 = new Uint8Array(readFileSync(join(fxDir, 'shard1.vcf')));
    const s2 = new Uint8Array(readFileSync(join(fxDir, 'shard2.vcf')));
    const expected = new Uint8Array(readFileSync(join(fxDir, 'expected-concat.vcf')));
    const compiled = await WebAssembly.compile(vcfConcatWasm);

    const smallRun = await runMoonwaterTool({
      module: compiled,
      tool: { id: 'moonwater.vcf-concat', version: '0.1.0' },
      inputs: { variants: [new Blob([s1]), new Blob([s2])] },
      config: {},
      chunkBytes: 13,
    });
    const largeRun = await runMoonwaterTool({
      module: compiled,
      tool: { id: 'moonwater.vcf-concat', version: '0.1.0' },
      inputs: { variants: [s1, s2] },
      config: {},
      chunkBytes: 65536,
    });
    const sinkTracker = makeTrackingSink();
    const sinkRun = await runMoonwaterTool({
      module: compiled,
      tool: { id: 'moonwater.vcf-concat', version: '0.1.0' },
      inputs: { variants: [new Blob([s1]), new Blob([s2])] },
      config: {},
      chunkBytes: 13,
      outputSink: sinkTracker.sink,
    });

    assert.deepEqual(smallRun.outputBytes, expected);
    assert.deepEqual(largeRun.outputBytes, expected);
    assert.deepEqual(sinkTracker.getBytes(), expected);
    assert.equal(sinkTracker.finished, true);
    assert.equal(sinkTracker.aborted, false);
    assert.equal(smallRun.receiptJson, largeRun.receiptJson);
    assert.equal(smallRun.receiptJson, sinkRun.receiptJson);

    const cliBin = findCliBin();
    if (cliBin) {
      const tmp = mkdtempSync(join(tmpdir(), 'mw-vcf-concat-rcpt-'));
      try {
        const recPath = join(tmp, 'concat.receipt.json');
        const outPath = join(tmp, 'concat.vcf');
        writeFileSync(recPath, smallRun.receiptJson);
        writeFileSync(outPath, expected);
        const stdout = execFileSync(cliBin, [
          'verify-receipt',
          recPath,
          '--input-port',
          `variants=${join(fxDir, 'shard1.vcf')}`,
          '--input-port',
          `variants=${join(fxDir, 'shard2.vcf')}`,
          '--output',
          outPath,
          '--json',
        ]);
        const verified = JSON.parse(stdout.toString('utf8'));
        assert.equal(verified.verified, true);
      } finally {
        rmSync(tmp, { recursive: true, force: true });
      }
    }
  });

  it('handles adversarial runMoonwaterRecipe inputs and sink/stage-store edge cases', async () => {
    const recipeText = readFileSync(join(recipesDir, 'clinical-panel-vcf-qc.json'), 'utf8');
    const bed = new Uint8Array(readFileSync(join(repoRoot, 'crates/bed-merge/fixtures/unsorted.bed')));

    // Missing required external input port -> config error (status 3)
    await assert.rejects(
      () =>
        runMoonwaterRecipe({
          recipe: recipeText,
          resolveModule: resolveCatalogWasm,
          inputs: { panel: bed },
        }),
      (err) => err instanceof MoonwaterWasmError && err.kind === 'config' && err.status === 3,
    );

    // Mid-pipeline malformed VCF in Wave 1 aborts outputSink cleanly
    const badVcf = new TextEncoder().encode('NOT_A_VALID_VCF\n');
    const recipeSink = makeTrackingSink();
    await assert.rejects(
      () =>
        runMoonwaterRecipe({
          recipe: recipeText,
          resolveModule: resolveCatalogWasm,
          inputs: { variants: badVcf, panel: bed },
          chunkBytes: 17,
          outputSink: recipeSink.sink,
        }),
      (err) => err instanceof MoonwaterWasmError && err.status === 2,
    );
    assert.equal(recipeSink.aborted, true, 'outputSink.abort must be called on mid-pipeline recipe failure');
    assert.equal(recipeSink.finished, false, 'outputSink.finish must NOT be called on failure');

    // createOpfsFileSink rejects write() returning 0 (no infinite loop), ignores 0-byte write, rejects post-finish/abort
    let closedCount = 0;
    const zeroWriteHandle = {
      truncate() {},
      write() {
        return 0;
      },
      flush() {},
      close() {
        closedCount += 1;
      },
    };
    const zeroSink = createOpfsFileSink(zeroWriteHandle);
    await zeroSink.write(new Uint8Array(0)); // clean no-op
    await assert.rejects(() => zeroSink.write(new Uint8Array([1, 2, 3])), /wrote 0 bytes/);
    await zeroSink.finish();
    assert.equal(closedCount, 1);
    await assert.rejects(() => zeroSink.write(new Uint8Array([4])), /closed or aborted/);

    const abortHandle = {
      truncate() {},
      write() {
        return 1;
      },
      flush() {},
      close() {},
    };
    const abortSink = createOpfsFileSink(abortHandle);
    await abortSink.abort('stop');
    await assert.rejects(() => abortSink.write(new Uint8Array([1])), /closed or aborted/);

    // createWritableStreamSink releases writer lock and rejects writes after finish() and abort()
    const ws1 = new WritableStream({ write() {} });
    const s1 = createWritableStreamSink(ws1);
    await s1.write(new Uint8Array([1, 2]));
    await s1.finish();
    assert.equal(ws1.locked, false);
    await assert.rejects(() => s1.write(new Uint8Array([3])), /closed or aborted/);

    const ws2 = new WritableStream({ write() {} });
    const s2 = createWritableStreamSink(ws2);
    await s2.write(new Uint8Array([1]));
    await s2.abort('cancel');
    assert.equal(ws2.locked, false);
    await assert.rejects(() => s2.write(new Uint8Array([2])), /closed or aborted/);

    // createMemoryStageStore verifies digest on resume and fails closed on mutated bytes
    const memStore = createMemoryStageStore({ keepCheckpoints: true, verifyDigestOnResume: true });
    const payload = new Uint8Array([10, 20, 30, 40]);
    const writer = await memStore.openWriter('wave0-step');
    await writer.sink.write(payload);
    await writer.sink.finish();
    const digest = { bytes: payload.byteLength, sha256: sha256Hex(payload) };
    await writer.commit(digest);

    const hit = await memStore.getCommitted('wave0-step');
    assert.ok(hit, 'expected committed entry to resume when digest matches');
    assert.deepEqual(hit.digest, digest);

    // Mutate underlying stored buffer in place via Blob? If copied, re-check via reading source bytes;
    // test digest mismatch directly via committing mismatched digest.
    const badWriter = await memStore.openWriter('wave0-bad');
    await badWriter.sink.write(payload);
    await badWriter.sink.finish();
    await badWriter.commit({ bytes: payload.byteLength, sha256: 'f'.repeat(64) });
    const miss = await memStore.getCommitted('wave0-bad');
    assert.equal(miss, null, 'mismatched digest must fail closed and return null');
    await memStore.clear();
  });
});

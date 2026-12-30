import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';

import {
  DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
  IncrementalSha256,
  MAX_STREAM_CHUNK_BYTES,
  MIN_STREAM_CHUNK_BYTES,
  MOONWATER_VERSION,
  MoonwaterWasmError,
  RECEIPT_SCHEMA_VERSION,
  buildRecipeReceipt,
  buildToolReceipt,
  canonicalJson,
  compareReceiptVerification,
  createMoonwaterStreamSession,
  encodeMultiInputs,
  formatByteCount,
  formatStreamingBadge,
  hexOfBytes,
  inspectMoonwaterModule,
  isDigest,
  isSha256WasmActive,
  parseReceiptJson,
  resolveBrowserExecutionProfile,
  runMoonwaterRecipe,
  runMoonwaterTool,
  sha256Hex,
} from '../dist/index.js';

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

// Minimal valid WASM binary declaring 1 host import: (module (import "env" "f" (func)))
const WASM_WITH_HOST_IMPORT = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
  0x02, 0x09, 0x01, 0x03, 0x65, 0x6e, 0x76, 0x01, 0x66, 0x00, 0x00,
]);

describe('@moonwater/wasm core primitives', () => {
  it('passes NIST FIPS 180-4 vectors, padding boundaries, and SHAVS §6.4 Monte Carlo without WebCrypto', () => {
    const enc = new TextEncoder();
    // Official NIST FIPS 180-4 / CSRC SHA-256 example vectors.
    assert.equal(
      sha256Hex(enc.encode('')),
      'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
    );
    assert.equal(
      sha256Hex(enc.encode('abc')),
      'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad',
    );
    assert.equal(
      sha256Hex(enc.encode('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq')),
      '248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1',
    );
    assert.equal(
      sha256Hex(
        enc.encode(
          'abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu',
        ),
      ),
      'cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1',
    );

    // 1,000,000 x 'a' (NIST FIPS 180-4 long message vector) streamed in 1,000-byte chunks.
    const million = new IncrementalSha256();
    const blockA = new Uint8Array(1000).fill(0x61);
    for (let i = 0; i < 1000; i += 1) {
      million.update(blockA);
    }
    assert.equal(million.totalBytes(), 1_000_000);
    assert.equal(
      million.digestHex(),
      'cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0',
    );

    assert.equal(isSha256WasmActive(), true);
    // Verify WASM accelerator vs pure-TS fallback vs OpenSSL node:crypto across >256 KiB transfer chunks.
    const big = new Uint8Array(600 * 1024 + 29);
    for (let i = 0; i < big.byteLength; i += 1) {
      big[i] = (i * 37 + 13) & 0xff;
    }
    const bigExpected = createHash('sha256').update(big).digest('hex');
    const bigWasm = new IncrementalSha256({ useWasm: true });
    const bigTs = new IncrementalSha256({ useWasm: false });
    bigWasm.update(big.subarray(0, 17));
    bigTs.update(big.subarray(0, 17));
    bigWasm.update(big.subarray(17, 400_000));
    bigTs.update(big.subarray(17, 400_000));
    bigWasm.update(big.subarray(400_000));
    bigTs.update(big.subarray(400_000));
    assert.equal(bigWasm.digestHex(), bigExpected);
    assert.equal(bigTs.digestHex(), bigExpected);

    // Block-padding boundary lengths (1, 55, 56, 57, 63, 64, 65, 119, 120, 128) cross-checked
    // against Node/OpenSSL node:crypto and 13-byte incremental chunking.
    for (const len of [1, 55, 56, 57, 63, 64, 65, 119, 120, 128]) {
      const msg = new Uint8Array(len);
      for (let i = 0; i < len; i += 1) {
        msg[i] = (i * 37 + 13) & 0xff;
      }
      const expected = createHash('sha256').update(msg).digest('hex');
      assert.equal(sha256Hex(msg), expected, `sha256Hex mismatch at len=${len}`);
      const inc = new IncrementalSha256();
      for (let i = 0; i < len; i += 13) {
        inc.update(msg.subarray(i, Math.min(len, i + 13)));
      }
      assert.equal(inc.digestHex(), expected, `IncrementalSha256 mismatch at len=${len}`);
      assert.equal(hexOfBytes(inc.digestBytes()), expected);
    }

    // NIST SHAVS §6.4 Pseudorandom Monte Carlo protocol (100 outer checkpoints x 1,000
    // chained 96-byte compressions = 100,000 SHA-256 evaluations), seeded from SHA-256("abc").
    let seed = new IncrementalSha256().update(enc.encode('abc')).digestBytes();
    const checkpoints = new Map([
      [0, '269003806eb0c9b55906581212ed933277f5153fd34012c82d45ce3698808257'],
      [1, '6e91af19b2a03b1383b3a45af32bb87d1f6d824a8fb5b59218dfce715a53048b'],
      [9, '5713933cbc26eec170869cdbc80d490dcb630ed66691ad8f2d942dcfafcd29ea'],
      [49, '53e1b4bc678220e7d5b724baa52e0a691cd1c8d923fe3deb2eb5823176ede45b'],
      [99, 'fae3d52f23700ef0a4c30700eea322cb116f6721c4df0d8a3582ac69fa6c7c90'],
    ]);
    for (let j = 0; j < 100; j += 1) {
      let md0 = seed;
      let md1 = seed;
      let md2 = seed;
      for (let i = 0; i < 1000; i += 1) {
        const next = new IncrementalSha256().update(md0).update(md1).update(md2).digestBytes();
        md0 = md1;
        md1 = md2;
        md2 = next;
      }
      seed = md2;
      const expected = checkpoints.get(j);
      if (expected !== undefined) {
        assert.equal(hexOfBytes(seed), expected, `SHAVS Monte Carlo mismatch at j=${j}`);
      }
    }

    const payload = enc.encode('moonwater deterministic streaming sdk '.repeat(123));
    const whole = sha256Hex(payload);
    assert.equal(isDigest(whole), true);
    assert.equal(whole, createHash('sha256').update(payload).digest('hex'));
  });

  it('produces canonical sorted JSON and resolves ADR-0013 execution profiles', () => {
    assert.equal(canonicalJson({ z: 1, a: [true, null, 'ok'] }), '{"a":[true,null,"ok"],"z":1}');
    assert.throws(() => canonicalJson({ bad: 1.5 }), /safe integers/);

    const low = resolveBrowserExecutionProfile({ deviceMemoryGiB: 2 });
    assert.equal(low.tier, 'constrained');
    assert.equal(low.chunkBytes, 1 * 1024 * 1024);
    assert.equal(low.maxDecompressedBytes, DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES);

    const clamped = resolveBrowserExecutionProfile({ chunkBytesOverride: 100 });
    assert.equal(clamped.chunkBytes, MIN_STREAM_CHUNK_BYTES);
    assert.ok(MAX_STREAM_CHUNK_BYTES < 16 * 1024 * 1024);

    assert.equal(formatStreamingBadge(2 * 1024 * 1024), 'Streaming · 2 MiB chunks (execution setting only)');
    assert.equal(formatByteCount(1536), '1.5 KiB');
  });

  it('encodes moonwater-abi-v2 multi-input framing in ascending UTF-8 port order', () => {
    const enc = new TextEncoder();
    const frame = encodeMultiInputs({
      zeta: enc.encode('Z'),
      alpha: enc.encode('AB'),
    });
    const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
    assert.equal(view.getUint32(0, true), 2);
    // First port must be "alpha" (length 5)
    assert.equal(view.getUint32(4, true), 5);
    assert.equal(new TextDecoder().decode(frame.subarray(8, 13)), 'alpha');
    assert.equal(view.getUint32(13, true), 2);
    assert.equal(new TextDecoder().decode(frame.subarray(17, 19)), 'AB');
    // Second port must be "zeta" (length 4)
    assert.equal(view.getUint32(19, true), 4);
    assert.equal(new TextDecoder().decode(frame.subarray(23, 27)), 'zeta');
    assert.equal(view.getUint32(27, true), 1);
    assert.equal(new TextDecoder().decode(frame.subarray(31, 32)), 'Z');
  });
});

describe('inspectMoonwaterModule', () => {
  it('inspects streaming 1-port seq-stats, streaming 2-port bam-depth, and non-streaming bed-merge', async () => {
    const seqStatsWasm = readToolWasm('moonwater.seq-stats');
    const seqInfo = await inspectMoonwaterModule(seqStatsWasm);
    assert.equal(seqInfo.abiVersion, 1);
    assert.equal(seqInfo.supportsStreaming, true);
    assert.deepEqual(seqInfo.streamPortOrder, ['sequences']);
    assert.equal(seqInfo.importCount, 0);
    assert.equal(seqInfo.sha256, sha256Hex(seqStatsWasm));
    assert.ok(seqInfo.exports.includes('mw_stream_begin'));

    const bamDepthWasm = readToolWasm('moonwater.bam-depth');
    const bamInfo = await inspectMoonwaterModule(bamDepthWasm);
    assert.equal(bamInfo.abiVersion, 2);
    assert.equal(bamInfo.supportsStreaming, true);
    assert.deepEqual(bamInfo.streamPortOrder, ['targets', 'alignments']);
    assert.equal(bamInfo.importCount, 0);
    assert.equal(bamInfo.sha256, sha256Hex(bamDepthWasm));

    const bedMergeWasm = readToolWasm('moonwater.bed-merge');
    const bedInfo = await inspectMoonwaterModule(bedMergeWasm);
    assert.equal(bedInfo.abiVersion, 1);
    assert.equal(bedInfo.supportsStreaming, false);
    assert.equal(bedInfo.streamPortOrder, null);
    assert.equal(bedInfo.importCount, 0);
  });

  it('strictly rejects WASM modules declaring host imports by default', async () => {
    await assert.rejects(
      () => inspectMoonwaterModule(WASM_WITH_HOST_IMPORT),
      (err) => err instanceof MoonwaterWasmError && err.kind === 'host_imports_forbidden',
    );

    await assert.rejects(
      () => runMoonwaterTool({ module: WASM_WITH_HOST_IMPORT, input: new Uint8Array(0) }),
      (err) => err instanceof MoonwaterWasmError && err.kind === 'host_imports_forbidden',
    );

    const inspected = await inspectMoonwaterModule(WASM_WITH_HOST_IMPORT, { allowImports: true });
    assert.equal(inspected.importCount, 1);
    assert.equal(inspected.abiVersion, null);
    assert.equal(inspected.supportsStreaming, false);
  });
});

describe('runMoonwaterTool on real sealed WASM modules', () => {
  it('streams moonwater.seq-stats from Blob and Uint8Array with chunk-size invariance and ADR-0008 receipt verification', async () => {
    const wasm = readToolWasm('moonwater.seq-stats');
    const reads = readAsset('moonwater.seq-stats/1.0.0/sample-reads.fq');
    const expected = readAsset('moonwater.seq-stats/1.0.0/expected-sample-reads.json');
    const readsBlob = new Blob([reads], { type: 'text/plain' });

    const progressEvents = [];
    const run13 = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.seq-stats', version: '1.0.0' },
      input: readsBlob,
      config: { format: 'fastq' },
      chunkBytes: 13,
      onProgress: (ev) => progressEvents.push(ev),
    });

    const run4096 = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.seq-stats', version: '1.0.0' },
      input: reads,
      config: { format: 'fastq' },
      chunkBytes: 4096,
    });

    assert.equal(run13.streamed, true);
    assert.equal(run13.chunkBytes, 13);
    assert.deepEqual(run13.portOrder, ['sequences']);
    assert.ok(progressEvents.length > 1);
    assert.equal(progressEvents[progressEvents.length - 1].bytesProcessed, reads.byteLength);

    // Exact expected output match
    assert.deepEqual(run13.outputBytes, expected);
    assert.equal(await run13.outputBlob.text(), new TextDecoder().decode(expected));
    assert.equal(run13.outputTextPreview, new TextDecoder().decode(expected));

    // Chunk-size invariance (Constitution Article 5): 13 B vs 4096 B yield identical output & receipts
    assert.deepEqual(run13.outputDigest, run4096.outputDigest);
    assert.deepEqual(run13.inputDigests, run4096.inputDigests);
    assert.equal(run13.receiptJson, run4096.receiptJson);

    // Verify ADR-0008 tool receipt round-trip
    assert.ok(run13.receiptJson);
    const parsed = parseReceiptJson(run13.receiptJson);
    assert.equal(parsed.ok, true);
    if (parsed.ok) {
      assert.equal(parsed.receipt.schemaVersion, RECEIPT_SCHEMA_VERSION);
      assert.equal(parsed.receipt.moonwaterVersion, MOONWATER_VERSION);
      const verification = compareReceiptVerification(
        parsed.receipt,
        run13.inputDigests,
        run13.outputDigest,
        run13.outputDigest,
        {
          tool: { id: 'moonwater.seq-stats', version: '1.0.0' },
          config: { format: 'fastq' },
          decompress: null,
        },
      );
      assert.equal(verification.verified, true);
      assert.deepEqual(verification.mismatches, []);
    }

    // Spill-to-Blob behavior when inlineOutputLimitBytes is smaller than output
    const spilled = await runMoonwaterTool({
      module: wasm,
      input: reads,
      config: { format: 'fastq' },
      inlineOutputLimitBytes: 16,
    });
    assert.equal(spilled.outputBytes, undefined);
    assert.equal(spilled.outputBlob.size, expected.byteLength);
    assert.deepEqual(spilled.outputDigest, run13.outputDigest);
  });

  it('streams 2-port moonwater.bam-depth with chunk-size invariance (13 B vs 4096 B)', async () => {
    const wasm = readToolWasm('moonwater.bam-depth');
    const targets = readAsset('moonwater.bam-depth/1.0.0/targets-default.bed');
    const bam = readAsset('moonwater.bam-depth/1.0.0/sample-default.bam');
    const expected = readAsset('moonwater.bam-depth/1.0.0/expected-default.json');
    const config = {
      chromMismatchPolicy: 'reject',
      countDeletions: false,
      depthThresholds: [1, 10, 20, 30],
      minMapq: 0,
      primaryOnly: true,
      requireBgzfEof: false,
    };

    const run13 = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.bam-depth', version: '1.0.0' },
      inputs: {
        targets: new Blob([targets]),
        alignments: new Blob([bam]),
      },
      config,
      chunkBytes: 13,
    });

    const run4096 = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.bam-depth', version: '1.0.0' },
      inputs: { targets, alignments: bam },
      config,
      chunkBytes: 4096,
    });

    assert.equal(run13.streamed, true);
    assert.deepEqual(run13.portOrder, ['targets', 'alignments']);
    assert.deepEqual(run13.outputBytes, expected);
    assert.deepEqual(run13.outputDigest, run4096.outputDigest);
    assert.deepEqual(run13.inputDigests, run4096.inputDigests);
    assert.equal(run13.receiptJson, run4096.receiptJson);

    const parsed = parseReceiptJson(run13.receiptJson);
    assert.equal(parsed.ok, true);
    if (parsed.ok) {
      assert.deepEqual(Object.keys(parsed.receipt.inputs), ['alignments', 'targets']);
    }
  });

  it('falls back cleanly to moonwater-abi-v1 for non-streaming moonwater.bed-merge', async () => {
    const wasm = readToolWasm('moonwater.bed-merge');
    const bed = readAsset('moonwater.bed-merge/1.0.0/unsorted.bed');
    const expected = readAsset('moonwater.bed-merge/1.0.0/expected-unsorted-d0.bed');

    const res = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.bed-merge', version: '1.0.0' },
      inputs: { intervals: new Blob([bed]) },
      config: { distance: 0 },
    });

    assert.equal(res.streamed, false);
    assert.equal(res.chunkBytes, undefined);
    assert.deepEqual(res.outputBytes, expected);
    assert.equal(res.inputDigests.intervals.bytes, bed.byteLength);
    assert.equal(res.inputDigests.intervals.sha256, sha256Hex(bed));

    const manualReceipt = buildToolReceipt({
      tool: { id: 'moonwater.bed-merge', version: '1.0.0' },
      config: { distance: 0 },
      decompress: null,
      inputs: { intervals: { bytes: bed.byteLength, sha256: sha256Hex(bed) } },
      output: { bytes: expected.byteLength, sha256: sha256Hex(expected) },
    });
    assert.equal(res.receiptJson, manualReceipt);
  });

  it('falls back cleanly to moonwater-abi-v2 for non-streaming moonwater.bed-intersect and matches CLI receipt byte-for-byte', async () => {
    const wasm = readToolWasm('moonwater.bed-intersect');
    const a = readAsset('moonwater.bed-intersect/1.0.0/a-intersect.bed');
    const b = readAsset('moonwater.bed-intersect/1.0.0/b-intersect.bed');
    const expected = readAsset('moonwater.bed-intersect/1.0.0/expected-intersect.bed');

    const res = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.bed-intersect', version: '1.0.0' },
      inputs: { b: new Blob([b]), a },
      config: { mode: 'intersect' },
    });

    assert.equal(res.streamed, false);
    assert.deepEqual(res.outputBytes, expected);
    const goldenCliReceipt = `{"config":{"mode":"intersect"},"decompress":null,"inputs":{"a":{"bytes":270,"sha256":"dd244da86bf8459f203260b46df7568db517281aa8a1addb12e8ee3bde97e1ef"},"b":{"bytes":273,"sha256":"73d2226f5cc71dd48c9454d701a95c0a65c121b734adef2e7ff3998573036a11"}},"kind":"tool","moonwaterVersion":"${MOONWATER_VERSION}","output":{"bytes":59,"sha256":"524cc9d242df83ab69ee197a25d3a3f6c1665cd757b9eae2617d0f7d54b226b6"},"schemaVersion":"1","tool":{"id":"moonwater.bed-intersect","version":"1.0.0"}}\n`;
    assert.equal(res.receiptJson, goldenCliReceipt);
  });

  it('surfaces structured MoonwaterWasmError on scientific input errors', async () => {
    const wasm = readToolWasm('moonwater.seq-stats');
    const malformed = readAsset('moonwater.seq-stats/1.0.0/malformed-length.fq');

    await assert.rejects(
      () => runMoonwaterTool({
        module: wasm,
        input: malformed,
        config: { format: 'fastq' },
      }),
      (err) => {
        assert.ok(err instanceof MoonwaterWasmError);
        assert.equal(err.status, 2);
        assert.ok(typeof err.kind === 'string' && err.kind.length > 0);
        assert.ok(err.message.length > 0);
        return true;
      },
    );
  });
});

describe('runMoonwaterRecipe on real Moonwater DAG recipes', () => {
  const resolveModule = (toolId, version) => readToolWasm(toolId, version);

  it('executes recipes/fastq-qc-bundle.json (1-to-3 fan-out ADR-0009 bundle + ADR-0008 receipt) with chunk-size invariance', async () => {
    const recipeText = readFileSync(join(recipesDir, 'fastq-qc-bundle.json'), 'utf8');
    const recipeObj = JSON.parse(recipeText);
    const reads = readAsset('moonwater.seq-filter/1.0.0/reads.fq');

    const progress = [];
    const run13 = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { input: new Blob([reads]) },
      chunkBytes: 13,
      onProgress: (ev) => progress.push(ev),
    });

    const run4096 = await runMoonwaterRecipe({
      recipe: recipeObj,
      resolveModule,
      inputs: { input: reads },
      chunkBytes: 4096,
    });

    assert.equal(run13.topology, 'fanout');
    assert.deepEqual(run13.stepOrder, ['filter', 'stats', 'qual', 'kmer']);
    assert.deepEqual(run13.sinkStepIds.sort(), ['kmer', 'qual', 'stats']);
    assert.ok(progress.length > 0);

    // Chunk-size invariance across full multi-step DAG
    assert.deepEqual(run13.outputDigest, run4096.outputDigest);
    assert.deepEqual(run13.inputDigests, run4096.inputDigests);
    assert.equal(run13.receiptJson, run4096.receiptJson);

    // ADR-0009 multi-sink canonical JSON bundle structure
    const bundleText = new TextDecoder().decode(run13.outputBytes);
    assert.ok(bundleText.endsWith('\n'));
    const bundle = JSON.parse(bundleText);
    assert.equal(bundle.schemaVersion, '1');
    assert.deepEqual(bundle.recipe, { id: 'moonwater.fastq-qc-bundle', version: '1.0.0' });
    assert.deepEqual(Object.keys(bundle.outputs), ['kmer', 'qual', 'stats']);
    assert.equal(bundleText, `${canonicalJson(bundle)}\n`);

    // Exact ADR-0008 recipe receipt verification
    const expectedRecipeSha = sha256Hex(new TextEncoder().encode(canonicalJson(recipeObj)));
    assert.equal(run13.recipe.sha256, expectedRecipeSha);
    const expectedReceipt = buildRecipeReceipt({
      recipe: { id: 'moonwater.fastq-qc-bundle', version: '1.0.0', sha256: expectedRecipeSha },
      decompress: null,
      inputs: { input: { bytes: reads.byteLength, sha256: sha256Hex(reads) } },
      output: run13.outputDigest,
    });
    assert.equal(run13.receiptJson, expectedReceipt);
  });

  it('executes recipes/nanopore-multimodal-bam-prep.json (5-step multi-input, 3-sink BAM/BED/VCF DAG) with chunk-size invariance', async () => {
    const recipeText = readFileSync(join(recipesDir, 'nanopore-multimodal-bam-prep.json'), 'utf8');
    const recipeObj = JSON.parse(recipeText);

    const bam = readAsset('moonwater.bam-allele-counts/1.0.0/sample-default.bam');
    const sites = readAsset('moonwater.bam-allele-counts/1.0.0/sites-default.vcf');
    const genome = new TextEncoder().encode('chr1\t500\nchr2\t300\nchrM\t200\n');
    const repeats = new TextEncoder().encode('chr1\t0\t50\n');

    const run13 = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: {
        alignments: new Blob([bam]),
        genome,
        repeats,
        sites: new Blob([sites]),
      },
      chunkBytes: 13,
    });

    const run4096 = await runMoonwaterRecipe({
      recipe: recipeObj,
      resolveModule,
      inputs: {
        alignments: bam,
        genome,
        repeats,
        sites,
      },
      chunkBytes: 4096,
    });

    assert.equal(run13.topology, 'dag');
    assert.deepEqual([...run13.sinkStepIds].sort(), ['allele_counts', 'bam_qc', 'binned_depth']);

    // Verify BAM streaming steps actually streamed
    const streamedSteps = run13.steps.filter((s) => s.streamed).map((s) => s.stepId);
    assert.ok(streamedSteps.includes('bam_qc'));
    assert.ok(streamedSteps.includes('binned_depth'));
    assert.ok(streamedSteps.includes('allele_counts'));

    // Chunk-size invariance across the 5-step DAG
    assert.deepEqual(run13.outputDigest, run4096.outputDigest);
    assert.deepEqual(run13.inputDigests, run4096.inputDigests);
    assert.equal(run13.receiptJson, run4096.receiptJson);

    // Verify all 4 named input digests match independently computed SHA-256
    assert.deepEqual(run13.inputDigests, {
      alignments: { bytes: bam.byteLength, sha256: sha256Hex(bam) },
      genome: { bytes: genome.byteLength, sha256: sha256Hex(genome) },
      repeats: { bytes: repeats.byteLength, sha256: sha256Hex(repeats) },
      sites: { bytes: sites.byteLength, sha256: sha256Hex(sites) },
    });

    // Verify ADR-0009 multi-sink JSON bundle
    const bundle = JSON.parse(new TextDecoder().decode(run13.outputBytes));
    assert.equal(bundle.schemaVersion, '1');
    assert.deepEqual(bundle.recipe, { id: 'moonwater.nanopore-multimodal-bam-prep', version: '1.0.0' });
    assert.deepEqual(Object.keys(bundle.outputs), ['allele_counts', 'bam_qc', 'binned_depth']);
    assert.ok(bundle.outputs.bam_qc.qcPass.total > 0);
    assert.ok(bundle.outputs.bam_qc.header.referenceCount > 0);
    assert.ok(bundle.outputs.binned_depth.targetCount > 0);
    assert.ok(bundle.outputs.allele_counts.siteCount > 0);

    // Verify exact ADR-0008 recipe receipt
    const expectedRecipeSha = sha256Hex(new TextEncoder().encode(canonicalJson(recipeObj)));
    const expectedReceipt = buildRecipeReceipt({
      recipe: { id: 'moonwater.nanopore-multimodal-bam-prep', version: '1.0.0', sha256: expectedRecipeSha },
      decompress: null,
      inputs: run13.inputDigests,
      output: run13.outputDigest,
    });
    assert.equal(run13.receiptJson, expectedReceipt);
  });

  it('executes linear non-streaming recipe recipes/bed-merge-and-stats.json', async () => {
    const recipeText = readFileSync(join(recipesDir, 'bed-merge-and-stats.json'), 'utf8');
    const bed = readAsset('moonwater.bed-merge/1.0.0/unsorted.bed');

    const result = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { input: bed },
    });

    assert.equal(result.topology, 'linear');
    assert.deepEqual(result.stepOrder, ['merge', 'stats']);
    assert.deepEqual(result.sinkStepIds, ['stats']);
    assert.equal(result.inputDigests.input.bytes, bed.byteLength);
    assert.equal(result.inputDigests.input.sha256, sha256Hex(bed));
    const stats = JSON.parse(new TextDecoder().decode(result.outputBytes));
    assert.ok(stats.intervalCount > 0);
    assert.equal(stats.mergedIntervalCount, stats.intervalCount);
  });

  it('rejects cyclic recipes before running any WASM modules', async () => {
    const cyclic = {
      ref: { id: 'test.cyclic', version: '1.0.0' },
      composition: 'compatible',
      steps: [
        { id: 'a', tool: { id: 'moonwater.seq-filter', version: '1.0.0' }, config: {} },
        { id: 'b', tool: { id: 'moonwater.seq-filter', version: '1.0.0' }, config: {} },
      ],
      edges: [
        { fromStep: 'a', fromPort: 'filtered', toStep: 'b', toPort: 'sequences' },
        { fromStep: 'b', fromPort: 'filtered', toStep: 'a', toPort: 'sequences' },
      ],
    };

    await assert.rejects(
      () => runMoonwaterRecipe({
        recipe: cyclic,
        resolveModule: () => {
          throw new Error('resolveModule should not be called on cyclic recipe');
        },
        inputs: { input: new Uint8Array(0) },
      }),
      (err) => err instanceof MoonwaterWasmError && err.kind === 'cycle_detected',
    );
  });

  it('runs moonwater.mlp-infer directly and executes recipes/nanopore-methylation-to-mlp-infer.json end-to-end', async () => {
    const mlpWasm = readAsset('moonwater.mlp-infer/1.0.0/moonwater_mlp_infer_wasm.wasm');
    const model = readAsset('moonwater.mlp-infer/1.0.0/demo-mlp.safetensors');
    const features = readAsset('moonwater.mlp-infer/1.0.0/samples.tsv');
    const expected = JSON.parse(new TextDecoder().decode(readAsset('moonwater.mlp-infer/1.0.0/expected-tsv.json')));

    const info = await inspectMoonwaterModule(mlpWasm);
    assert.equal(info.importCount, 0);
    assert.equal(info.abiVersion, 2);
    assert.equal(info.supportsStreaming, true);
    assert.deepEqual(info.streamPortOrder, ['model', 'features']);

    const mlpRun = await runMoonwaterTool({
      module: mlpWasm,
      tool: { id: 'moonwater.mlp-infer', version: '1.0.0' },
      inputs: { model: new Blob([model]), features: new Blob([features]) },
      config: {
        format: 'tsv',
        layers: [
          { type: 'linear', weight: 'fc1.weight', bias: 'fc1.bias' },
          { type: 'layer_norm', weight: 'ln1.weight', bias: 'ln1.bias', eps: '1e-5' },
          { type: 'activation', fn: 'gelu' },
          { type: 'linear', weight: 'fc2.weight', bias: 'fc2.bias' },
        ],
        outputActivation: 'softmax',
        classLabels: ['class_alpha', 'class_beta', 'class_gamma'],
        featureNames: ['cg000001', 'cg000002', 'cg000003', 'cg_uncovered'],
      },
      chunkBytes: 64,
    });
    assert.equal(mlpRun.streamed, true);
    assert.deepEqual(JSON.parse(new TextDecoder().decode(mlpRun.outputBytes)), expected);

    const recipeText = readFileSync(join(recipesDir, 'nanopore-methylation-to-mlp-infer.json'), 'utf8');
    const alignments = readAsset('moonwater.bam-mod-pileup/1.0.0/sample-mods-5mc-5hmc.bam');
    const probes = readAsset('moonwater.bed-slop/1.0.0/intervals-unstranded.bed');
    const genome = readAsset('moonwater.bed-slop/1.0.0/genome-unstranded.chrom.sizes');

    const recipeRun = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: {
        alignments: new Blob([alignments]),
        probes: new Blob([probes]),
        genome: new Blob([genome]),
        model: new Blob([model]),
      },
      chunkBytes: 128,
    });
    assert.equal(recipeRun.topology, 'dag');
    assert.deepEqual(recipeRun.sinkStepIds, ['infer_mlp']);
    const out = JSON.parse(new TextDecoder().decode(recipeRun.outputBytes));
    assert.equal(out.modelSha256, sha256Hex(model));
    assert.equal(out.sampleCount, 1);
    assert.ok(recipeRun.receiptJson.includes('"kind":"recipe"'));
  });
});

describe('ADR-0016 lockstep multi-instance wave streaming', () => {
  it('reuses linear-memory scratch buffers via createMoonwaterStreamSession and produces identical output', async () => {
    const seqFilterWasm = readToolWasm('moonwater.seq-filter');
    const fasta = new TextEncoder().encode('>r1\nACGTACGT\n>r2\nAC\n>r3\nGGCCGGCC\n');
    const session = await createMoonwaterStreamSession(seqFilterWasm, {
      config: { format: 'fasta', lineWidth: 0, maxLength: 100, maxNBases: 2, minLength: 4 },
      chunkCapacityBytes: 16,
    });
    const emitted = [];
    try {
      for (let i = 0; i < fasta.byteLength; i += 7) {
        session.push('sequences', fasta.subarray(i, Math.min(fasta.byteLength, i + 7)), (view) => {
          if (view.byteLength > 0) emitted.push(new Uint8Array(view));
        });
      }
      session.endPort('sequences', (view) => {
        if (view.byteLength > 0) emitted.push(new Uint8Array(view));
      });
      session.finish((view) => {
        if (view.byteLength > 0) emitted.push(new Uint8Array(view));
      });
    } finally {
      session.dispose();
    }
    const text = new TextDecoder().decode(Buffer.concat(emitted));
    assert.equal(text, '>r1\nACGTACGT\n>r3\nGGCCGGCC\n');
  });

  it('fuses linear chain filter-revcomp-stats and 1-to-3 fastq-qc-bundle with chunk invariance (17 B vs 64 KiB vs 512 KiB)', async () => {
    const linearRecipe = readFileSync(join(repoRoot, 'recipes/filter-revcomp-stats.json'), 'utf8');
    const fasta = new Uint8Array(readFileSync(join(repoRoot, 'crates/seq-filter/fixtures/contigs.fa')));
    const results = [];
    for (const chunkBytes of [17, 65536, 524288]) {
      const res = await runMoonwaterRecipe({
        recipe: linearRecipe,
        resolveModule: (id, ver) => readToolWasm(id, ver),
        inputs: { input: new Blob([fasta]) },
        chunkBytes,
      });
      results.push(res);
    }
    assert.equal(results[0].wavePlan.numWaves, 1);
    assert.deepEqual(results[0].wavePlan.edgeKinds, ['stream-edge', 'stream-edge']);
    for (const r of results) {
      assert.deepEqual(r.outputDigest, results[0].outputDigest);
      assert.deepEqual(r.steps.map((s) => s.outputDigest), results[0].steps.map((s) => s.outputDigest));
      assert.equal(r.receiptJson, results[0].receiptJson);
    }

    const fanoutRecipe = readFileSync(join(repoRoot, 'recipes/fastq-qc-bundle.json'), 'utf8');
    const fastq = new Uint8Array(readFileSync(join(repoRoot, 'crates/seq-filter/fixtures/reads.fq')));
    const fanRuns = [];
    for (const chunkBytes of [17, 65536, 524288]) {
      fanRuns.push(
        await runMoonwaterRecipe({
          recipe: fanoutRecipe,
          resolveModule: (id, ver) => readToolWasm(id, ver),
          inputs: { input: new Blob([fastq]) },
          chunkBytes,
        }),
      );
    }
    assert.equal(fanRuns[0].wavePlan.numWaves, 1);
    assert.deepEqual(fanRuns[0].wavePlan.edgeKinds, ['stream-edge', 'stream-edge', 'stream-edge']);
    for (const r of fanRuns) {
      assert.deepEqual(r.outputDigest, fanRuns[0].outputDigest);
      assert.deepEqual(r.steps.map((s) => s.outputDigest), fanRuns[0].steps.map((s) => s.outputDigest));
      assert.equal(r.receiptJson, fanRuns[0].receiptJson);
    }
  });

  it('decomposes 2-wave multi-port clinical-panel-vcf-qc and preserves chunk-size & receipt invariance', async () => {
    const recipe = readFileSync(join(repoRoot, 'recipes/clinical-panel-vcf-qc.json'), 'utf8');
    const vcf = new Uint8Array(readFileSync(join(repoRoot, 'crates/vcf-filter/fixtures/sample.vcf')));
    const bed = new Uint8Array(readFileSync(join(repoRoot, 'crates/bed-merge/fixtures/unsorted.bed')));

    const runs = [];
    for (const chunkBytes of [17, 65536, 524288]) {
      runs.push(
        await runMoonwaterRecipe({
          recipe,
          resolveModule: (id, ver) => readToolWasm(id, ver),
          inputs: {
            variants: new Blob([vcf]),
            panel: new Blob([bed]),
          },
          chunkBytes,
        }),
      );
    }

    assert.equal(runs[0].wavePlan.numWaves, 2);
    assert.deepEqual(runs[0].wavePlan.waveByStepId, {
      merge_panel: 0,
      filter_vcf: 1,
      intersect: 1,
      stats: 1,
    });
    assert.deepEqual(runs[0].wavePlan.edgeKinds, ['stream-edge', 'stage-cut', 'stream-edge']);
    for (const r of runs) {
      assert.deepEqual(r.outputDigest, runs[0].outputDigest);
      assert.deepEqual(r.steps.map((s) => s.outputDigest), runs[0].steps.map((s) => s.outputDigest));
      assert.equal(r.receiptJson, runs[0].receiptJson);
    }
  });
});

describe('ADR-0026 moonwater-stream-v2 variadic streaming (moonwater.bam-cat)', () => {
  it('inspects and streams multi-batch Dorado BAMs via moonwater-stream-v2 with chunk invariance and outputSink parity', async () => {
    const wasmPath = join(
      repoRoot,
      'target/wasm32-unknown-unknown/release/moonwater_bam_cat_wasm.wasm',
    );
    const sealedWasmPath = join(
      repoRoot,
      'web/public/catalog/assets/moonwater.bam-cat/1.0.0/moonwater_bam_cat_wasm.wasm',
    );
    const wasm = existsSync(wasmPath)
      ? new Uint8Array(readFileSync(wasmPath))
      : existsSync(sealedWasmPath)
        ? new Uint8Array(readFileSync(sealedWasmPath))
        : null;
    if (!wasm) return;

    const b1 = new Uint8Array(readFileSync(join(repoRoot, 'crates/bam-cat/fixtures/dorado_batch1.bam')));
    const b2 = new Uint8Array(readFileSync(join(repoRoot, 'crates/bam-cat/fixtures/dorado_batch2.bam')));
    const expected = new Uint8Array(
      readFileSync(join(repoRoot, 'crates/bam-cat/fixtures/dorado_expected.bam')),
    );

    const info = await inspectMoonwaterModule(wasm);
    assert.equal(info.importCount, 0);
    assert.equal(info.supportsStreaming, true);
    assert.equal(info.streamAbiVersion, 2);
    assert.deepEqual(info.streamPortOrder, ['alignments']);
    assert.deepEqual(info.streamPortSpecs, [
      { name: 'alignments', variadic: true, minItems: 1 },
    ]);

    const run7 = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.bam-cat', version: '1.0.0' },
      inputs: { alignments: [new Blob([b1]), new Blob([b2])] },
      config: {},
      chunkBytes: 7,
    });
    assert.equal(run7.streamed, true);
    assert.deepEqual(run7.outputBytes, expected);

    const sinkChunks = [];
    const runSink = await runMoonwaterTool({
      module: wasm,
      tool: { id: 'moonwater.bam-cat', version: '1.0.0' },
      inputs: { alignments: [b1, b2] },
      config: {},
      chunkBytes: 65536,
      outputSink: {
        write(chunk) {
          sinkChunks.push(new Uint8Array(chunk));
        },
        finish() {},
      },
    });
    assert.equal(runSink.outputStreamedToSink, true);
    assert.equal(runSink.outputBytes, undefined);
    const sinkBytes = new Uint8Array(Buffer.concat(sinkChunks));
    assert.deepEqual(sinkBytes, expected);
    assert.deepEqual(runSink.outputDigest, run7.outputDigest);
    assert.deepEqual(runSink.inputDigests, run7.inputDigests);
    assert.equal(runSink.receiptJson, run7.receiptJson);

    // Verify canonical ordered variadic input digest matches Rust CLI StreamDigest::from_variadic_items.
    const expectedVariadicSha = sha256Hex(
      new TextEncoder().encode(
        canonicalJson([
          { bytes: b1.byteLength, sha256: sha256Hex(b1) },
          { bytes: b2.byteLength, sha256: sha256Hex(b2) },
        ]),
      ),
    );
    assert.deepEqual(run7.inputDigests.alignments, {
      bytes: b1.byteLength + b2.byteLength,
      sha256: expectedVariadicSha,
    });
  });

  it('runMoonwaterRecipe supports streaming gzip decompression with CLI-verifiable receipts and strict config rejections', async () => {
    const resolveMod = (toolId, version) => readToolWasm(toolId, version);
    const gzMod = readToolWasm('moonwater.gzip-decompress', '1.0.0');

    // 1. Legacy single-input multi-step streaming recipe: fastq-qc-bundle.json
    const fqRecipeText = readFileSync(join(recipesDir, 'fastq-qc-bundle.json'), 'utf8');
    const fqPlain = new TextEncoder().encode(
      '@r1\nACGTACGTACGTACGTACGTACGTACGTACGT\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n'
        + '@r2\nTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTT\n+\nIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII\n',
    );
    const fqGz = new Uint8Array(gzipSync(fqPlain));

    const fqPlainRes = await runMoonwaterRecipe({
      recipe: fqRecipeText,
      resolveModule: resolveMod,
      inputs: { input: fqPlain },
      chunkBytes: 17,
    });
    const fqGzRes = await runMoonwaterRecipe({
      recipe: fqRecipeText,
      resolveModule: resolveMod,
      gzipDecompressModule: gzMod,
      decompress: 'gzip',
      inputs: { input: fqGz },
      chunkBytes: 11,
    });
    assert.deepEqual(fqGzRes.outputBytes, fqPlainRes.outputBytes);
    assert.deepEqual(fqGzRes.inputDigests.input, {
      bytes: fqGz.byteLength,
      sha256: sha256Hex(fqGz),
    });
    const fqParsed = JSON.parse(fqGzRes.receiptJson);
    assert.equal(fqParsed.kind, 'recipe');
    assert.equal(fqParsed.decompress, 'gzip');

    // 2. Multi-input multi-step recipe: clinical-panel-vcf-qc.json (per-port gzip on variants)
    const vcfRecipeText = readFileSync(join(recipesDir, 'clinical-panel-vcf-qc.json'), 'utf8');
    const vcfPlain = new TextEncoder().encode(
      '##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n'
        + 'chr1\t100\t.\tA\tG\t50\tPASS\t.\n'
        + 'chr1\t200\t.\tC\tT\t10\tLowQual\t.\n',
    );
    const vcfGz = new Uint8Array(gzipSync(vcfPlain));
    const bedPlain = new TextEncoder().encode('chr1\t50\t150\tpanel1\n');

    const vcfPlainRes = await runMoonwaterRecipe({
      recipe: vcfRecipeText,
      resolveModule: resolveMod,
      inputs: { variants: vcfPlain, panel: bedPlain },
      chunkBytes: 13,
    });
    const vcfGzRes = await runMoonwaterRecipe({
      recipe: vcfRecipeText,
      resolveModule: resolveMod,
      gzipDecompressModule: gzMod,
      decompress: { variants: 'gzip' },
      inputs: { variants: vcfGz, panel: bedPlain },
      chunkBytes: 9,
    });
    assert.deepEqual(vcfGzRes.outputBytes, vcfPlainRes.outputBytes);
    assert.deepEqual(vcfGzRes.inputDigests.variants, {
      bytes: vcfGz.byteLength,
      sha256: sha256Hex(vcfGz),
    });
    const vcfParsed = JSON.parse(vcfGzRes.receiptJson);
    assert.equal(vcfParsed.kind, 'recipe');
    assert.deepEqual(vcfParsed.decompress, { variants: 'gzip' });

    // 3. Multi-input 3-sink DAG recipe: nanopore-multimodal-bam-prep.json
    // Exercises both runSingleStep (repeats -> bed-intersect) and Step A non-probe port
    // (sites -> bam-allele-counts) gzip decompression alongside uncompressed BAM + genome.
    const mmRecipeText = readFileSync(join(recipesDir, 'nanopore-multimodal-bam-prep.json'), 'utf8');
    const mmBam = readAsset('moonwater.bam-allele-counts/1.0.0/sample-default.bam');
    const mmSitesPlain = readAsset('moonwater.bam-allele-counts/1.0.0/sites-default.vcf');
    const mmSitesGz = new Uint8Array(gzipSync(mmSitesPlain));
    const mmGenome = new TextEncoder().encode('chr1\t500\nchr2\t300\nchrM\t200\n');
    const mmRepeatsPlain = new TextEncoder().encode('chr1\t0\t50\n');
    const mmRepeatsGz = new Uint8Array(gzipSync(mmRepeatsPlain));

    const mmPlainRes = await runMoonwaterRecipe({
      recipe: mmRecipeText,
      resolveModule: resolveMod,
      inputs: { alignments: mmBam, genome: mmGenome, repeats: mmRepeatsPlain, sites: mmSitesPlain },
      chunkBytes: 17,
    });
    const mmGzRes = await runMoonwaterRecipe({
      recipe: mmRecipeText,
      resolveModule: resolveMod,
      decompress: { repeats: 'gzip', sites: 'gzip' },
      inputs: { alignments: mmBam, genome: mmGenome, repeats: mmRepeatsGz, sites: mmSitesGz },
      chunkBytes: 11,
    });
    assert.deepEqual(mmGzRes.outputBytes, mmPlainRes.outputBytes);
    const mmParsed = JSON.parse(mmGzRes.receiptJson);
    assert.equal(mmParsed.kind, 'recipe');
    assert.deepEqual(mmParsed.decompress, { repeats: 'gzip', sites: 'gzip' });

    // Cross-check emitted ADR-0009 multi-sink bundle receipts against native CLI when built.
    const cliCandidates = [
      join(repoRoot, 'target/debug/moonwater'),
      join(repoRoot, 'target/release/moonwater'),
    ];
    const cliBin = cliCandidates.find((p) => existsSync(p));
    if (cliBin) {
      const tmp = mkdtempSync(join(tmpdir(), 'mw-wasm-recipe-gz-'));
      try {
        const fqGzPath = join(tmp, 'in.fastq.gz');
        const fqRecPath = join(tmp, 'fq.receipt.json');
        writeFileSync(fqGzPath, fqGz);
        writeFileSync(fqRecPath, fqGzRes.receiptJson);
        execFileSync(cliBin, [
          'verify-receipt',
          fqRecPath,
          '--recipe',
          join(recipesDir, 'fastq-qc-bundle.json'),
          '--input',
          fqGzPath,
        ]);

        const mmBamPath = join(tmp, 'alignments.bam');
        const mmGenomePath = join(tmp, 'genome.chrom.sizes');
        const mmRepeatsPath = join(tmp, 'repeats.bed.gz');
        const mmSitesPath = join(tmp, 'sites.vcf.gz');
        const mmOutPath = join(tmp, 'mm.bundle.json');
        const mmRecPath = join(tmp, 'mm.receipt.json');
        writeFileSync(mmBamPath, mmBam);
        writeFileSync(mmGenomePath, mmGenome);
        writeFileSync(mmRepeatsPath, mmRepeatsGz);
        writeFileSync(mmSitesPath, mmSitesGz);
        writeFileSync(mmOutPath, mmGzRes.outputBytes);
        writeFileSync(mmRecPath, mmGzRes.receiptJson);
        execFileSync(cliBin, [
          'verify-receipt',
          mmRecPath,
          '--recipe',
          join(recipesDir, 'nanopore-multimodal-bam-prep.json'),
          '--input-port',
          `alignments=${mmBamPath}`,
          '--input-port',
          `genome=${mmGenomePath}`,
          '--input-port',
          `repeats=${mmRepeatsPath}`,
          '--input-port',
          `sites=${mmSitesPath}`,
          '--output',
          mmOutPath,
        ]);
      } finally {
        rmSync(tmp, { recursive: true, force: true });
      }
    }

    // 3. Strict config error rejections (kind: 'config', status: 3).
    const assertConfigReject = async (opts) => {
      await assert.rejects(
        () => runMoonwaterRecipe(opts),
        (err) => err instanceof MoonwaterWasmError && err.kind === 'config' && err.status === 3,
      );
    };
    await assertConfigReject({
      recipe: fqRecipeText,
      resolveModule: resolveMod,
      decompress: 'bgzf',
      inputs: { input: fqGz },
    });
    await assertConfigReject({
      recipe: vcfRecipeText,
      resolveModule: resolveMod,
      decompress: 'gzip',
      inputs: { variants: vcfGz, panel: bedPlain },
    });
    await assertConfigReject({
      recipe: vcfRecipeText,
      resolveModule: resolveMod,
      decompress: { nonexistent: 'gzip' },
      inputs: { variants: vcfGz, panel: bedPlain },
    });
    const somRecipeText = readFileSync(join(recipesDir, 'somatic-panel-tumor-normal-qc.json'), 'utf8');
    await assertConfigReject({
      recipe: somRecipeText,
      resolveModule: resolveMod,
      decompress: { tumor_alignments: 'gzip' },
      inputs: {
        tumor_alignments: new Uint8Array(),
        normal_alignments: new Uint8Array(),
        panel_targets: bedPlain,
        fingerprint_sites: vcfPlain,
      },
    });
  });
});


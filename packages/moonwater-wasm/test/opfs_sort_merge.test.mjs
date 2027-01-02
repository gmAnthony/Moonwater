import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  createMemoryStageStore,
  inspectMoonwaterModule,
  runMoonwaterTool,
  runOpfsBamMerge,
  runOpfsBamSort,
  sha256Hex,
} from '../dist/index.js';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..', '..');
const assetsDir = join(root, 'web', 'public', 'catalog', 'assets');

const catWasmBytes = readFileSync(
  join(assetsDir, 'moonwater.bam-cat', '1.0.0', 'moonwater_bam_cat_wasm.wasm'),
);
const mergeWasmBytes = readFileSync(
  join(assetsDir, 'moonwater.bam-merge', '0.1.0', 'moonwater_bam_merge_wasm.wasm'),
);
const sortWasmBytes = readFileSync(
  join(assetsDir, 'moonwater.bam-sort', '0.1.0', 'moonwater_bam_sort_wasm.wasm'),
);
const shard1 = readFileSync(join(root, 'crates', 'bam-merge', 'fixtures', 'shard1.bam'));
const shard2 = readFileSync(join(root, 'crates', 'bam-merge', 'fixtures', 'shard2.bam'));
const expectedMerged = readFileSync(
  join(root, 'crates', 'bam-merge', 'fixtures', 'expected-merged.bam'),
);
const unsortedBam = readFileSync(join(root, 'crates', 'bam-sort', 'fixtures', 'unsorted.bam'));
const expectedCoord = readFileSync(
  join(root, 'crates', 'bam-sort', 'fixtures', 'expected-coord.bam'),
);
const expectedQname = readFileSync(
  join(root, 'crates', 'bam-sort', 'fixtures', 'expected-qname.bam'),
);

test('ADR-0038 Wave C WASMs have zero host imports and expose additive OPFS sort/merge exports', async () => {
  const mergeInfo = await inspectMoonwaterModule(mergeWasmBytes);
  assert.equal(mergeInfo.importCount, 0);
  assert.equal(mergeInfo.streamAbiVersion, 2);
  assert.ok(mergeInfo.exports.includes('mw_merge_begin'));
  assert.ok(mergeInfo.exports.includes('mw_merge_step'));
  assert.ok(mergeInfo.exports.includes('mw_merge_push_shard'));
  assert.ok(mergeInfo.exports.includes('mw_merge_end_shard'));

  const sortInfo = await inspectMoonwaterModule(sortWasmBytes);
  assert.equal(sortInfo.importCount, 0);
  assert.equal(sortInfo.abiVersion, 1);
  assert.equal(sortInfo.streamAbiVersion, 1);
  assert.ok(sortInfo.exports.includes('mw_sort_begin'));
  assert.ok(sortInfo.exports.includes('mw_sort_push'));
  assert.ok(sortInfo.exports.includes('mw_sort_ack_spill'));
  assert.ok(sortInfo.exports.includes('mw_sort_finish'));
});

test('runOpfsBamMerge demand-paged merge matches golden bit-for-bit across chunk sizes and multi-pass fan-in', async () => {
  const singlePass = await runOpfsBamMerge({
    mergeModule: mergeWasmBytes,
    shards: [shard1, shard2],
    chunkBytes: 1024,
  });
  assert.equal(singlePass.mergePasses, 1);
  assert.equal(singlePass.spilledIntermediateRuns, 0);
  assert.deepEqual(Buffer.from(singlePass.outputBytes), expectedMerged);
  assert.equal(singlePass.outputDigest.sha256, sha256Hex(expectedMerged));

  // Multi-pass contiguous-group merge tree (5 shards with identical headers, fan-in=2 -> identical to fan-in=64)
  const fiveShards = [expectedMerged, expectedMerged, expectedMerged, expectedMerged, expectedMerged];
  const wide = await runOpfsBamMerge({
    mergeModule: mergeWasmBytes,
    shards: fiveShards,
    maxMergeFanIn: 64,
    chunkBytes: 1024,
  });
  const narrowStore = createMemoryStageStore();
  const narrow = await runOpfsBamMerge({
    mergeModule: mergeWasmBytes,
    shards: fiveShards,
    maxMergeFanIn: 2,
    spillStore: narrowStore,
    chunkBytes: 1024,
  });
  assert.ok(narrow.mergePasses > 1);
  assert.ok(narrow.spilledIntermediateRuns >= 2);
  assert.equal(narrow.outputDigest.sha256, wide.outputDigest.sha256);
  assert.deepEqual(Buffer.from(narrow.outputBytes), Buffer.from(wide.outputBytes));
});

test('runOpfsBamSort matches zero-spill and native CLI bit-for-bit under forced multi-run OPFS spill', async () => {
  // Zero-spill fast path (coordinate and queryname natural)
  const coordZero = await runOpfsBamSort({
    sortModule: sortWasmBytes,
    mergeModule: mergeWasmBytes,
    input: unsortedBam,
    maxMemoryBytes: 1024 * 1024,
    chunkBytes: 1024,
  });
  assert.equal(coordZero.spilledRuns, 0);
  assert.deepEqual(Buffer.from(coordZero.outputBytes), expectedCoord);

  const qnameZero = await runOpfsBamSort({
    sortModule: sortWasmBytes,
    mergeModule: mergeWasmBytes,
    input: unsortedBam,
    config: { sortOrder: 'queryname', querynameOrder: 'natural' },
    maxMemoryBytes: 1024 * 1024,
    chunkBytes: 1024,
  });
  assert.equal(qnameZero.spilledRuns, 0);
  assert.deepEqual(Buffer.from(qnameZero.outputBytes), expectedQname);

  // Build an unsorted BAM > 180 KiB raw via bam-cat WASM so 64 KiB budget spills >= 3 runs
  const catRes = await runMoonwaterTool({
    module: catWasmBytes,
    inputs: {
      alignments: Array.from({ length: 160 }, () => new Uint8Array(unsortedBam)),
    },
  });
  const bigUnsorted = catRes.outputBytes;
  assert.ok(bigUnsorted && bigUnsorted.byteLength > 0);

  const inMemSorted = await runOpfsBamSort({
    sortModule: sortWasmBytes,
    mergeModule: mergeWasmBytes,
    input: bigUnsorted,
    maxMemoryBytes: 16 * 1024 * 1024,
    chunkBytes: 16_384,
  });
  assert.equal(inMemSorted.spilledRuns, 0);

  const spillStore = createMemoryStageStore();
  const opfsSorted = await runOpfsBamSort({
    sortModule: sortWasmBytes,
    mergeModule: mergeWasmBytes,
    input: bigUnsorted,
    maxMemoryBytes: 65_536,
    maxMergeFanIn: 2,
    spillStore,
    chunkBytes: 16_384,
  });

  assert.ok(opfsSorted.spilledRuns >= 2, `expected >= 2 spilled runs, got ${opfsSorted.spilledRuns}`);
  assert.ok(opfsSorted.mergePasses >= 1);
  assert.equal(opfsSorted.outputDigest.sha256, inMemSorted.outputDigest.sha256);
  assert.deepEqual(Buffer.from(opfsSorted.outputBytes), Buffer.from(inMemSorted.outputBytes));

  const cliBin = process.env.MOONWATER_BIN || join(root, 'target', 'debug', 'moonwater');
  if (existsSync(cliBin)) {
    const cliSorted = execFileSync(cliBin, ['run', 'moonwater.bam-sort@0.1.0', '--config', '{}'], {
      input: Buffer.from(bigUnsorted),
      maxBuffer: 16 * 1024 * 1024,
    });
    assert.equal(opfsSorted.outputDigest.sha256, sha256Hex(cliSorted));
    assert.deepEqual(Buffer.from(opfsSorted.outputBytes), cliSorted);
  }
});

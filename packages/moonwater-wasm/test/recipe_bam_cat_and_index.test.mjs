import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import { runMoonwaterRecipe } from '../dist/index.js';

const __dirname = fileURLToPath(new URL('.', import.meta.url));
const repoRoot = resolve(__dirname, '../../..');
const catalogAssetsRoot = join(repoRoot, 'web', 'public', 'catalog', 'assets');

function loadSealedWasm(toolId, version) {
  const short = toolId.replace(/^moonwater\./, '').replace(/-/g, '_');
  const wasmPath = join(catalogAssetsRoot, toolId, version, `moonwater_${short}_wasm.wasm`);
  return new Uint8Array(readFileSync(wasmPath));
}

function createMemorySink() {
  const chunks = [];
  let finished = false;
  let aborted = false;
  return {
    sink: {
      async write(chunk) {
        chunks.push(new Uint8Array(chunk));
      },
      async finish() {
        finished = true;
      },
      async abort() {
        aborted = true;
      },
    },
    get finished() {
      return finished;
    },
    get aborted() {
      return aborted;
    },
    toBytes() {
      const total = chunks.reduce((s, c) => s + c.byteLength, 0);
      const out = new Uint8Array(total);
      let off = 0;
      for (const c of chunks) {
        out.set(c, off);
        off += c.byteLength;
      }
      return out;
    },
  };
}

describe('ADR-0026 PR 3: recipes/bam-cat-and-index.json (variadic + named binary outputs)', () => {
  it('streams multi-batch Dorado BAMs into merged.bam + .bai in a single wave with chunk invariance, outputSinks, and CLI receipt parity', async () => {
    const recipePath = join(repoRoot, 'recipes', 'bam-cat-and-index.json');
    const recipeText = readFileSync(recipePath, 'utf8');
    const batch1Path = join(repoRoot, 'crates', 'bam-cat', 'fixtures', 'dorado_batch1.bam');
    const batch2Path = join(repoRoot, 'crates', 'bam-cat', 'fixtures', 'dorado_batch2.bam');
    const batch1 = new Uint8Array(readFileSync(batch1Path));
    const batch2 = new Uint8Array(readFileSync(batch2Path));
    const expectedBam = new Uint8Array(
      readFileSync(join(repoRoot, 'crates', 'bam-cat', 'fixtures', 'dorado_expected.bam')),
    );
    const expectedBai = new Uint8Array(
      readFileSync(join(repoRoot, 'crates', 'bam-index', 'fixtures', 'dorado_unaligned.bam.bai')),
    );

    const resolveModule = (toolId, version) => loadSealedWasm(toolId, version);

    // 1. In-memory buffered named outputs at 17 B prime chunk size (single fused Wave 0).
    const res17 = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { alignments: [batch1, batch2] },
      chunkBytes: 17,
    });
    assert.equal(res17.wavePlan.numWaves, 1);
    assert.deepEqual(res17.wavePlan.edgeKinds, ['stream-edge']);
    assert.ok(res17.outputs);
    assert.deepEqual(res17.outputs.alignments.outputBytes, expectedBam);
    assert.deepEqual(res17.outputs.index.outputBytes, expectedBai);

    // 2. Streaming directly to independent outputSinks (simulating OPFS / disk handles) at 64 KiB.
    const bamSink = createMemorySink();
    const baiSink = createMemorySink();
    const resSink = await runMoonwaterRecipe({
      recipe: recipeText,
      resolveModule,
      inputs: { alignments: [new Blob([batch1]), new Blob([batch2])] },
      chunkBytes: 65536,
      outputSinks: {
        alignments: bamSink.sink,
        index: baiSink.sink,
      },
    });
    assert.equal(bamSink.finished, true);
    assert.equal(baiSink.finished, true);
    assert.equal(resSink.outputStreamedToSink, true);
    assert.deepEqual(bamSink.toBytes(), expectedBam);
    assert.deepEqual(baiSink.toBytes(), expectedBai);
    assert.equal(resSink.receiptJson, res17.receiptJson);

    const receiptObj = JSON.parse(resSink.receiptJson);
    assert.equal(receiptObj.kind, 'recipe');
    assert.equal(receiptObj.output, undefined);
    assert.equal(receiptObj.outputs.alignments.bytes, expectedBam.byteLength);
    assert.equal(receiptObj.outputs.index.bytes, expectedBai.byteLength);

    // 3. Cross-check exact byte-for-byte ADR-0008 receipt parity with native CLI when built.
    const cliBin = join(repoRoot, 'target', 'debug', 'moonwater');
    if (existsSync(cliBin)) {
      const dir = mkdtempSync(join(tmpdir(), 'mw-bam-cat-index-sdk-'));
      try {
        const cliBam = join(dir, 'merged.bam');
        const cliBai = join(dir, 'merged.bam.bai');
        const cliReceipt = join(dir, 'cli.receipt.json');
        execFileSync(cliBin, [
          'run-recipe',
          recipePath,
          '--input-port',
          `alignments=${batch1Path}`,
          '--input-port',
          `alignments=${batch2Path}`,
          '--output-port',
          `alignments=${cliBam}`,
          '--output-port',
          `index=${cliBai}`,
          '--receipt',
          cliReceipt,
        ]);
        const cliReceiptText = readFileSync(cliReceipt, 'utf8');
        assert.equal(resSink.receiptJson, cliReceiptText);
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    }
  });
});

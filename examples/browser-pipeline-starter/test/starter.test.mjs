import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  buildRecipeReceipt,
  canonicalJson,
  compareReceiptVerification,
  sha256Hex,
} from '../../../packages/moonwater-wasm/dist/index.js';
import {
  PIPELINE_RECIPE,
  formatPredictionSummary,
  runMethylationClassifierPipeline,
  wasmAssetPathForTool,
} from '../src/pipeline.mjs';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const assetsDir = join(repoRoot, 'web/public/catalog/assets');
const recipesDir = join(repoRoot, 'recipes');

function readAsset(relPath) {
  const buf = readFileSync(join(assetsDir, relPath));
  return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
}

function loadLocalSealedWasm(toolId, version) {
  const relPath = wasmAssetPathForTool(toolId, version, '').replace(/^\/+/, '');
  return readAsset(relPath);
}

describe('examples/browser-pipeline-starter (@moonwater/wasm)', () => {
  it('keeps PIPELINE_RECIPE byte-for-byte identical to recipes/nanopore-methylation-to-mlp-infer.json', () => {
    const repoRecipe = JSON.parse(
      readFileSync(join(recipesDir, 'nanopore-methylation-to-mlp-infer.json'), 'utf8'),
    );
    assert.equal(canonicalJson(PIPELINE_RECIPE), canonicalJson(repoRecipe));
    assert.equal(PIPELINE_RECIPE.scientificValidation, 'not-provided');
  });

  it('runs the 5-step Nanopore methylation -> MLP pipeline on Blob inputs, streams 4 steps, and verifies ADR-0008 receipt', async () => {
    const alignments = readAsset('moonwater.bam-mod-pileup/0.1.0/sample-mods-5mc-5hmc.bam');
    const probes = readAsset('moonwater.bed-slop/0.1.0/intervals-unstranded.bed');
    const genome = readAsset('moonwater.bed-slop/0.1.0/genome-unstranded.chrom.sizes');
    const model = readAsset('moonwater.mlp-infer/0.1.0/demo-mlp.safetensors');

    const progressEvents = [];
    const run64 = await runMethylationClassifierPipeline({
      alignments: new Blob([alignments]),
      probes: new Blob([probes]),
      genome: new Blob([genome]),
      model: new Blob([model]),
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 64,
      onProgress: (ev) => progressEvents.push(ev),
    });

    const run4096 = await runMethylationClassifierPipeline({
      alignments: new Blob([alignments]),
      probes: new Blob([probes]),
      genome: new Blob([genome]),
      model: new Blob([model]),
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 4096,
    });

    // DAG topology and 4-of-5 moonwater-stream-v1 execution
    assert.equal(run64.topology, 'dag');
    assert.deepEqual(run64.sinkStepIds, ['infer_mlp']);
    assert.equal(run64.stepResults.length, 5);
    assert.equal(run64.streamingSteps.length, 4);
    assert.deepEqual(
      run64.streamingSteps.map((s) => s.stepId).sort(),
      ['infer_mlp', 'map_probes', 'pileup', 'sample_probes'],
    );
    assert.ok(progressEvents.length > 0);

    // Valid predictions with embedded modelSha256 and sampleCount: 1
    const expectedModelSha = sha256Hex(model);
    assert.equal(run64.predictions.modelSha256, expectedModelSha);
    assert.equal(run64.predictions.sampleCount, 1);
    assert.equal(run64.predictions.predictions.length, 1);

    // Chart-library-agnostic summary formatting
    const summary = formatPredictionSummary(run64.predictions);
    assert.equal(summary.modelSha256, expectedModelSha);
    assert.equal(summary.sampleCount, 1);
    assert.equal(summary.scientificValidation, 'not-provided');
    assert.equal(summary.rows.length, 1);
    assert.equal(summary.rows[0].sampleId, 'nanopore_sample_1');
    assert.ok(summary.classLabels.includes(summary.rows[0].predictedLabel));
    assert.equal(typeof summary.rows[0].topProbability, 'string');
    assert.deepEqual(Object.keys(summary.rows[0].probabilities), summary.classLabels);

    // Chunk-size invariance (Constitution Article 5): 64 B vs 4096 B yield identical output & receipts
    assert.deepEqual(run64.predictions, run4096.predictions);
    assert.deepEqual(run64.outputDigest, run4096.outputDigest);
    assert.equal(run64.receiptJson, run4096.receiptJson);

    // ADR-0008 recipe receipt verification (exact canonical build + compareReceiptVerification)
    assert.equal(run64.receipt.kind, 'recipe');
    assert.equal(run64.receipt.schemaVersion, '1');
    assert.deepEqual(Object.keys(run64.receipt.inputs).sort(), [
      'alignments',
      'genome',
      'model',
      'probes',
    ]);

    const expectedRecipeSha = sha256Hex(new TextEncoder().encode(canonicalJson(PIPELINE_RECIPE)));
    assert.equal(run64.receipt.recipe.sha256, expectedRecipeSha);
    const expectedReceiptJson = buildRecipeReceipt({
      recipe: {
        id: PIPELINE_RECIPE.ref.id,
        version: PIPELINE_RECIPE.ref.version,
        sha256: expectedRecipeSha,
      },
      decompress: null,
      inputs: {
        alignments: { bytes: alignments.byteLength, sha256: sha256Hex(alignments) },
        genome: { bytes: genome.byteLength, sha256: sha256Hex(genome) },
        model: { bytes: model.byteLength, sha256: expectedModelSha },
        probes: { bytes: probes.byteLength, sha256: sha256Hex(probes) },
      },
      output: run64.outputDigest,
    });
    assert.equal(run64.receiptJson, expectedReceiptJson);

    const verification = compareReceiptVerification(
      run64.receipt,
      run64.inputDigests,
      run64.outputDigest,
      run64.outputDigest,
      { decompress: null },
    );
    assert.equal(verification.verified, true);
    assert.equal(verification.inputMatch, true);
    assert.equal(verification.recomputedMatch, true);
    assert.equal(verification.outputMatch, true);
    assert.deepEqual(verification.mismatches, []);
  });

  it('maps real BAM 5mC+5hmC pileup calls onto BED4 CpG probes and formats multi-sample predictions', async () => {
    const alignments = readAsset('moonwater.bam-mod-pileup/0.1.0/sample-mods-5mc-5hmc.bam');
    const genome = readAsset('moonwater.bed-slop/0.1.0/genome-unstranded.chrom.sizes');
    const model = readAsset('moonwater.mlp-infer/0.1.0/demo-mlp.safetensors');
    const cpgProbesBed4 = new TextEncoder().encode(
      [
        'chr1\t10\t12\tcg000001',
        'chr1\t20\t22\tcg000002',
        'chr2\t5\t7\tcg000003',
        'chr2\t80\t82\tcg_uncovered',
        '',
      ].join('\n'),
    );

    const result = await runMethylationClassifierPipeline({
      alignments: new Blob([alignments]),
      probes: new Blob([cpgProbesBed4]),
      genome: new Blob([genome]),
      model: new Blob([model]),
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 128,
    });

    assert.equal(result.streamingSteps.length, 4);
    assert.equal(result.predictions.sampleCount, 1);
    assert.equal(result.predictions.modelSha256, sha256Hex(model));
    assert.equal(result.summary.rows[0].sampleId, 'nanopore_sample_1');

    // Multi-sample formatting check using sealed expected-tsv.json
    const multiSample = JSON.parse(
      new TextDecoder().decode(readAsset('moonwater.mlp-infer/0.1.0/expected-tsv.json')),
    );
    const formatted = formatPredictionSummary(multiSample);
    assert.equal(formatted.sampleCount, 3);
    assert.equal(formatted.rows.length, 3);
    assert.deepEqual(
      formatted.rows.map((r) => r.predictedLabel),
      ['class_alpha', 'class_beta', 'class_gamma'],
    );
    assert.equal(formatted.rows[0].topProbability, '0.944937');
  });
});

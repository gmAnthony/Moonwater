import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  canonicalJson,
  compareReceiptVerification,
  sha256Hex,
} from '../../../packages/moonwater-wasm/dist/index.js';
import {
  DEMO_INTRAOP_GENOME_SIZES,
  DEMO_INTRAOP_PROBES_BED,
  INTRAOP_METHYLATION_RECIPE,
  SOMATIC_PANEL_RECIPE,
  runBamPhiRedaction,
  runIntraoperativeMethylationTicks,
  runSomaticPanelPreflight,
  summarizePreflightGate,
  wasmAssetPathForTool,
} from '../src/oncology.mjs';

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

describe('examples/oncology-preflight-portal (@moonwater/wasm)', () => {
  it('keeps embedded oncology recipes byte-for-byte identical to repo recipes/*.json', () => {
    const somaticRepo = JSON.parse(
      readFileSync(join(recipesDir, 'somatic-panel-tumor-normal-qc.json'), 'utf8'),
    );
    const intraopRepo = JSON.parse(
      readFileSync(join(recipesDir, 'nanopore-intraoperative-methylation-step.json'), 'utf8'),
    );
    assert.equal(canonicalJson(SOMATIC_PANEL_RECIPE), canonicalJson(somaticRepo));
    assert.equal(canonicalJson(INTRAOP_METHYLATION_RECIPE), canonicalJson(intraopRepo));
    assert.equal(SOMATIC_PANEL_RECIPE.scientificValidation, 'not-provided');
    assert.equal(INTRAOP_METHYLATION_RECIPE.scientificValidation, 'not-provided');
  });

  it('runs the somatic panel & Tumor-Normal pre-flight gate with chunk-size invariance and ADR-0008 receipt', async () => {
    const tumorBam = readAsset('moonwater.bam-allele-counts/1.0.0/sample-default.bam');
    const normalBam = readAsset('moonwater.bam-allele-counts/1.0.0/sample-default.bam');
    const panelTargets = readAsset('moonwater.bam-depth/1.0.0/targets-default.bed');
    const fingerprintSites = readAsset('moonwater.bam-allele-counts/1.0.0/sites-default.vcf');

    const run64 = await runSomaticPanelPreflight({
      tumorAlignments: new Blob([tumorBam]),
      normalAlignments: new Blob([normalBam]),
      panelTargets: new Blob([panelTargets]),
      fingerprintSites: new Blob([fingerprintSites]),
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 64,
    });

    const run4096 = await runSomaticPanelPreflight({
      tumorAlignments: new Blob([tumorBam]),
      normalAlignments: new Blob([normalBam]),
      panelTargets: new Blob([panelTargets]),
      fingerprintSites: new Blob([fingerprintSites]),
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 4096,
    });

    assert.equal(run64.stepResults.length, 4);
    assert.equal(run64.streamingSteps.length, 4);
    assert.equal(run64.scientificValidation, 'not-provided');
    assert.equal(run64.regionSlice, null);
    assert.ok(typeof run64.panelDepth.dropoutTargetCount === 'number');
    assert.ok(typeof run64.identityCheck.verdict === 'string');

    // Chunk-size invariance (Constitution Article 5)
    assert.deepEqual(run64.panelDepth, run4096.panelDepth);
    assert.deepEqual(run64.identityCheck, run4096.identityCheck);
    assert.equal(run64.receiptJson, run4096.receiptJson);

    // ADR-0008 receipt verification
    const verification = compareReceiptVerification(
      run64.receipt,
      run64.inputDigests,
      run64.outputDigest,
      run64.outputDigest,
      { decompress: null },
    );
    assert.equal(verification.verified, true);
    assert.deepEqual(verification.mismatches, []);
  });

  it('supports optional .bai File.slice() region pre-slicing on the Tumor BAM', async () => {
    const tumorBam = readAsset('moonwater.bam-allele-counts/1.0.0/sample-default.bam');
    const normalBam = readAsset('moonwater.bam-allele-counts/1.0.0/sample-default.bam');
    const panelTargets = readAsset('moonwater.bam-depth/1.0.0/targets-default.bed');
    const fingerprintSites = readAsset('moonwater.bam-allele-counts/1.0.0/sites-default.vcf');

    // Generate a real .bai index with samtools if available on PATH.
    let baiBytes = null;
    const tmpDir = mkdtempSync(join(tmpdir(), 'mw-onc-bai-'));
    try {
      const bamPath = join(tmpDir, 'tumor.bam');
      writeFileSync(bamPath, tumorBam);
      try {
        execFileSync('samtools', ['index', bamPath], { stdio: 'ignore' });
        const buf = readFileSync(`${bamPath}.bai`);
        baiBytes = new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
      } catch {
        // samtools not installed in minimal environments; skip live .bai generation cleanly.
      }
    } finally {
      rmSync(tmpDir, { recursive: true, force: true });
    }

    if (!baiBytes) return;

    const slicedRun = await runSomaticPanelPreflight({
      tumorAlignments: new Blob([tumorBam]),
      normalAlignments: new Blob([normalBam]),
      panelTargets: new Blob([panelTargets]),
      fingerprintSites: new Blob([fingerprintSites]),
      tumorIndexBytes: baiBytes,
      region: 'chr1:100-200',
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 1024,
    });

    assert.ok(slicedRun.regionSlice !== null);
    assert.equal(slicedRun.regionSlice.region, 'chr1:100-200');
    assert.equal(slicedRun.regionSlice.indexFormat, 'BAI');
    assert.ok(slicedRun.regionSlice.bytesReadFromBlob > 0);
    assert.ok(slicedRun.regionSlice.bytesReadFromBlob <= tumorBam.byteLength);
    assert.equal(slicedRun.receipt.kind, 'recipe');
  });

  it('flags sample swaps, low on-target %, exon drop-outs, and FFPE strand bias in summarizePreflightGate', () => {
    const blocked = summarizePreflightGate(
      {
        onTargetReadFraction: '0.030000',
        eligibleMappedReads: 100,
        onTargetReads: 3,
        dropoutDepth: 100,
        dropoutTargetCount: 1,
        dropoutTargets: [{ chrom: 'chr7', start: 55249000, end: 55249100, meanDepth: '15.000000' }],
      },
      {
        sites: [
          {
            chrom: 'chr17',
            pos: 7674220,
            ref: 'C',
            alt: 'T',
            altCount: 8,
            altForward: 8,
            altReverse: 0,
            altForwardFraction: '1.000000',
          },
        ],
      },
      { verdict: 'swapped_or_unrelated', informativeSites: 30, oppositeHomSites: 9 },
    );

    assert.equal(blocked.status, 'BLOCK_UPLOAD');
    assert.equal(blocked.dropoutTargetCount, 1);
    assert.equal(blocked.strandBiasedSites.length, 1);
    assert.ok(blocked.findings.some((f) => /swap/i.test(f)));
    assert.ok(blocked.findings.some((f) => /on-target/i.test(f)));
    assert.ok(blocked.findings.some((f) => /FFPE/i.test(f)));
  });

  it('redacts local clinical BAM PHI via moonwater.bam-redact@0.1.0 with verified ADR-0008 receipt', async () => {
    const phiBam = readAsset('moonwater.bam-redact/0.1.0/sample-phi-full.bam');
    const redacted = await runBamPhiRedaction({
      alignments: new Blob([phiBam]),
      seed: 42,
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 128,
    });

    assert.equal(redacted.scientificValidation, 'not-provided');
    assert.ok(redacted.redactedBytes.byteLength > 28);
    // BGZF magic bytes (0x1f 0x8b)
    assert.equal(redacted.redactedBytes[0], 0x1f);
    assert.equal(redacted.redactedBytes[1], 0x8b);
    assert.equal(redacted.streamed, true);
    assert.ok(redacted.receipt !== null);

    const verification = compareReceiptVerification(
      redacted.receipt,
      redacted.inputDigests,
      redacted.outputDigest,
      redacted.outputDigest,
      { decompress: null },
    );
    assert.equal(verification.verified, true);
  });

  it('runs a multi-tick intraoperative Nanopore methylation loop accumulating via mod-pileup-merge', async () => {
    const batchBam = readAsset('moonwater.bam-mod-pileup/1.0.0/sample-mods-5mc-5hmc.bam');
    const priorBed = readAsset('moonwater.mod-pileup-merge/0.1.0/batch-1.bed');
    const modelBytes = readAsset('moonwater.mlp-infer/0.1.0/demo-mlp.safetensors');
    const probesBytes = new TextEncoder().encode(DEMO_INTRAOP_PROBES_BED);
    const genomeBytes = new TextEncoder().encode(DEMO_INTRAOP_GENOME_SIZES);

    const observedTicks = [];
    const loop = await runIntraoperativeMethylationTicks({
      batches: [
        { label: '5m batch', alignments: new Blob([batchBam]) },
        { label: '15m batch', alignments: new Blob([batchBam]) },
      ],
      initialPriorPileup: new Blob([priorBed]),
      probes: new Blob([probesBytes]),
      genome: new Blob([genomeBytes]),
      model: new Blob([modelBytes]),
      loadWasm: loadLocalSealedWasm,
      chunkBytes: 256,
      onTickComplete: (tick) => observedTicks.push(tick),
    });

    assert.equal(loop.scientificValidation, 'not-provided');
    assert.equal(loop.ticks.length, 2);
    assert.equal(observedTicks.length, 2);
    assert.equal(loop.ticks[0].modelSha256, sha256Hex(modelBytes));
    assert.equal(loop.ticks[1].modelSha256, sha256Hex(modelBytes));
    assert.equal(loop.ticks[0].streamingStepCount, 4);
    assert.ok(loop.ticks[0].coveredFeatureCount >= 1);
    assert.equal(typeof loop.ticks[0].abstained, 'boolean');

    // Verify ADR-0008 recipe receipt on the final tick
    const finalTick = loop.ticks[1];
    const verification = compareReceiptVerification(
      finalTick.receipt,
      finalTick.inputDigests,
      finalTick.outputDigest,
      finalTick.outputDigest,
      { decompress: null },
    );
    assert.equal(verification.verified, true);
  });
});

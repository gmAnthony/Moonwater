import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';

const seqStatsWasmPath = fileURLToPath(
  new URL('../public/catalog/assets/moonwater.seq-stats/1.0.0/moonwater_seq_stats_wasm.wasm', import.meta.url),
);

test('runs moonwater.mlp-infer (TSV, bed_values, F64 BatchNorm, fail-closed errors, streaming badge, and ADR-0008 receipt) in Chrome', async ({ page }) => {
  await page.goto('/tools/moonwater.mlp-infer/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { name: 'Frozen-model MLP inference' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: TSV multi-sample inference on synthetic 2-layer F32 MLP
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText('port features');
  await expect(observed).toContainText('"modelSha256"');
  await expect(observed).toContainText('"sampleCount":3');

  // Verify ADR-0008 provenance receipt binds model + features ports and verifies locally.
  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const download = await downloadPromise;
  const receiptPath = await download.path();
  expect(receiptPath).not.toBeNull();
  const rawReceipt = readFileSync(receiptPath!, 'utf8');
  const receipt = JSON.parse(rawReceipt) as {
    tool: { id: string; version: string };
    inputs: Record<string, { bytes: number; sha256: string }>;
    output: { bytes: number; sha256: string };
  };
  expect(receipt.tool).toEqual({ id: 'moonwater.mlp-infer', version: '1.0.0' });
  expect(receipt.inputs.model?.sha256).toMatch(/^[a-f0-9]{64}$/);
  expect(receipt.inputs.features?.sha256).toMatch(/^[a-f0-9]{64}$/);

  // 2. BED4+ genomic probe vector inference (format=bed_values)
  await page.locator('#example-select').selectOption('ex-mlp-infer-bed-values');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"sampleCount":1');

  // 3. F64 BatchNorm + ReLU + Linear with sigmoid probabilities
  await page.locator('#example-select').selectOption('ex-mlp-infer-bn-f64');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"outputActivation":"sigmoid"');

  // 4. Fail-closed malformed safetensors binary
  await page.locator('#example-select').selectOption('ex-mlp-infer-malformed-safetensors');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error/);

  // 5. Fail-closed NaN feature value
  await page.locator('#example-select').selectOption('ex-mlp-infer-nan-feature');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error/);
});

test('runs the 13th curated recipe moonwater.nanopore-methylation-to-mlp-infer end-to-end in Chrome with streaming badges and ADR-0008 receipt', async ({ page }) => {
  await page.goto('/recipes/moonwater.nanopore-methylation-to-mlp-infer/versions/1.0.0');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });

  // 4 of 5 steps stream via moonwater-stream-v1: pileup, map_probes, sample_probes, infer_mlp
  const streamingStatus = page.getByTestId('recipe-streaming-status');
  await expect(streamingStatus).toBeVisible();
  await expect(streamingStatus).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(streamingStatus).toContainText('4 steps streamed');

  const finalOutputText = (await page.getByLabel('Recipe final output').textContent()) ?? '';
  const predictions = JSON.parse(finalOutputText) as {
    modelSha256: string;
    sampleCount: number;
    predictions: Array<{ sampleId: string; predictedIndex: number }>;
  };
  expect(predictions.modelSha256).toMatch(/^[a-f0-9]{64}$/);
  expect(predictions.sampleCount).toBe(1);
  expect(predictions.predictions).toHaveLength(1);

  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const download = await downloadPromise;
  const receiptPath = await download.path();
  const receipt = JSON.parse(readFileSync(receiptPath!, 'utf8')) as {
    kind: string;
    inputs: Record<string, { bytes: number; sha256: string }>;
  };
  expect(receipt.kind).toBe('recipe');
  expect(Object.keys(receipt.inputs).sort()).toEqual(['alignments', 'genome', 'model', 'probes']);
});

test('Visual Recipe Composer BYO-WASM (Option 2A): rejects host-importing WASM fail-closed, runs zero-import BYO WASM locally, and emits unverified custom run report', async ({ page }) => {
  await page.goto('/recipes/composer');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

  // 1. Fail-closed rejection of a valid WASM binary declaring a host import (env.log)
  const hostImportingWasm = Buffer.from([
    0x00, 0x61, 0x73, 0x6d, // \0asm
    0x01, 0x00, 0x00, 0x00, // version 1
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // type section: () -> ()
    0x02, 0x0b, 0x01, // import section: 1 import
    0x03, 0x65, 0x6e, 0x76, // "env"
    0x03, 0x6c, 0x6f, 0x67, // "log"
    0x00, 0x00, // func import, type 0
  ]);

  await page.getByTestId('composer-byo-wasm-file-input').setInputFiles({
    name: 'evil-imports.wasm',
    mimeType: 'application/wasm',
    buffer: hostImportingWasm,
  });
  await expect(page.getByText(/requires 1 host import\(s\) \(env\.log\)/i)).toBeVisible();

  // 2. Load a real zero-import moonwater-stream-v1 WASM binary as a custom BYO-WASM step
  await page.getByTestId('composer-byo-wasm-file-input').setInputFiles(seqStatsWasmPath);
  await expect(page.getByText('User-supplied WASM · unverified').first()).toBeVisible();
  await expect(page.getByText(/0 host imports/i).first()).toBeVisible();

  // Configure valid JSON for seq-stats (format=fasta) in NodeInspector
  const configBox = page.getByLabel(/Step .* config JSON/);
  await configBox.fill('{"format":"fasta"}');

  // Wire an external Input Port into moonwater_seq_stats_wasm.sequences so the DAG is compatible
  await page.getByRole('button', { name: 'Add input port' }).click();
  await page.getByLabel('Edge source port').selectOption({ index: 0 });
  await page.getByLabel('Edge target port').selectOption({ label: 'moonwater_seq_stats_wasm.sequences (BYO bytes)' });
  await page.getByRole('button', { name: 'Connect edge' }).click();

  // Switch to the Run tab / panel and run the composed BYO-WASM recipe locally in Chrome
  await page.getByRole('tab', { name: /Run/i }).click();
  await expect(page.getByText(/Run composed recipe locally in browser WASM/i)).toBeVisible();
  await expect(page.getByText('User-supplied WASM · unverified').first()).toBeVisible();

  const inputArea = page.getByLabel(/Composer input/i).first();
  await inputArea.fill('>contig1\nACGTACGT\n>contig2\nGGGG\n');

  await page.getByRole('button', { name: 'Run composed recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download custom run report (.json)' })).toBeVisible({ timeout: 30_000 });

  // Catalog ADR-0008 CLI receipt MUST be disabled for unverified BYO-WASM runs
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeDisabled();

  const outputText = (await page.getByLabel('Composer final output').textContent()) ?? '';
  const stats = JSON.parse(outputText) as { recordCount: number; totalBases: number; gcBases: number };
  expect(stats.recordCount).toBe(2);
  expect(stats.totalBases).toBe(12);
  expect(stats.gcBases).toBe(8);

  // Download and inspect the honest custom run report
  const reportDownloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download custom run report (.json)' }).click();
  const reportDownload = await reportDownloadPromise;
  const reportPath = await reportDownload.path();
  const report = JSON.parse(readFileSync(reportPath!, 'utf8')) as {
    provenance: string;
    unverifiedByCatalog: boolean;
    customArtifacts: Array<{ sha256: string; abi: string; source: string }>;
  };
  expect(report.provenance).toBe('browser-byo-wasm');
  expect(report.unverifiedByCatalog).toBe(true);
  expect(report.customArtifacts).toHaveLength(1);
  expect(report.customArtifacts[0].abi).toBe('moonwater-stream-v1');
  expect(report.customArtifacts[0].source).toBe('user-local');
  expect(report.customArtifacts[0].sha256).toMatch(/^[a-f0-9]{64}$/);
});

test('publishes ADR-0014 on the /about/decisions page', async ({ page }) => {
  await page.goto('/about/decisions');
  await expect(page.getByRole('heading', { name: 'Architecture decisions' })).toBeVisible();
  const adrLink = page.getByRole('link', { name: /ADR-0014/i });
  await expect(adrLink).toBeVisible();
  await adrLink.click();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await expect(page.getByText('ADR-0014').first()).toBeVisible();
  await expect(page.getByText(/moonwater\.mlp-infer/i).first()).toBeVisible();
});

test('publishes ADR-0015 on the /about/decisions page', async ({ page }) => {
  await page.goto('/about/decisions');
  await expect(page.getByRole('heading', { name: 'Architecture decisions' })).toBeVisible();
  const adrLink = page.getByRole('link', { name: /ADR-0015/i });
  await expect(adrLink).toBeVisible();
  await adrLink.click();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await expect(page.getByText('ADR-0015').first()).toBeVisible();
  await expect(page.getByText(/v1\.0\.0/i).first()).toBeVisible();
});

test('publishes ADR-0016 on the /about/decisions page', async ({ page }) => {
  await page.goto('/about/decisions');
  await expect(page.getByRole('heading', { name: 'Architecture decisions' })).toBeVisible();
  const adrLink = page.getByRole('link', { name: /ADR-0016/i });
  await expect(adrLink).toBeVisible();
  await adrLink.click();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await expect(page.getByText('ADR-0016').first()).toBeVisible();
  await expect(page.getByText(/WavePlan/i).first()).toBeVisible();
});

test('publishes the /about/agents guide and auto-generated /llms.txt machine-readable index', async ({ page, request }) => {
  await page.goto('/about/agents');
  await expect(page.getByRole('heading', { level: 1, name: 'For AI agents' })).toBeVisible();
  const llmsLink = page.locator('article').getByRole('link', { name: '/llms.txt' });
  await expect(llmsLink).toHaveAttribute('href', '/llms.txt');

  const response = await request.get('/llms.txt');
  expect(response.status()).toBe(200);
  const body = await response.text();
  expect(body).toContain('# Project Moonwater');
  expect(body).toContain('https://github.com/gmAnthony/Moonwater');
  expect(body).toContain('https://github.com/gmAnthony/Moonwater/releases');
  expect(body).toContain('https://www.npmjs.com/package/@moonwater/wasm');
  expect(body).toContain('https://pypi.org/project/moonwater/');
  expect(body).toContain('https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater');
  expect(body).toContain('https://github.com/gmAnthony/Moonwater/tree/main/examples/workflows');
  expect(body).toContain('validation/tier2b/run_conformance.py');
  expect(body).toContain('58 sealed microtools across 9 domains');
  expect(body).toContain('48 supporting `moonwater-stream-v1`/`v2`');
  expect(body).toContain('Maturity: 44 `released`, 14 `experimental`;');
  expect(body).toContain('moonwater.seq-stats@1.0.0');
  expect(body).toContain('moonwater.allele-concordance@1.0.0');
  expect(body).toContain('moonwater.bam-cat@1.0.0');
  expect(body).toContain('moonwater.bam-index@1.0.0');
  expect(body).toContain('moonwater.bam-chimeric@1.0.0');
  expect(body).toContain('moonwater.bam-redact@1.0.0');
  expect(body).toContain('moonwater.bam-filter@1.0.0');
  expect(body).toContain('moonwater.bcf-to-vcf@1.0.0');
  expect(body).toContain('moonwater.mod-pileup-merge@1.0.0');
  expect(body).toContain('moonwater.mlp-infer@1.0.0');
  expect(body).toContain('moonwater.vcf-to-bcf@1.0.0');
  expect(body).toContain('moonwater-stream-v1 [sampleA -> sampleB]');
  expect(body).toContain('moonwater-stream-v1 [genes -> alignments]');
  expect(body).toContain('moonwater-stream-v1 [model -> features]');
  expect(body).toContain('moonwater-stream-v1 [left -> right]');
  expect(body).toContain('moonwater-stream-v1 [r1 -> r2]');
  expect(body).toContain('moonwater.nanopore-intraoperative-methylation-step@1.0.0');
  expect(body).toContain('moonwater.nanopore-methylation-to-mlp-infer@1.0.0');
  expect(body).toContain('moonwater.rna-chimeric-fusion-candidates@1.0.0');
  expect(body).toContain('moonwater.somatic-panel-tumor-normal-qc@1.0.0');
  expect(body).toContain('moonwater.bam-cat-and-index@1.0.0');
});

test('runs moonwater.bam-redact, moonwater.bam-filter, moonwater.mod-pileup-merge, moonwater.bam-chimeric, and moonwater.allele-concordance live in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bam-redact/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { level: 1, name: 'BAM PHI redactor' })).toBeVisible();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/, { timeout: 20_000 });

  await page.goto('/tools/moonwater.bam-filter/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { level: 1, name: 'BAM alignment & tag filter' })).toBeVisible();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/, { timeout: 20_000 });

  await page.goto('/tools/moonwater.mod-pileup-merge/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { level: 1, name: 'Modification pileup monoid merge' })).toBeVisible();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/, { timeout: 20_000 });

  await page.goto('/tools/moonwater.bam-chimeric/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { level: 1, name: 'BAM chimeric & gene-fusion breakpoint extractor' })).toBeVisible();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/, { timeout: 20_000 });

  await page.goto('/tools/moonwater.allele-concordance/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { level: 1, name: 'Tumor-Normal allele concordance' })).toBeVisible();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/, { timeout: 20_000 });
});

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';

test('runs moonwater.bed-map mean, threshold_call + dropEmpty, and chrom_naming_mismatch in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-map/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BED interval map' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: exact mean methylation per probe window
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr2\t100\t150\tcg000001\t100\t+\t0.500000');
  await expect(observed).toContainText('chr1\t100\t150\tcg000003\t300\t+\t.');
  await expect(observed).toContainText('chr1\t200\t250\tcg000004\t400\t+\t0.333333');

  // 2. threshold_call with dropEmpty=true
  await page.locator('#example-select').selectOption({
    label: 'Exact binary threshold call >= 0.5 dropping uncovered probes (operation=threshold_call, dropEmpty=true)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr2\t100\t150\tcg000001\t100\t+\t1');
  await expect(observed).toContainText('chr1\t200\t250\tcg000004\t400\t+\t0');
  await expect(observed).not.toContainText('cg000003');

  // 3. Fail-closed chrom_naming_mismatch
  await page.locator('#example-select').selectOption({
    label: 'Contig-naming mismatch 1/MT vs chr1/chrM (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);
});

test('runs moonwater.bed-sample input order, shuffled order, and insufficient_records guardrail in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-sample/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BED reservoir sampler' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: original input order
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toHaveText(
    'chr2\t6200\t6450\tNEUTRAL\tP005\nchr7\t9800\t10050\tHOMDEL\tP007\nchr17\t7572000\t7572250\tLOSS\tP008\nchr17\t7579000\t7579250\tNEUTRAL\tP009\n',
  );

  // 2. Deterministic shuffled order
  await page.locator('#example-select').selectOption({
    label: 'Sample 4 BED5 probes in deterministic shuffled order (seed=42)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toHaveText(
    'chr7\t9800\t10050\tHOMDEL\tP007\nchr17\t7579000\t7579250\tNEUTRAL\tP009\nchr17\t7572000\t7572250\tLOSS\tP008\nchr2\t6200\t6450\tNEUTRAL\tP005\n',
  );

  // 3. Fail-closed insufficient_records
  await page.locator('#example-select').selectOption({
    label: 'Reject input with fewer than sampleSize=20 records (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/insufficient_records/);
});

test('runs moonwater.bam-mod-pileup 5mC, 5mC+5hmC, and bad-mm.bam fail-closed examples in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bam-mod-pileup/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BAM base-modification pileup' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: 5mC pileup
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t10\t11\t1.000000\t2\t2\t0\t+');
  await expect(observed).toContainText('chr1\t14\t15\t0.000000\t1\t0\t1\t+');
  await expect(observed).toContainText('chr1\t25\t26\t0.500000\t2\t1\t1\t-');

  // 2. Combined 5mC + 5hmC pileup
  await page.locator('#example-select').selectOption({
    label: 'Combined 5mC + 5hmC pileup summing ML probabilities per read/position (modCodes=["m","h"])',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t14\t15\t1.000000\t1\t1\t0\t+');
  await expect(observed).toContainText('chr1\t24\t25\t1.000000\t1\t1\t0\t+');
  await expect(observed).toContainText('chr1\t25\t26\t1.000000\t2\t2\t0\t-');

  // 3. Fail-closed bad-mm.bam
  await page.locator('#example-select').selectOption({
    label: 'Malformed MM/ML length mismatch (rejected fail-closed with PHI-safe error)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_mod_tag/);
});

test('runs moonwater.bam-depth default, countDeletions=true, and chrom_naming_mismatch in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bam-depth/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BAM per-base target coverage depth' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: countDeletions=false
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"bgzfEofPresent":true');
  await expect(observed).toContainText('"meanDepth":"2.780488"');
  await expect(observed).toContainText('"totalBaseDepth":114');
  await expect(observed).toContainText('"totalTargetBases":41');

  // 2. countDeletions=true (matching samtools depth -J)
  await page.locator('#example-select').selectOption({
    label: 'Multi-exon BED4 depth counting CIGAR D deletions (countDeletions=true)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"meanDepth":"2.829268"');
  await expect(observed).toContainText('"totalBaseDepth":116');
  await expect(observed).toContainText('"meanDepth":"4.200000"');

  // 3. Fail-closed chrom_naming_mismatch
  await page.locator('#example-select').selectOption({
    label: 'UCSC chr1/chrM BAM vs Ensembl 1/MT BED targets (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);
});

test('imports v0.6.0 showcase recipes into Visual Composer and verifies Compatible DAG + multi-port CLI', async ({ page }) => {
  const nanoporeRecipeJson = readFileSync(
    fileURLToPath(new URL('../../recipes/nanopore-methylation-probe-prep.json', import.meta.url)),
    'utf8',
  );
  const clinicalBamVcfRecipeJson = readFileSync(
    fileURLToPath(new URL('../../recipes/clinical-panel-bam-vcf-qc.json', import.meta.url)),
    'utf8',
  );

  await page.goto('/recipes/composer');
  await expect(page.getByRole('heading', { name: 'Visual Recipe Composer' })).toBeVisible();

  const validationStrip = page.getByTestId('composer-validation-strip');

  // 1. Import nanopore-methylation-probe-prep.json (3 input ports, 4 steps, single sink).
  await page.getByRole('tab', { name: 'Import JSON' }).click();
  await page.getByLabel('Import recipe JSON text').fill(nanoporeRecipeJson);
  await page.getByRole('button', { name: 'Load onto canvas' }).click();

  await expect(page.getByTestId('composer-input-node-alignments')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-probes')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-genome')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-pileup')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-expand_probes')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-map_probes')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-sample_probes')).toBeVisible();

  await expect(validationStrip).toContainText('Compatible');
  await expect(validationStrip).toContainText('topology: dag');
  await expect(validationStrip).toContainText('scientificValidation: not-provided');
  await expect(page.getByTestId('composer-validation-ok')).toBeVisible();

  await page.getByRole('tab', { name: 'Export JSON & CLI' }).click();
  const cliCommand = page.getByLabel('Exported CLI command');
  await expect(cliCommand).toContainText('moonwater run-recipe nanopore-methylation-probe-prep.json');
  await expect(cliCommand).toContainText('--input-port alignments=');
  await expect(cliCommand).toContainText('--input-port probes=');
  await expect(cliCommand).toContainText('--input-port genome=');
  await expect(cliCommand).toContainText('--receipt receipt.json');

  // 2. Import clinical-panel-bam-vcf-qc.json (4 input ports, 6 steps, dual JSON sinks).
  await page.getByRole('tab', { name: 'Import JSON' }).click();
  await page.getByLabel('Import recipe JSON text').fill(clinicalBamVcfRecipeJson);
  await page.getByRole('button', { name: 'Load onto canvas' }).click();

  await expect(page.getByTestId('composer-input-node-alignments')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-panel')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-variants')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-reference')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-merge_panel')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-panel_depth')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-norm_vcf')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-filter_vcf')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-intersect')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-variant_qc')).toBeVisible();

  await expect(validationStrip).toContainText('Compatible');
  await expect(validationStrip).toContainText('topology: dag');
  await expect(validationStrip).toContainText('scientificValidation: not-provided');
  await expect(page.getByTestId('composer-validation-ok')).toBeVisible();

  await page.getByRole('tab', { name: 'Export JSON & CLI' }).click();
  await expect(cliCommand).toContainText('moonwater run-recipe clinical-panel-bam-vcf-qc.json');
  await expect(cliCommand).toContainText('--input-port alignments=');
  await expect(cliCommand).toContainText('--input-port panel=');
  await expect(cliCommand).toContainText('--input-port variants=');
  await expect(cliCommand).toContainText('--input-port reference=');
  await expect(cliCommand).toContainText('--receipt receipt.json');
});

import { expect, test } from '@playwright/test';

test('runs moonwater.vcf-concordance (moonwater-abi-v2) live in Chrome WASM on exact_allele, passOnly, and fail-closed chrom_naming_mismatch', async ({ page }) => {
  await page.goto('/tools/moonwater.vcf-concordance/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'VCF variant concordance' })).toBeVisible();

  // 1. Default example: exact_allele + genotype concordance
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('"truePositives":5');
  await expect(observed).toContainText('"falsePositives":2');
  await expect(observed).toContainText('"falseNegatives":2');
  await expect(observed).toContainText('"precision":0.714286');
  await expect(observed).toContainText('"recall":0.714286');
  await expect(observed).toContainText('"f1":0.714286');
  await expect(observed).toContainText('"concordanceRate":0.500000');

  // 2. PASS-only filtering (passOnly=true) excludes LowQual variants cleanly
  await page.locator('#example-select').selectOption('ex-vcf-concordance-pass-only');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"truePositives":4');
  await expect(observed).toContainText('"falsePositives":1');
  await expect(observed).toContainText('"falseNegatives":2');
  await expect(observed).toContainText('"precision":0.800000');
  await expect(observed).toContainText('"recall":0.666667');
  await expect(observed).toContainText('"f1":0.727273');

  // 3. Silent chromosome naming mismatch (chr1 vs 1) fails closed with chrom_naming_mismatch
  await page.locator('#example-select').selectOption('ex-vcf-concordance-chrom-mismatch');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);

  // 4. Missing sample on sites-only query fails closed with missing_sample
  await page.locator('#example-select').selectOption('ex-vcf-concordance-missing-sample');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/missing_sample/);
});

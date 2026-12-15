import { expect, test } from '@playwright/test';

test('tools catalog replaces Demo column with Verification badges linking to tool validation tab', async ({ page }) => {
  await page.goto('/tools');

  const table = page.getByRole('table');
  await expect(table.getByRole('columnheader', { name: 'Verification' })).toBeVisible();
  await expect(table.getByRole('columnheader', { name: 'Demo' })).toHaveCount(0);
  await expect(table.getByText('Runnable WASM')).toHaveCount(0);

  // moonwater.vcf-normalize shows Lean 4 + Diff + Fuzz badges and clicking routes to ?tab=validation
  const vcfNormRow = table.locator('tr', { hasText: 'moonwater.vcf-normalize' });
  await expect(vcfNormRow).toBeVisible();
  await expect(vcfNormRow.getByText('Lean 4')).toBeVisible();
  await expect(vcfNormRow.getByText('Diff + Fuzz')).toBeVisible();

  await vcfNormRow.getByRole('link', { name: 'Diff + Fuzz' }).click();
  await expect(page).toHaveURL(/\/tools\/moonwater\.vcf-normalize\/versions\/1\.0\.0\?tab=validation/);
  await expect(page.getByTestId('tool-verification-profile')).toBeVisible();
});

test('validation hub shows 4-layer verification stack, standards traceability matrix, and Lab IQ/OQ command', async ({ page }) => {
  await page.goto('/about/validation');

  await expect(page.getByRole('heading', { level: 1, name: 'Validation & Standards' })).toBeVisible();
  await expect(page.getByText('Benchmarked ≠ Component-Verified ≠ Clinically Validated')).toBeVisible();

  const layers = page.getByTestId('validation-layers');
  await expect(layers).toBeVisible();
  await expect(layers).toContainText('Layer 1 · Specifications');
  await expect(layers).toContainText('Layer 2a · Proofs & Crypto');
  await expect(layers).toContainText('Layer 2b · Empirical & IQ/OQ');
  await expect(layers).toContainText('Layer 3 · Clinical & Biological PQ');
  await expect(layers).toContainText('NIST FIPS 180-4');

  const matrix = page.getByTestId('standards-traceability-table');
  await expect(matrix).toBeVisible();
  await expect(matrix).toContainText('GA4GH');
  await expect(matrix).toContainText('FIPS 180-4 & SHAVS §6.4');
  await expect(matrix).toContainText('AMP / CAP');
  await expect(matrix).toContainText('Genome in a Bottle');
  await expect(matrix).toContainText('Lab-owned (Tier 3)');

  await expect(
    page.locator('pre').filter({ hasText: 'validation/tier2b/run_conformance.py --report-md moonwater-iq-oq.md' }),
  ).toBeVisible();
  await expect(page.locator('a[href*="github.com/gmAnthony/Moonwater"]')).toHaveCount(0);
});

test('tool page balances component-verified summary with clinical boundary and shows verification profile', async ({ page }) => {
  await page.goto('/tools/moonwater.bam-depth');

  const banner = page.getByTestId('tool-status-banner');
  await expect(banner).toBeVisible();
  await expect(banner).toContainText('Not scientifically validated.');
  await expect(banner).toContainText('Component-verified:');
  await expect(banner).toContainText('GA4GH SAMv1 §4.2 (BAM)');
  await expect(banner).toContainText('samtools depth 1.19.2');

  await banner.getByRole('button', { name: 'View verification details' }).click();
  await expect(page).toHaveURL(/tab=validation/);

  const profile = page.getByTestId('tool-verification-profile');
  await expect(profile).toBeVisible();
  await expect(profile).toContainText('GA4GH SAMv1 §4.2 (BAM)');
  await expect(profile).toContainText('Diff + Fuzzed');
  await expect(profile).toContainText('1 B–64 KiB verified');
  await expect(profile).toContainText('NIST FIPS 180-4');
  await expect(profile).toContainText('Tier 3 clinical / biological validation');
  await expect(profile).toContainText('Not provided');
  await expect(page.getByRole('heading', { name: 'Published Golden Evidence Records' })).toBeVisible();
});

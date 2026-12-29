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

  await expect(page.getByRole('heading', { level: 1, name: 'Validation and standards' })).toBeVisible();
  await expect(page.getByText('Benchmarked ≠ component-verified ≠ clinically validated')).toBeVisible();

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

  const artifacts = page.getByTestId('auditable-artifacts-links');
  await expect(artifacts).toBeVisible();
  await expect(artifacts.locator('a[href="https://github.com/gmAnthony/Moonwater"]')).toBeVisible();
  await expect(artifacts.locator('a[href="https://github.com/gmAnthony/Moonwater/actions/workflows/ci.yml"]')).toBeVisible();
  await expect(artifacts.locator('a[href="https://github.com/gmAnthony/Moonwater/blob/main/validation/tier2b/run_conformance.py"]')).toBeVisible();
  await expect(artifacts.locator('a[href="https://github.com/gmAnthony/Moonwater/blob/main/validation/differential/ugly_data_gauntlet.py"]')).toBeVisible();
  await expect(artifacts.locator('a[href="https://github.com/gmAnthony/Moonwater/blob/main/docs/ecosystem-comparison.md"]')).toBeVisible();
  await expect(artifacts.locator('a[href="https://github.com/gmAnthony/Moonwater/tree/main/crates/bamio"]')).toBeVisible();
});

test('tool page balances component-verified summary with clinical boundary and shows verification, source crates, and downloads links', async ({ page }) => {
  await page.goto('/tools/moonwater.bam-depth');

  const banner = page.getByTestId('tool-status-banner');
  await expect(banner).toBeVisible();
  await expect(banner).toContainText('Not scientifically validated.');
  await expect(banner).toContainText('Checked by:');
  await expect(banner).toContainText('Python oracle');
  await expect(banner).toContainText('cross-validated with samtools');

  await banner.getByRole('button', { name: 'View verification details' }).click();
  await expect(page).toHaveURL(/tab=validation/);

  const profile = page.getByTestId('tool-verification-profile');
  await expect(profile).toBeVisible();
  await expect(profile).toContainText('GA4GH SAMv1 §4.2 (BAM)');
  const layers = page.getByTestId('tool-verification-layers');
  await expect(layers).toContainText('Unit tests');
  await expect(layers).toContainText('samtools depth 1.19.2');
  await expect(layers).toContainText('Differential fuzzing');
  await expect(layers).not.toContainText('Proof');
  await expect(layers.locator('a[href="https://github.com/gmAnthony/Moonwater/blob/main/validation/bam-depth/verify_reference.py"]')).toBeVisible();
  await expect(profile).toContainText('1 B–64 KiB verified');
  await expect(profile).toContainText('NIST FIPS 180-4');
  await expect(profile).toContainText('Tier 3 clinical / biological validation');
  await expect(profile).toContainText('Not provided');
  await expect(page.getByRole('heading', { name: 'Published Golden Evidence Records' })).toBeVisible();

  // Source tab exposes crate directory, shared internal format crates, and vendor command
  await page.getByRole('tab', { name: 'Source' }).click();
  const sourceWorkspace = page.getByTestId('tool-source-workspace');
  await expect(sourceWorkspace).toBeVisible();
  await expect(sourceWorkspace.locator('a[href="https://github.com/gmAnthony/Moonwater/tree/main/crates/bam-depth"]')).toBeVisible();
  await expect(sourceWorkspace.locator('a[href="https://github.com/gmAnthony/Moonwater/tree/main/crates/bamio"]')).toBeVisible();
  await expect(sourceWorkspace.locator('a[href="https://github.com/gmAnthony/Moonwater/tree/main/crates/bedio"]')).toBeVisible();
  await expect(sourceWorkspace).toContainText('moonwater vendor moonwater.bam-depth --out ./vendor');

  // Downloads tab exposes GitHub Releases, npm, PyPI, GHCR OCI, and workflow module links
  await page.getByRole('tab', { name: 'Downloads' }).click();
  const distChannels = page.getByTestId('tool-distribution-channels');
  await expect(distChannels).toBeVisible();
  await expect(distChannels.locator('a[href="https://github.com/gmAnthony/Moonwater/releases/latest"]')).toBeVisible();
  await expect(distChannels.locator('a[href="https://www.npmjs.com/package/@moonwater/wasm"]')).toBeVisible();
  await expect(distChannels.locator('a[href="https://pypi.org/project/moonwater/"]')).toBeVisible();
  await expect(distChannels.locator('a[href="https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater"]')).toBeVisible();
  await expect(distChannels.locator('a[href="https://github.com/gmAnthony/Moonwater/tree/main/examples/workflows"]')).toBeVisible();
});

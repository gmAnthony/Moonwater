import { expect, test } from '@playwright/test';

test('runs moonwater.bed-complement genome, lexicographic, and fail-closed guardrail examples in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-complement/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BED interval complement' })).toBeVisible();

  // 1. Default example: genome chromosome order
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  const observed = page.getByLabel('Observed output');
  await expect(observed).toHaveText('chr2\t40\t60\nchr1\t0\t10\nchr1\t30\t50\nchr3\t0\t30\n');

  // 2. Switch to ASCII lexicographic order
  await page.locator('#example-select').selectOption({ label: 'Exact complement in ASCII lexicographic order (chromOrder=lexicographic)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toHaveText('chr1\t0\t10\nchr1\t30\t50\nchr2\t40\t60\nchr3\t0\t30\n');

  // 3. Switch to fail-closed contig-naming mismatch example
  await page.locator('#example-select').selectOption({ label: 'Contig-naming mismatch 1/2 vs chr1/chr2 (rejected fail-closed)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);

  // 4. Switch to fail-closed out-of-bounds example
  await page.locator('#example-select').selectOption({ label: 'Out-of-bounds interval end > chrom_size (rejected fail-closed)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/coordinate_out_of_bounds/);
});

test('runs moonwater.bed-slop unstranded, strand-aware, and fail-closed guardrail examples in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-slop/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BED interval slop' })).toBeVisible();

  // 1. Default example: Asymmetric unstranded slop with BED6+ passthrough
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('chr1\t5\t30\tgeneA\t100\t+\textra1');
  await expect(observed).toContainText('chr1\t0\t25\tgeneB\t200\t-\textra2');
  await expect(observed).toContainText('chr2\t87\t100\tedge_right\t50\t+\ttail');
  await expect(observed).toContainText('chr2\t0\t18\tedge_left\t75\t-\thead');

  // 2. Switch to strand-aware 5'/3' slop
  await page.locator('#example-select').selectOption({ label: "Strand-aware 5'/3' slop (left=5, right=10, strandAware=true)" });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t5\t30\tgeneA\t100\t+\textra1');
  await expect(observed).toContainText('chr1\t0\t20\tgeneB\t200\t-\textra2');
  await expect(observed).toContainText('chr2\t0\t13\tedge_left\t75\t-\thead');

  // 3. Switch to fail-closed invalid strand example
  await page.locator('#example-select').selectOption({ label: "Invalid '.' strand under strandAware=true (rejected fail-closed)" });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_strand/);

  // 4. Switch to fail-closed contig-naming mismatch example
  await page.locator('#example-select').selectOption({ label: 'Contig-naming mismatch 1 vs chr1 (rejected fail-closed)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);
});

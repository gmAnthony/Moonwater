import { expect, test } from '@playwright/test';

test('runs moonwater.seq-trim Mott + adapter and tail-crop examples in Chrome WASM and rejects invalid Phred+64 scores', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-trim/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'FASTQ trimmer' })).toBeVisible();

  // 1. Default example: Exact 3' adapter + Mott Q20 trimming (Phred+33)
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('@r1_full_adapter');
  await expect(observed).toContainText('ACGTACGT');
  await expect(observed).toContainText('@r2_partial_adapter_and_mott');
  await expect(observed).toContainText('acgtACGTNN');
  await expect(observed).toContainText('@r3_mott_tip_spike');
  await expect(observed).toContainText('GGGCCC');
  await expect(observed).toContainText('@r5_short_overlap_not_trimmed');
  await expect(observed).toContainText('TTTTCCCCAGAT');
  await expect(observed).not.toContainText('@r4_too_short_after_trim');

  // 2. Switch to Fixed 5'/3' crop + 5'/3' tail threshold Q20 (Phred+33)
  await page.locator('#example-select').selectOption({ label: "Fixed 5'/3' crop + 5'/3' tail threshold Q20 (Phred+33)" });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('@r1_crop_and_both_ends');
  await expect(observed).toContainText('GTACGT');
  await expect(observed).toContainText('@r3_exact_boundary');
  await expect(observed).not.toContainText('@r2_overcropped');

  // 3. Switch to fail-closed Phred+64 rejection example
  await page.locator('#example-select').selectOption({ label: 'Phred+33 quality byte rejected under Phred+64 (fail-closed)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_quality_score/);
});

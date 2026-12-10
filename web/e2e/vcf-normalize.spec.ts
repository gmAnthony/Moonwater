import { expect, test } from '@playwright/test';

test('runs moonwater.vcf-normalize (moonwater-abi-v2) live in Chrome WASM on left-alignment, skip, and fail-closed ref_mismatch', async ({ page }) => {
  await page.goto('/tools/moonwater.vcf-normalize/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'VCF variant normalize' })).toBeVisible();

  // 1. Default example: exact Tan, Abecasis & Kang (2015) joint parsimony + left-alignment
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('chr1\t6\tleft_pad_mnp\tC\tT\t85\tPASS\tDP=28\tGT\t0/1');
  await expect(observed).toContainText('chr1\t12\tright_pad_del\tTAA\tT\t80\tPASS\tDP=25\tGT\t0/1');
  await expect(observed).toContainText('chr1\t12\tright_pad_ins\tT\tTAA\t75\tPASS\tDP=22\tGT\t0/1');
  await expect(observed).toContainText('chr1\t12\tmulti_joint\tTAA\tT,TA\t70\tPASS\tDP=40\tGT\t1/2');
  await expect(observed).toContainText('chr1\t1\tpos1_del\tAA\tA\t65\tPASS\tDP=18\tGT\t0/1');
  await expect(observed).toContainText('chr1\t14\tsym_del\tAA\t<DEL>\t50\tPASS\tEND=25\tGT\t0/1');
  await expect(observed).toContainText('chr1\t20\tmultiline_ins\tC\tCT\t40\tPASS\tDP=12\tGT\t0/1');

  // 2. refMismatchPolicy=skip drops mismatched record cleanly (matching bcftools norm -c x)
  await page.locator('#example-select').selectOption('ex-vcf-normalize-ref-mismatch-skip');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t12\tgood_del\tTAA\tT\t80\tPASS\tDP=25\tGT\t0/1');
  await expect(observed).toContainText('chr1\t6\tgood_mnp\tC\tT\t85\tPASS\tDP=28\tGT\t0/1');
  await expect(observed).not.toContainText('bad_ref');

  // 3. refMismatchPolicy=reject fails closed with ref_mismatch
  await page.locator('#example-select').selectOption('ex-vcf-normalize-ref-mismatch-reject');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/ref_mismatch/);

  // 4. Silent chromosome naming mismatch (1 vs chr1) fails closed with chrom_naming_mismatch
  await page.locator('#example-select').selectOption('ex-vcf-normalize-chrom-mismatch');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);
});

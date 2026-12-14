import { expect, test } from '@playwright/test';

test('runs moonwater.gff-stats GFF3, GTF, empty, and malformed examples in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.gff-stats/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'GFF3/GTF annotation statistics' })).toBeVisible();

  // 1. Default example: GFF3 with ##FASTA cutoff and all 4 strands
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('"recordCount":6');
  await expect(observed).toContainText('"totalSpanBases":891');
  await expect(observed).toContainText('"medianLength":60');

  // 2. Switch to GTF example
  await page.locator('#example-select').selectOption({ label: 'GTF gene/exon/CDS summary with quoted and unquoted attributes' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"recordCount":5');
  await expect(observed).toContainText('"totalSpanBases":790');
  await expect(observed).toContainText('"medianLength":80');

  // 3. Switch to empty GFF3 example
  await page.locator('#example-select').selectOption({ label: 'Header-only GFF3 before ##FASTA yields explicit null lengths' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"medianLength":null');

  // 4. Switch to malformed zero-start example
  await page.locator('#example-select').selectOption({ label: 'Zero-based start=0 violates 1-based GFF3 contract (rejected)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_interval/);
});

test('runs moonwater.gff-to-bed GFF3 BED6, GTF exons BED6, BED3, and malformed examples in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.gff-to-bed/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'GFF3/GTF to BED converter' })).toBeVisible();

  // 1. Default example: GFF3 to BED6
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  const observed = page.getByLabel('Observed output');
  await expect(observed).toHaveText(
    'chr1\t100\t200\tgene:1\t0\t+\n' +
    'chr1\t100\t150\tex1\t42.5\t+\n' +
    'chr1\t120\t180\t.\t1e-3\t-\n' +
    'chr2\t4\t5\t.\t0\t.\n',
  );

  // 2. Switch to GTF exons BED6 example
  await page.locator('#example-select').selectOption({ label: 'GTF exons to BED6 extracting quoted transcript_id' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toHaveText(
    'chr1\t1000\t1100\tENST0001\t0\t+\n' +
    'chr2\t50\t130\tENST0002\t12.5\t-\n' +
    'chr2\t200\t250\tENST0002\t0\t-\n',
  );

  // 3. Switch to GFF3 exons BED3 example
  await page.locator('#example-select').selectOption({ label: 'GFF3 exons projected to minimal 3-column BED3' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toHaveText('chr1\t100\t150\nchr2\t4\t5\n');

  // 4. Switch to malformed inverted interval example
  await page.locator('#example-select').selectOption({ label: 'Inverted interval start > end rejected (rejected)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_interval/);
});

import { expect, test } from '@playwright/test';

test('runs multi-port DAG moonwater.clinical-panel-vcf-qc live in Chrome WASM with 2 local files and rejects chrom_naming_mismatch', async ({ page }) => {
  await page.goto('/recipes/moonwater.clinical-panel-vcf-qc/versions/0.1.0');
  await expect(
    page.getByRole('heading', { name: 'Clinical panel VCF QC (filter + panel merge → intersect → stats)' }),
  ).toBeVisible();

  await expect(page.getByTestId('recipe-input-port-variants')).toBeVisible();
  await expect(page.getByTestId('recipe-input-port-panel')).toBeVisible();

  // Upload two local files (`variants` VCF + `panel` BED).
  const vcfContent = [
    '##fileformat=VCFv4.2',
    '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
    'chr1\t105\t.\tA\tG\t50\tPASS\t.',
    'chr1\t110\t.\tC\tT\t15\tPASS\t.',
    'chr1\t118\t.\tAT\tA\t45\tPASS\t.',
    'chr1\t500\t.\tT\tC\t80\tPASS\t.',
    'chr2\t205\t.\tC\tG\t35\tPASS\t.',
    '',
  ].join('\n');
  const panelContent = 'chr2\t200\t220\nchr1\t110\t120\nchr1\t100\t112\n';

  await page.getByTestId('recipe-port-file-variants').setInputFiles({
    name: 'patient-panel.vcf',
    mimeType: 'text/plain',
    buffer: Buffer.from(vcfContent, 'utf8'),
  });
  await page.getByTestId('recipe-port-file-panel').setInputFiles({
    name: 'clinical-targets.bed',
    mimeType: 'text/plain',
    buffer: Buffer.from(panelContent, 'utf8'),
  });

  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed 4 steps/);

  const finalOutput = page.getByLabel('Recipe final output');
  await expect(finalOutput).toContainText('"recordCount":3');
  await expect(finalOutput).toContainText('"snpCount":2');
  await expect(finalOutput).toContainText('"indelCount":1');
  await expect(finalOutput).toContainText('"tsCount":1');
  await expect(finalOutput).toContainText('"tvCount":1');

  // Verify ADR-0008 multi-input receipt download control is available.
  await expect(page.getByRole('button', { name: /Download receipt/ })).toBeVisible();

  // Replace `panel` with mismatched contig naming (`1` vs `chr1`) and confirm clean rejection.
  await page.getByTestId('recipe-port-file-panel').setInputFiles({
    name: 'mismatched-panel.bed',
    mimeType: 'text/plain',
    buffer: Buffer.from('1\t100\t120\n', 'utf8'),
  });
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Step "intersect" failed.*chrom_naming_mismatch/);
  await expect(page.getByLabel('Recipe final output')).toHaveCount(0);
});

import { expect, test } from '@playwright/test';

const FASTQ_PHI_SENTINELS = [
  'PATIENT_JANE_DOE',
  'MRN_998877',
  'HOSPITAL_LAB_X',
  'CLINICAL_SAMPLE_42',
  'ATCACG',
];

const VCF_PHI_SENTINELS = [
  'HospitalClinicalPipeline',
  'PATIENT_ALICE',
  'PATIENT_BOB',
  'MRN998877',
  'MRN112233',
  'rs80357906',
  'rs123456',
  'BRCA1_PATHOGENIC_JANE_DOE',
  'SECRET_PATIENT_TAG',
  'HOSPITAL_CUSTOM_INS',
  'TRANSLOCATION_ALICE',
];

test('runs moonwater.redact live in Chrome WASM on FASTQ and VCF examples with zero PHI leakage', async ({ page }) => {
  await page.goto('/tools/moonwater.redact/versions/0.1.0?tab=examples');
  await expect(page.getByRole('heading', { name: 'PHI-safe format redactor' })).toBeVisible();

  // 1. Default FASTQ example: run in isolated browser WASM worker and verify exact golden match + zero PHI.
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);

  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('@read_000001/1');
  await expect(observed).toContainText('@read_000002/1');
  const fastqText = (await observed.textContent()) ?? '';
  for (const sentinel of FASTQ_PHI_SENTINELS) {
    expect(fastqText).not.toContain(sentinel);
  }

  // 2. VCF example (pseudonymize contigs, clear INFO): run live in Chrome WASM and verify zero PHI.
  await page.locator('#example-select').selectOption('ex-redact-vcf-clear');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);

  await expect(observed).toContainText('##fileformat=VCFv4.2');
  await expect(observed).toContainText('SAMPLE_001');
  await expect(observed).toContainText('SAMPLE_002');
  await expect(observed).toContainText('contig_1');
  await expect(observed).toContainText('<DEL>,<SYM>');
  const vcfText = (await observed.textContent()) ?? '';
  for (const sentinel of [...VCF_PHI_SENTINELS, 'chr17', 'chr13']) {
    expect(vcfText).not.toContain(sentinel);
  }

  // 3. VCF INFO shape-preserving example: preserves structural keys with typed placeholders and zero raw strings.
  await page.locator('#example-select').selectOption('ex-redact-vcf-shape');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);

  await expect(observed).toContainText('DP=1;AF=1.0;SOMATIC;CLIN_NOTE=redacted');
  const vcfShapeText = (await observed.textContent()) ?? '';
  for (const sentinel of VCF_PHI_SENTINELS) {
    expect(vcfShapeText).not.toContain(sentinel);
  }

  // 4. Truncated FASTQ input fails cleanly as a scientific input error (status 2), never a WASM trap.
  await page.locator('#example-select').selectOption('ex-redact-invalid-truncated');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error\./);
});

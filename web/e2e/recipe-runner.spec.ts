import { expect, test } from '@playwright/test';

test('runs 3-step moonwater.filter-revcomp-stats live in the browser worker and inspects intermediate outputs', async ({ page }) => {
  await page.goto('/recipes/moonwater.filter-revcomp-stats/versions/1.0.0');
  await expect(page.getByRole('heading', { name: 'Filter, reverse-complement, and summarize' })).toBeVisible();
  await expect(page.getByLabel('Recipe input')).toContainText('>contig1 gc-rich with gap');

  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed 3 steps/);

  // Inspect step 2 (revcomp) intermediate bytes.
  const inspectButtons = page.getByRole('button', { name: /Inspect step output/ });
  await expect(inspectButtons).toHaveCount(3);
  await inspectButtons.nth(1).click();
  await expect(page.getByLabel('Step revcomp output')).toContainText('acgtACGT');

  // Verify final canonical JSON output and pretty-print toggle.
  const finalOutput = page.getByLabel('Recipe final output');
  await expect(finalOutput).toContainText('"recordCount":2');
  await expect(finalOutput).toContainText('"totalBases":18');
  await expect(finalOutput).toContainText('"n50":10');
  await expect(finalOutput).toContainText('"gcBases":10');

  await page.getByRole('button', { name: 'Pretty-print JSON' }).click();
  await expect(finalOutput).toContainText('"n50": 10');
});

test('runs moonwater.filter-and-kmer live in Chrome and fails fast on invalid FASTA input', async ({ page }) => {
  await page.goto('/recipes/moonwater.filter-and-kmer/versions/1.0.0');
  await expect(page.getByLabel('Recipe input')).toContainText('>contig5');

  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed 2 steps/);
  const finalOutput = page.getByLabel('Recipe final output');
  await expect(finalOutput).toContainText('"emittedKmers":4');
  await expect(finalOutput).toContainText('{"count":4,"kmer":"GCTA"}');

  // Replace input with FASTQ text (invalid for format=fasta) and verify fail-fast step error.
  await page.getByLabel('Recipe input').fill('@read1\nACGTACGT\n+\nIIIIIIII\n');
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Step "filter" failed/);
  await expect(page.getByLabel('Recipe final output')).toHaveCount(0);
});

test('runs single-pass fan-out moonwater.fastq-qc-bundle live in Chrome and renders canonical multi-sink JSON bundle', async ({ page }) => {
  await page.goto('/recipes/moonwater.fastq-qc-bundle/versions/1.0.0');
  await expect(page.getByRole('heading', { name: 'Single-pass FASTQ QC bundle (filter → stats + qual + kmer)' })).toBeVisible();
  await expect(page.getByLabel('Recipe input')).toContainText('@read1');

  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed 4 steps \(3 fan-out sinks\)/);

  const inspectButtons = page.getByRole('button', { name: /Inspect step output/ });
  await expect(inspectButtons).toHaveCount(4);

  const finalOutput = page.getByLabel('Recipe final output');
  await expect(finalOutput).toContainText('"schemaVersion":"1"');
  await expect(finalOutput).toContainText('"recipe":{"id":"moonwater.fastq-qc-bundle","version":"1.0.0"}');
  await expect(finalOutput).toContainText('"outputs":{"kmer":');
  await expect(finalOutput).toContainText('"emittedKmers":2');
  await expect(finalOutput).toContainText('"encoding":"phred33"');
  await expect(finalOutput).toContainText('"recordCount":3');

  await page.getByRole('button', { name: 'Pretty-print JSON' }).click();
  await expect(finalOutput).toContainText('"schemaVersion": "1"');
});

test('refuses browser execution honestly for recipes without moonwater-abi-v1 WASM artifacts', async ({ page }) => {
  await page.goto('/recipes/fixture.linear-notes/versions/0.1.0');
  await expect(page.getByText(/Browser execution is unavailable for this recipe\./)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Run recipe' })).toHaveCount(0);
});

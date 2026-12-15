import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { expect, test } from '@playwright/test';

const sampleFaGz = fileURLToPath(new URL('../../crates/gzip-decompress/fixtures/sample.fa.gz', import.meta.url));
const bgzfBedGz = fileURLToPath(new URL('../../crates/gzip-decompress/fixtures/bgzf-multi.bed.gz', import.meta.url));
const pairR1Path = fileURLToPath(new URL('../../crates/fastq-pair-check/fixtures/sync-r1.fq', import.meta.url));
const pairR2Path = fileURLToPath(new URL('../../crates/fastq-pair-check/fixtures/sync-r2.fq', import.meta.url));

test('uploads binary sample.fa.gz on moonwater.seq-stats, rejects without opt-in, and succeeds with explicit gzip opt-in', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-stats/versions/1.0.0?tab=examples');

  const checkbox = page.getByRole('checkbox', { name: /Input is gzip \/ BGZF/ });
  await expect(checkbox).toBeVisible();
  await expect(checkbox).not.toBeChecked();

  // Select real binary .fa.gz fixture (must stay binary in memory, never UTF-8 corrupted or auto-toggled).
  await page.getByLabel('Select local input file').setInputFiles(sampleFaGz);
  await expect(page.getByTestId('tool-binary-file-indicator')).toContainText('Binary file loaded: sample.fa.gz (49 B)');
  await expect(checkbox).not.toBeChecked();
  await expect(page.getByTestId('tool-gzip-hint')).toContainText('never auto-decompresses silently');

  // Running without opt-in still fails with compressed_input.
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/compressed_input/);

  // Explicitly opt in to gzip decompression and run in the isolated Web Worker.
  await checkbox.check();
  await expect(checkbox).toBeChecked();
  await page.getByRole('button', { name: 'Run example' }).click();

  await expect(page.getByRole('status')).toHaveText(/Completed\./);
  await expect(page.getByTestId('tool-gzip-decompression-notice')).toContainText(
    /Decompressed via moonwater\.gzip-decompress \(49 B → 36 B in .+\)/,
  );
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('"recordCount":2');
  await expect(observed).toContainText('"totalBases":16');
  await expect(observed).toContainText('"n50":8');
  await expect(observed).toContainText('"gcBases":8');

  // Switching back to the plain-text catalog fixture with gzip opt-in checked fails fast with invalid_gzip.
  await page.getByRole('button', { name: 'Use catalog fixture' }).click();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_gzip/);
});

test('hides opt-in gzip checkbox on moonwater.gzip-decompress itself', async ({ page }) => {
  await page.goto('/tools/moonwater.gzip-decompress/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { name: 'Gzip / BGZF decompress' })).toBeVisible();
  await expect(page.getByRole('checkbox', { name: /Input is gzip \/ BGZF/ })).toHaveCount(0);
});

test('uploads binary bgzf-multi.bed.gz on moonwater.bed-merge-and-stats recipe and chains opt-in decompression live in Chrome', async ({ page }) => {
  await page.goto('/recipes/moonwater.bed-merge-and-stats/versions/1.0.0');
  await expect(page.getByRole('heading', { name: 'Merge intervals and summarize' })).toBeVisible();

  const checkbox = page.getByRole('checkbox', { name: /Input is gzip \/ BGZF/ });
  await expect(checkbox).toBeVisible();
  await expect(checkbox).not.toBeChecked();

  // Select real binary BGZF .bed.gz file without UTF-8 decoding into textarea.
  await page.getByLabel('Select local sequence file').setInputFiles(bgzfBedGz);
  await expect(page.getByTestId('recipe-binary-file-indicator')).toContainText(
    'Binary file loaded: bgzf-multi.bed.gz (116 B)',
  );
  await expect(page.getByLabel('Recipe input')).toHaveCount(0);
  await expect(checkbox).not.toBeChecked();
  await expect(page.getByTestId('recipe-gzip-hint')).toContainText('never auto-decompresses silently');

  // Opt in and execute the 2-step recipe.
  await checkbox.check();
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed 2 steps/);

  await expect(page.getByTestId('recipe-gzip-decompression-notice')).toContainText(
    /Decompressed via moonwater\.gzip-decompress \(116 B → 35 B in .+\)/,
  );

  const finalOutput = page.getByLabel('Recipe final output');
  await expect(finalOutput).toContainText('"chromCount":2');
  await expect(finalOutput).toContainText('"intervalCount":2');
  await expect(finalOutput).toContainText('"mergedBases":80');
  await expect(finalOutput).toContainText('"medianLength":30');

  // Switching to plain text with gzip opt-in still checked fails fast with invalid_gzip before step 1.
  await page.getByRole('button', { name: 'Switch to text input' }).click();
  await page.getByLabel('Recipe input').fill('chr1\t10\t20\n');
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('status')).toHaveText(/Gzip decompression failed\..*invalid_gzip/);
  await expect(page.getByLabel('Recipe final output')).toHaveCount(0);
});

test('streams per-port .fastq.gz mate pairs on moonwater.fastq-pair-check with explicit per-port opt-in', async ({ page }) => {
  await page.goto('/tools/moonwater.fastq-pair-check/versions/1.0.0?tab=examples');

  const r1Gz = gzipSync(readFileSync(pairR1Path));
  const r2Gz = gzipSync(readFileSync(pairR2Path));

  const r1Checkbox = page.locator('#port-decompress-gzip-r1');
  const r2Checkbox = page.locator('#port-decompress-gzip-r2');
  await expect(r1Checkbox).toBeVisible();
  await expect(r2Checkbox).toBeVisible();
  await expect(r1Checkbox).not.toBeChecked();
  await expect(r2Checkbox).not.toBeChecked();

  await page.getByLabel('Select local file for port r1').setInputFiles({
    name: 'sample_R1.fastq.gz',
    mimeType: 'application/gzip',
    buffer: r1Gz,
  });
  await page.getByLabel('Select local file for port r2').setInputFiles({
    name: 'sample_R2.fastq.gz',
    mimeType: 'application/gzip',
    buffer: r2Gz,
  });

  // Never auto-decompressed silently; hints appear on both ports.
  await expect(page.getByTestId('port-gzip-hint-r1')).toContainText('never auto-decompresses silently');
  await expect(page.getByTestId('port-gzip-hint-r2')).toContainText('never auto-decompresses silently');

  // Running without opt-in fails closed with compressed_input.
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/compressed_input/);

  // Opt in per port and execute via lockstep streaming WASM.
  await r1Checkbox.check();
  await r2Checkbox.check();
  await page.getByRole('button', { name: 'Run example' }).click();

  await expect(page.getByRole('status')).toHaveText(/Completed\./);
  await expect(page.getByTestId('tool-streaming-status')).toBeVisible();
  await expect(page.getByTestId('tool-gzip-decompression-notice')).toContainText(
    /Decompressed ports r1, r2 via moonwater\.gzip-decompress/,
  );
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('"synchronized":true');
  await expect(observed).toContainText('"mismatchCount":0');
});

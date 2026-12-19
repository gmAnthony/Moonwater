import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';

const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
const sampleBamPath = join(repoRoot, 'crates/bam-stats/fixtures/sample.bam');
// Exact 184-byte `samtools index` (.bai) for crates/bam-stats/fixtures/sample.bam
// (14 total alignments: 9 on chr1, 3 on chr2, 2 unmapped).
const sampleBamBai = Buffer.from(
  'QkFJAQMAAAACAAAASRIAAAEAAAAAAHIAAAAAAGYCcgAAAAAASpIAAAIAAAAAAHIAAAAAAGYCcgAAAAAACAAAAAAAAAABAAAAAAAAAAEAAAAAAHIAAAAAAAIAAABJEgAAAQAAAGYCcgAAAAAAIwNyAAAAAABKkgAAAgAAAGYCcgAAAAAAIwNyAAAAAAADAAAAAAAAAAAAAAAAAAAAAQAAAGYCcgAAAAAAAAAAAAAAAAACAAAAAAAAAA==',
  'base64',
);

test('slices local BAM via .bai File.slice() on moonwater.bam-stats and runs sliced alignments in Chrome WASM', async ({ page }) => {
  const bamBytes = readFileSync(sampleBamPath);

  await page.goto('/tools/moonwater.bam-stats/versions/1.0.0?tab=examples');
  await expect(page.getByRole('button', { name: 'Run example' })).toBeVisible();

  await page.getByLabel('Select local input file').setInputFiles({
    name: 'sample.bam',
    mimeType: 'application/octet-stream',
    buffer: bamBytes,
  });

  const panel = page.getByTestId('tool-region-slice-panel');
  await expect(panel).toBeVisible();
  await panel.getByRole('button', { name: /Random-access region slice/i }).click();

  // Fail-closed on invalid/non-BAI index upload
  await panel.getByLabel(/Select \.bai \/ \.csi index file/i).setInputFiles({
    name: 'bad.bai',
    mimeType: 'application/octet-stream',
    buffer: Buffer.from('not a real bai index'),
  });
  await expect(page.getByTestId('tool-region-slice-error')).toBeVisible();

  // Load real samtools .bai and slice chr2 (3 of 14 reads)
  await panel.getByLabel(/Select \.bai \/ \.csi index file/i).setInputFiles({
    name: 'sample.bam.bai',
    mimeType: 'application/octet-stream',
    buffer: sampleBamBai,
  });
  await expect(page.getByTestId('tool-region-slice-index-loaded')).toContainText('BAI');

  await panel.getByLabel(/Genomic region/i).fill('chr2');
  await panel.getByRole('button', { name: /Slice region locally/i }).click();

  const summary = page.getByTestId('tool-region-slice-summary');
  await expect(summary).toBeVisible();
  await expect(summary).toContainText('Active slice chr2 (BAI)');
  await expect(summary).toContainText('3 records emitted');

  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15_000 });
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('"total":3');
  await expect(observed).toContainText('"mapped":3');

  // Clear slice restores full BAM (12 qcPass + 2 qcFail = 14 alignments)
  await panel.getByRole('button', { name: /Clear slice/i }).click();
  await expect(summary).toBeHidden();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15_000 });
  await expect(observed).toContainText('"total":12');
});

test('slices local FASTA via .fai contig pills on moonwater.seq-stats and runs in Chrome WASM', async ({ page }) => {
  const fastaText = '>chr1\nACGTACGTAC\nGGGGTTTTAA\n>chr2\nCCAATTGG\n';
  const faiText = 'chr1\t20\t6\t10\t11\nchr2\t8\t34\t8\t9\n';

  await page.goto('/tools/moonwater.seq-stats/versions/1.0.0?tab=examples');
  await expect(page.getByRole('button', { name: 'Run example' })).toBeVisible();

  await page.getByLabel('Select local input file').setInputFiles({
    name: 'panel-ref.fa',
    mimeType: 'text/plain',
    buffer: Buffer.from(fastaText, 'utf8'),
  });

  const panel = page.getByTestId('tool-region-slice-panel');
  await panel.getByRole('button', { name: /Random-access region slice/i }).click();
  await panel.getByLabel(/Select \.fai index file/i).setInputFiles({
    name: 'panel-ref.fa.fai',
    mimeType: 'text/plain',
    buffer: Buffer.from(faiText, 'utf8'),
  });

  await expect(page.getByTestId('tool-region-slice-index-loaded')).toContainText('2 contigs');
  await panel.getByRole('button', { name: 'chr2', exact: true }).click();
  await panel.getByRole('button', { name: /Slice region locally/i }).click();

  await expect(page.getByTestId('tool-region-slice-summary')).toContainText('8 bases (>chr2)');

  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15_000 });
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('"recordCount":1');
  await expect(observed).toContainText('"totalBases":8');
});

test('slices multi-port reference FASTA via .fai on moonwater.bed-nuc port reference', async ({ page }) => {
  const bedText = 'chr1\t0\t10\texon1\n';
  const fastaText = '>chr1\nGGGGGCCCCCTTTTTAAAAA\n>chr2\nACGTACGT\n';
  const faiText = 'chr1\t20\t6\t20\t21\nchr2\t8\t33\t8\t9\n';

  await page.goto('/tools/moonwater.bed-nuc/versions/1.0.0?tab=examples');
  await expect(page.getByRole('button', { name: 'Run example' })).toBeVisible();

  await page.getByLabel('Select local file for port intervals').setInputFiles({
    name: 'panel.bed',
    mimeType: 'text/plain',
    buffer: Buffer.from(bedText, 'utf8'),
  });
  await page.getByLabel('Select local file for port reference').setInputFiles({
    name: 'genome.fa',
    mimeType: 'text/plain',
    buffer: Buffer.from(fastaText, 'utf8'),
  });

  const panel = page.getByTestId('port-region-slice-reference-panel');
  await expect(panel).toBeVisible();
  await panel.getByRole('button', { name: /Random-access region slice/i }).click();
  await panel.getByLabel(/Select \.fai index file for port reference/i).setInputFiles({
    name: 'genome.fa.fai',
    mimeType: 'text/plain',
    buffer: Buffer.from(faiText, 'utf8'),
  });

  await panel.getByRole('button', { name: 'chr1', exact: true }).click();
  await panel.getByRole('button', { name: /Slice region locally/i }).click();
  await expect(page.getByTestId('port-region-slice-reference-summary')).toContainText('20 bases (>chr1)');

  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15_000 });
  const observed = page.getByLabel('Observed output');
  await expect(observed).toContainText('chr1\t0\t10\texon1\t0.000000\t1.000000');
});

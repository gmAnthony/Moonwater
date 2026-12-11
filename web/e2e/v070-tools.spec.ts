import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';

test('runs moonwater.bed-windows tiling, Decision 1A sliding, BED4 names, and fail-closed zero-length in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-windows/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BED genome windows' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: contiguous 50 bp tiling
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toHaveText(
    'chr1\t0\t50\nchr1\t50\t100\nchr2\t0\t50\nchr2\t50\t75\nchr3\t0\t30\n',
  );

  // 2. Decision 1A sliding windows (stops when end == chrom_len; no redundant trailing suffix window)
  await page.locator('#example-select').selectOption({
    label: 'Sliding 50 bp windows with 25 bp step (Decision 1A terminal clamping)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toHaveText(
    'chr1\t0\t50\nchr1\t25\t75\nchr1\t50\t100\nchr2\t0\t50\nchr2\t25\t75\nchr3\t0\t30\n',
  );

  // 3. BED4 {chrom}_{idx} naming
  await page.locator('#example-select').selectOption({
    label: 'Emit BED4 windows with 1-based per-contig {chrom}_{idx} names',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t0\t50\tchr1_1');
  await expect(observed).toContainText('chr3\t0\t30\tchr3_1');

  // 4. Fail-closed zero-length contig
  await page.locator('#example-select').selectOption({
    label: 'Zero-length contig in genome file (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_chrom_size/);
});

test('runs moonwater.bed-nuc total, acgt, and chrom_naming_mismatch in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-nuc/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BED nucleotide composition' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: gcDenominator=total
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t0\t16\tmixed_softmask\t100\t+\t0.375000\t0.375000\t3\t3\t3\t3\t2\t2\t8\t16');
  await expect(observed).toContainText('chr1\t24\t28\tall_n_gap\t0\t.\t0.000000\t0.000000\t0\t0\t0\t0\t4\t0\t0\t4');

  // 2. gcDenominator=acgt (all-N interval emits `.`)
  await page.locator('#example-select').selectOption({
    label: 'Exact nucleotide composition over unambiguous ACGT bases (gcDenominator=acgt, all-N emits .)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t0\t16\tmixed_softmask\t100\t+\t0.500000\t0.500000\t3\t3\t3\t3\t2\t2\t8\t16');
  await expect(observed).toContainText('chr1\t24\t28\tall_n_gap\t0\t.\t.\t.\t0\t0\t0\t0\t4\t0\t0\t4');

  // 3. Fail-closed chrom_naming_mismatch
  await page.locator('#example-select').selectOption({
    label: 'Contig-naming mismatch 1/MT vs chr1/chrM (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);
});

test('runs moonwater.bam-allele-counts default, minBaseq=20, nonSnpPolicy=skip, and chrom_naming_mismatch in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bam-allele-counts/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BAM per-site allele counts' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: primaryOnly=true, minBaseq=0
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"bgzfEofPresent":true');
  await expect(observed).toContainText('"coveredSiteCount":4');
  await expect(observed).toContainText('"siteCount":5');
  await expect(observed).toContainText('"totalEvaluatedDepth":16');

  // 2. minBaseq=20 (CIGAR D deletions retained)
  await page.locator('#example-select').selectOption({
    label: 'Base-quality filtered allele counts (minBaseq=20; CIGAR D deletions retained)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"totalEvaluatedDepth":14');
  await expect(observed).toContainText('"altFraction":"0.500000"');

  // 3. nonSnpPolicy=skip
  await page.locator('#example-select').selectOption({
    label: 'Mixed SNP/indel/multiallelic VCF with nonSnpPolicy=skip',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"skippedNonSnpCount":4');
  await expect(observed).toContainText('"siteCount":2');
  await expect(observed).toContainText('"totalEvaluatedDepth":9');

  // 4. Fail-closed chrom_naming_mismatch
  await page.locator('#example-select').selectOption({
    label: 'UCSC chr1/chrM BAM vs Ensembl 1/MT VCF sites (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/chrom_naming_mismatch/);
});

test('runs moonwater.chrom-rename BED, VCF ##contig, .fa.fai chrom_sizes, and unmapped_chrom in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.chrom-rename/versions/0.1.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'Chromosome / contig renamer' })).toBeVisible();
  const observed = page.getByLabel('Observed output');

  // 1. Default example: BED6 with UCSC headers
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t10\t50\tgeneA\t100\t+');
  await expect(observed).toContainText('chrM\t0\t20\tgeneM\t50\t+');

  // 2. VCF 4.2 + ##contig meta-header rewriting
  await page.locator('#example-select').selectOption({
    label: 'Rename VCF 4.2 records and ##contig headers with unused decoy (format=vcf, unmappedPolicy=reject)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('##contig=<ID=chr1,length=248956422,assembly=GRCh38>');
  await expect(observed).toContainText('chrM\t42\t.\tC\tT\t40\tPASS\tDP=20\tGT\t1/1');

  // 3. 5-column .fa.fai chrom_sizes preservation
  await page.locator('#example-select').selectOption({
    label: 'Rename 5-column .fa.fai preserving index columns verbatim (format=chrom_sizes, unmappedPolicy=reject)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('chr1\t248956422\t12\t60\t61');
  await expect(observed).toContainText('chrM\t16569\t499335790\t60\t61');

  // 4. Fail-closed unmapped_chrom
  await page.locator('#example-select').selectOption({
    label: 'Unmapped BED contig fails closed under unmappedPolicy=reject (rejected)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/unmapped_chrom/);
});

test('loads both v0.7.0 showcase recipes into Visual Composer with zero incompatible edges and multi-port CLI', async ({ page }) => {
  const multimodalRecipeJson = readFileSync(
    fileURLToPath(new URL('../../recipes/nanopore-multimodal-bam-prep.json', import.meta.url)),
    'utf8',
  );
  const harmonizedGcRecipeJson = readFileSync(
    fileURLToPath(new URL('../../recipes/harmonized-window-gc-profile.json', import.meta.url)),
    'utf8',
  );

  await page.goto('/recipes/composer');
  await expect(page.getByRole('heading', { name: 'Visual Recipe Composer' })).toBeVisible();

  const validationStrip = page.getByTestId('composer-validation-strip');

  // 1. Load nanopore-multimodal-bam-prep.json (4 unique input ports with alignments 3-way fan-out, 5 steps, 3 JSON sinks).
  await page.getByRole('tab', { name: 'Import JSON' }).click();
  await page.getByLabel('Import recipe JSON text').fill(multimodalRecipeJson);
  await page.getByRole('button', { name: 'Load onto canvas' }).click();

  await expect(page.getByTestId('composer-input-node-alignments')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-genome')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-repeats')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-sites')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-bam_qc')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-make_bins')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-mask_repeats')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-binned_depth')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-allele_counts')).toBeVisible();

  await expect(validationStrip).toContainText('Compatible');
  await expect(validationStrip).toContainText('topology: dag');
  await expect(validationStrip).toContainText('scientificValidation: not-provided');
  await expect(page.getByTestId('composer-validation-ok')).toBeVisible();

  await page.getByRole('tab', { name: 'Export JSON & CLI' }).click();
  const cliCommand = page.getByLabel('Exported CLI command');
  await expect(cliCommand).toContainText('moonwater run-recipe nanopore-multimodal-bam-prep.json');
  await expect(cliCommand).toContainText('--input-port alignments=');
  await expect(cliCommand).toContainText('--input-port genome=');
  await expect(cliCommand).toContainText('--input-port repeats=');
  await expect(cliCommand).toContainText('--input-port sites=');
  await expect(cliCommand).toContainText('--receipt receipt.json');

  // 2. Load harmonized-window-gc-profile.json (Decision 4A chrom-rename -> bed-windows -> bed-intersect -> bed-nuc).
  await page.getByRole('tab', { name: 'Import JSON' }).click();
  await page.getByLabel('Import recipe JSON text').fill(harmonizedGcRecipeJson);
  await page.getByRole('button', { name: 'Load onto canvas' }).click();

  await expect(page.getByTestId('composer-input-node-genome')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-aliases')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-repeats')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-reference')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-harmonize_genome')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-make_windows')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-mask_repeats')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-window_gc')).toBeVisible();

  await expect(validationStrip).toContainText('Compatible');
  await expect(validationStrip).toContainText('topology: dag');
  await expect(validationStrip).toContainText('scientificValidation: not-provided');
  await expect(page.getByTestId('composer-validation-ok')).toBeVisible();

  await page.getByRole('tab', { name: 'Export JSON & CLI' }).click();
  await expect(cliCommand).toContainText('moonwater run-recipe harmonized-window-gc-profile.json');
  await expect(cliCommand).toContainText('--input-port genome=');
  await expect(cliCommand).toContainText('--input-port aliases=');
  await expect(cliCommand).toContainText('--input-port repeats=');
  await expect(cliCommand).toContainText('--input-port reference=');
  await expect(cliCommand).toContainText('--receipt receipt.json');
});

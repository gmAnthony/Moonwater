import { expect, test } from '@playwright/test';

test('runs Goal 6 mod-pileup-to-features, bam-bin-counts, and linear-infer in browser WASM with QC and abstention cards', async ({ page }) => {
  // 1. moonwater.mod-pileup-to-features@0.1.0
  await page.goto('/tools/moonwater.mod-pileup-to-features/versions/0.1.0?tab=examples');
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  const modCard = page.getByTestId('qc-summary-card');
  await expect(modCard).toBeVisible({ timeout: 15000 });
  await expect(modCard).toContainText('Methylation Feature Projection');
  await expect(modCard).toContainText('observed features: 4 / 5');
  await expect(modCard).toContainText('Scientific validation: not-provided');

  // 2. moonwater.bam-bin-counts@0.1.0
  await page.goto('/tools/moonwater.bam-bin-counts/versions/0.1.0?tab=examples');
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  const binCard = page.getByTestId('qc-summary-card');
  await expect(binCard).toBeVisible({ timeout: 15000 });
  await expect(binCard).toContainText('BAM Window Counts & cfDNA Fragments');
  await expect(binCard).toContainText('Short fragments');
  await expect(binCard).toContainText('Scientific validation: not-provided');

  // 3. moonwater.linear-infer@0.1.0 (PASS gate on default fixture, then ABSTAIN gate when temperature flattens topProbability < 0.9)
  await page.goto('/tools/moonwater.linear-infer/versions/0.1.0?tab=examples');
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  const linCard = page.getByTestId('qc-summary-card');
  await expect(linCard).toBeVisible({ timeout: 15000 });
  await expect(linCard).toContainText('BYOW Linear / NNLS Inference & Abstention Gates');
  await expect(linCard).toContainText('abstention gate: PASS (1/1 called)');
  await expect(linCard).toContainText('Scientific validation: not-provided');

  // Raise softmax temperature from 1.0 -> 100.0 so topProbability drops below minTopProbability=0.9 (exit 0, abstain: true)
  const tempInput = page.getByRole('textbox', { name: 'temperature' });
  await tempInput.fill('100.0');
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(linCard).toContainText('abstention gate: ABSTAIN (1/1: low_top_probability)', { timeout: 15000 });

  // Switch to NNLS deconvolution example and verify live browser WASM execution
  await page.getByRole('combobox', { name: 'Example' }).selectOption({ index: 1 });
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(linCard).toContainText('nnls', { timeout: 15000 });
  await expect(linCard).toContainText('Residual L2');
  await expect(linCard).toContainText('Scientific validation: not-provided');
});

test('shows live step completion progress bar when running a recipe', async ({ page }) => {
  await page.goto('/recipes/moonwater.fastq-qc-bundle/versions/1.0.0');
  await page.getByRole('button', { name: 'Run recipe' }).click();
  const liveProgress = page.getByTestId('recipe-live-progress');
  await expect(liveProgress).toBeVisible({ timeout: 15000 });
  await expect(liveProgress).toContainText('100%', { timeout: 15000 });
});

test('runs Goal 5 Wave C (bam-merge, bam-sort) and Goal 6 Phase 6.2 (tree-infer) live in Chrome WASM', async ({ page }) => {
  // 1. moonwater.bam-merge@0.1.0 (variadic moonwater-stream-v2 two-shard coordinate merge)
  await page.goto('/tools/moonwater.bam-merge/versions/0.1.0?tab=examples');
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15000 });
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible();

  // 2. moonwater.bam-sort@0.1.0 (coordinate sort + natural queryname sort)
  await page.goto('/tools/moonwater.bam-sort/versions/0.1.0?tab=examples');
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15000 });
  await page.getByRole('combobox', { name: 'Example' }).selectOption({ index: 1 });
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15000 });

  // 3. moonwater.tree-infer@0.1.0 (GBDT sigmoid PASS, missing-feature ABSTAIN gate, and RF vector-leaf)
  await page.goto('/tools/moonwater.tree-infer/versions/0.1.0?tab=examples');
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15000 });
  await expect(page.locator('main')).toContainText('"abstain":false');

  // Abstention gate example
  await page.getByRole('combobox', { name: 'Example' }).selectOption({ index: 1 });
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15000 });
  await expect(page.locator('main')).toContainText('"abstain":true');

  // Vector-leaf RF multiclass example
  await page.getByRole('combobox', { name: 'Example' }).selectOption({ index: 2 });
  await page.getByRole('button', { name: 'Run example', exact: true }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 15000 });
  await expect(page.locator('main')).toContainText('"link":"mean_proba"');
});

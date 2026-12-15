import { expect, test } from '@playwright/test';

test('builds a 2-step FASTA pipeline on /recipes/composer, runs it live in Chrome WASM, and exports canonical JSON + CLI', async ({ page }) => {
  await page.goto('/recipes/composer');
  await expect(page.getByRole('heading', { name: 'Visual Recipe Composer' })).toBeVisible();

  const validationStrip = page.getByTestId('composer-validation-strip');
  await expect(validationStrip).toContainText('Incompatible');
  await expect(validationStrip).toContainText('scientificValidation: not-provided');

  // 1. Add an external input port (defaults to FASTA) and two tool steps: seq-filter -> seq-stats.
  await page.getByRole('button', { name: 'Add input port' }).click();
  await expect(page.getByTestId('composer-input-node-input')).toBeVisible();

  await page.getByLabel('Select tool to add').selectOption('moonwater.seq-filter@1.0.0');
  await page.getByRole('button', { name: 'Add step' }).click();
  await expect(page.getByTestId('composer-step-node-seq_filter')).toBeVisible();

  await page.getByLabel('Select tool to add').selectOption('moonwater.seq-stats@1.0.0');
  await page.getByRole('button', { name: 'Add step' }).click();
  await expect(page.getByTestId('composer-step-node-seq_stats')).toBeVisible();

  // 2. Wire input -> seq_filter.sequences and seq_filter.filtered -> seq_stats.sequences via port handles.
  await page.getByTestId('port-out-input-input').click();
  await page.getByTestId('port-in-seq_filter-sequences').click();

  await page.getByTestId('port-out-seq_filter-filtered').click();
  await page.getByTestId('port-in-seq_stats-sequences').click();

  await page.getByRole('button', { name: 'Auto-layout' }).click();

  // 3. Live validation passes structurally while keeping scientificValidation: not-provided.
  await expect(validationStrip).toContainText('Compatible');
  await expect(validationStrip).toContainText('topology: linear');
  await expect(validationStrip).toContainText('scientificValidation: not-provided');
  await expect(page.getByTestId('composer-validation-ok')).toBeVisible();

  // 4. Execute live in Chrome WASM on pasted FASTA input.
  const fastaInput = '>seq1\nACGTACGT\n>seq2\nGGCC\n';
  await page.getByLabel('Composer input input').fill(fastaInput);
  await page.getByRole('button', { name: 'Run composed recipe' }).click();

  await expect(page.getByTestId('composer-run-status')).toHaveText(/Completed 2 steps/);

  const finalOutput = page.getByLabel('Composer final output');
  await expect(finalOutput).toContainText('"recordCount":2');
  await expect(finalOutput).toContainText('"totalBases":12');
  await expect(finalOutput).toContainText('"gcBases":8');
  await expect(page.getByRole('button', { name: /Download receipt/ })).toBeVisible();

  // 5. Inspect exported canonical Recipe JSON and copyable CLI command.
  await page.getByRole('tab', { name: 'Export JSON & CLI' }).click();

  const exportedJson = page.getByLabel('Exported recipe JSON');
  await expect(exportedJson).toContainText('"moonwater.seq-filter"');
  await expect(exportedJson).toContainText('"moonwater.seq-stats"');
  await expect(exportedJson).toContainText('"composition": "compatible"');
  await expect(exportedJson).toContainText('"scientificValidation": "not-provided"');

  const cliCommand = page.getByLabel('Exported CLI command');
  await expect(cliCommand).toContainText('moonwater run-recipe');
  await expect(cliCommand).toContainText('--input sequences.fasta');
  await expect(cliCommand).toContainText('--receipt receipt.json');
});

test('clones multi-port DAG clinical-panel-vcf-qc into composer and flags intentional format mismatches', async ({ page }) => {
  await page.goto('/recipes/moonwater.clinical-panel-vcf-qc/versions/1.0.0');
  await page.getByRole('link', { name: 'Clone in Composer' }).click();

  await expect(page).toHaveURL(/\/recipes\/composer\?from=moonwater\.clinical-panel-vcf-qc/);
  await expect(page.getByRole('heading', { name: 'Visual Recipe Composer' })).toBeVisible();

  // Verify all 2 external inputs and 4 step nodes render with Compatible DAG status.
  await expect(page.getByTestId('composer-input-node-variants')).toBeVisible();
  await expect(page.getByTestId('composer-input-node-panel')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-filter_vcf')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-merge_panel')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-intersect')).toBeVisible();
  await expect(page.getByTestId('composer-step-node-stats')).toBeVisible();

  const validationStrip = page.getByTestId('composer-validation-strip');
  await expect(validationStrip).toContainText('Compatible');
  await expect(validationStrip).toContainText('topology: dag');
  await expect(validationStrip).toContainText('scientificValidation: not-provided');

  // Verify ADR-0011 multi-port CLI flags in Export tab.
  await page.getByRole('tab', { name: 'Export JSON & CLI' }).click();
  const cliCommand = page.getByLabel('Exported CLI command');
  await expect(cliCommand).toContainText('--input-port variants=');
  await expect(cliCommand).toContainText('--input-port panel=');
  await expect(cliCommand).toContainText('--receipt receipt.json');

  // Compatible wires render cleanly at rest without midpoint pills/buttons.
  await expect(page.getByTestId('composer-edge-warning-in:panel->merge_panel.intervals')).toHaveCount(0);
  await expect(page.getByTestId('composer-edge-remove-in:panel->merge_panel.intervals')).toHaveCount(0);

  // Introduce an intentional format mismatch: change `panel` input format from BED3+ to FASTA.
  await page.getByTestId('composer-input-node-panel').click();
  await expect(page.getByTestId('inspector-input-node')).toBeVisible();
  await page.getByLabel('BED3+').click();
  await page.getByLabel('FASTA').click();

  // Compatibility strip and compact midpoint warning badge must immediately flag the mismatch, and block WASM execution.
  await expect(validationStrip).toContainText('Incompatible');
  await expect(page.getByTestId('composer-validation-issues')).toContainText(/Format mismatch/i);
  await expect(page.getByTestId('composer-edge-warning-in:panel->merge_panel.intervals')).toBeVisible();

  // Clicking the warning badge selects the edge and reveals the compact midpoint disconnect button.
  await page.getByTestId('composer-edge-warning-in:panel->merge_panel.intervals').click();
  await expect(page.getByTestId('composer-edge-remove-in:panel->merge_panel.intervals')).toBeVisible();

  await page.getByRole('tab', { name: 'Run locally (WASM)' }).click();
  await expect(page.getByTestId('composer-runner-blocked')).toBeVisible();

  // Restore matching target format via inspector helper and confirm Compatible + clean wire return.
  await page.getByTestId('composer-input-node-panel').click();
  await page.getByRole('button', { name: 'Match target' }).click();
  await expect(validationStrip).toContainText('Compatible');
  await expect(page.getByTestId('composer-validation-ok')).toBeVisible();
  await expect(page.getByTestId('composer-edge-warning-in:panel->merge_panel.intervals')).toHaveCount(0);
});

test('visualizes placement-aware execution waves and structural byte-packet flow simulation', async ({ page }) => {
  await page.goto('/recipes/moonwater.clinical-panel-vcf-qc/versions/1.0.0');
  await expect(page.getByTestId('recipe-dataflow-plan')).toContainText('2 execution waves');

  await page.getByRole('link', { name: 'Clone in Composer' }).click();
  await expect(page).toHaveURL(/\/recipes\/composer\?from=moonwater\.clinical-panel-vcf-qc/);

  await expect(page.getByTestId('composer-step-wave-merge_panel')).toHaveText('W0');
  await expect(page.getByTestId('composer-step-wave-intersect')).toHaveText('W1');
  await expect(page.getByTestId('composer-step-wave-filter_vcf')).toHaveText('W1');
  await expect(page.getByTestId('composer-step-wave-stats')).toHaveText('W1');

  await page.getByTestId('composer-simulate-flow-toggle').click();
  await expect(page.getByTestId('composer-flow-mode-badge')).toContainText('Simulated flow · structural preview');

  await page.getByTestId('composer-sim-step').click();
  expect(await page.getByTestId('composer-flow-packet').count()).toBeGreaterThan(0);
});

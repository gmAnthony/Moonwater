import { expect, test } from '@playwright/test';

test('inspects all ten Lean 4 proof files on /about/validation/formal with GitHub source and CI links', async ({ page }) => {
  await page.goto('/about/validation/formal');

  await expect(page.getByRole('heading', { level: 1, name: 'Formal verification (Lean 4)' })).toBeVisible();
  await expect(page.getByRole('heading', { level: 2, name: 'Inspectable Lean 4 Proof Source' })).toBeVisible();

  const proofTabs = page.getByTestId('formal-proof-tabs');
  await expect(proofTabs).toBeVisible();
  await expect(proofTabs).toContainText('Specification proofs (Lean 4 · Tier 2a)');
  await expect(proofTabs).toContainText('zero sorry · lean 4.36.0');
  await expect(proofTabs.locator('a[href="https://github.com/gmAnthony/Moonwater/actions/workflows/formal.yml"]')).toBeVisible();

  // Default tab: VcfNormalize.lean
  const vcfSource = page.getByLabel('Lean 4 proof source for VcfNormalize.lean');
  await expect(vcfSource).toBeVisible();
  await expect(vcfSource).toContainText('theorem normalize_preserves_haplotype');
  await expect(proofTabs.getByRole('link', { name: 'GitHub', exact: true })).toHaveAttribute(
    'href',
    'https://github.com/gmAnthony/Moonwater/blob/main/formal/lean/Moonwater/VcfNormalize.lean',
  );
  await expect(proofTabs.getByRole('button', { name: 'Copy' })).toBeVisible();
  await expect(proofTabs.getByRole('button', { name: 'Download .lean' })).toBeVisible();

  // Switch to IntervalAlgebra.lean
  await proofTabs.getByRole('tab', { name: 'IntervalAlgebra.lean' }).click();
  const intervalSource = page.getByLabel('Lean 4 proof source for IntervalAlgebra.lean');
  await expect(intervalSource).toBeVisible();
  await expect(intervalSource).toContainText('theorem mem_complementSorted');

  // Switch to ParallelMonoid.lean
  await proofTabs.getByRole('tab', { name: 'ParallelMonoid.lean' }).click();
  const parallelSource = page.getByLabel('Lean 4 proof source for ParallelMonoid.lean');
  await expect(parallelSource).toBeVisible();
  await expect(parallelSource).toContainText('theorem reduceChunked_eq_reduceSerial');

  // Switch to RecipeDag.lean
  await proofTabs.getByRole('tab', { name: 'RecipeDag.lean' }).click();
  const dagSource = page.getByLabel('Lean 4 proof source for RecipeDag.lean');
  await expect(dagSource).toBeVisible();
  await expect(dagSource).toContainText('theorem stagedEval_all_inputs_ready');

  // Switch to ModPileupMonoid.lean
  await proofTabs.getByRole('tab', { name: 'ModPileupMonoid.lean' }).click();
  const modSource = page.getByLabel('Lean 4 proof source for ModPileupMonoid.lean');
  await expect(modSource).toBeVisible();
  await expect(modSource).toContainText('theorem mergeChunked_eq_mergeBatches');

  // Switch to GenomicIndex.lean
  await proofTabs.getByRole('tab', { name: 'GenomicIndex.lean' }).click();
  const idxSource = page.getByLabel('Lean 4 proof source for GenomicIndex.lean');
  await expect(idxSource).toBeVisible();
  await expect(idxSource).toContainText('theorem reg2bins_overlap_sound');

  // Switch to ParallelBgzf.lean
  await proofTabs.getByRole('tab', { name: 'ParallelBgzf.lean' }).click();
  const bgzfSource = page.getByLabel('Lean 4 proof source for ParallelBgzf.lean');
  await expect(bgzfSource).toBeVisible();
  await expect(bgzfSource).toContainText('theorem compressParallel_eq_compressSerial');

  // Switch to SequenceTransforms.lean
  await proofTabs.getByRole('tab', { name: 'SequenceTransforms.lean' }).click();
  const seqTransformsSource = page.getByLabel('Lean 4 proof source for SequenceTransforms.lean');
  await expect(seqTransformsSource).toBeVisible();
  await expect(seqTransformsSource).toContainText('theorem revcomp_involutive');

  // Switch to CodecAndMetrics.lean
  await proofTabs.getByRole('tab', { name: 'CodecAndMetrics.lean' }).click();
  const codecSource = page.getByLabel('Lean 4 proof source for CodecAndMetrics.lean');
  await expect(codecSource).toBeVisible();
  await expect(codecSource).toContainText('theorem vcfConcordance_f1_bounds');

  // Switch to ExternalSortMerge.lean
  await proofTabs.getByRole('tab', { name: 'ExternalSortMerge.lean' }).click();
  const sortMergeSource = page.getByLabel('Lean 4 proof source for ExternalSortMerge.lean');
  await expect(sortMergeSource).toBeVisible();
  await expect(sortMergeSource).toContainText('theorem externalSort_spill_fanin_eq');

  // Switch to TreeInference.lean
  await proofTabs.getByRole('tab', { name: 'TreeInference.lean' }).click();
  const treeSource = page.getByLabel('Lean 4 proof source for TreeInference.lean');
  await expect(treeSource).toBeVisible();
  await expect(treeSource).toContainText('theorem abstention_monotone');

  // Switch to VerifyAxioms.lean
  await proofTabs.getByRole('tab', { name: 'VerifyAxioms.lean' }).click();
  const axiomsSource = page.getByLabel('Lean 4 proof source for VerifyAxioms.lean');
  await expect(axiomsSource).toBeVisible();
  await expect(axiomsSource).toContainText('#print axioms');
  await expect(proofTabs).toContainText('123 / 123 theorems audited');
});

test('shows collapsed Lean 4 specification proofs card on moonwater.vcf-normalize validation tab and expands source', async ({ page }) => {
  await page.goto('/tools/moonwater.vcf-normalize?tab=validation');

  const card = page.getByTestId('tool-formal-proof-card');
  await expect(card).toBeVisible();
  await expect(card.getByRole('heading', { name: 'Specification proofs (Lean 4 · Tier 2a)' })).toBeVisible();
  await expect(card).toContainText('zero sorry · lean 4.36.0');
  await expect(card).toContainText('normalize_preserves_haplotype');

  // Source viewer must be collapsed initially
  const sourcePre = page.getByLabel('Lean 4 proof source for VcfNormalize.lean');
  await expect(sourcePre).toHaveCount(0);

  // Expand inline Lean 4 proof source
  await card.getByRole('button', { name: /View Lean 4 proof source/ }).click();
  await expect(sourcePre).toBeVisible();
  await expect(sourcePre).toContainText('theorem normalize_preserves_haplotype');

  // Verify offline Copy, Download .lean, and GitHub controls exist
  await expect(card.getByRole('link', { name: 'GitHub' })).toHaveAttribute(
    'href',
    'https://github.com/gmAnthony/Moonwater/blob/main/formal/lean/Moonwater/VcfNormalize.lean',
  );
  await expect(card.getByRole('button', { name: 'Copy' })).toBeVisible();
  await expect(card.getByRole('button', { name: 'Download .lean' })).toBeVisible();

  // Internal link to full formal verification page
  await expect(card.getByRole('link', { name: 'Read the formal verification page →' })).toHaveAttribute(
    'href',
    '/about/validation/formal',
  );
});

test('shows Lean 4 specification proofs across moonwater.bed-merge, moonwater.mod-pileup-merge, and moonwater.seq-detect', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-merge?tab=validation');

  const bedMergeCard = page.getByTestId('tool-formal-proof-card');
  await expect(bedMergeCard).toBeVisible();
  await expect(bedMergeCard).toContainText('mergeSorted_canonical');
  await expect(bedMergeCard).toContainText('IntervalAlgebra.lean');

  // Intraoperative methylation monoid proof card
  await page.goto('/tools/moonwater.mod-pileup-merge?tab=validation');
  const modCard = page.getByTestId('tool-formal-proof-card');
  await expect(modCard).toBeVisible();
  await expect(modCard).toContainText('mergeChunked_eq_mergeBatches');
  await expect(modCard).toContainText('ModPileupMonoid.lean');

  // Wave 2 full-catalog coverage: seq-detect now displays SequenceTransforms.lean proof card
  await page.goto('/tools/moonwater.seq-detect?tab=validation');
  const seqDetectCard = page.getByTestId('tool-formal-proof-card');
  await expect(seqDetectCard).toBeVisible();
  await expect(seqDetectCard).toContainText('seqDetect_classify_exclusive');
  await expect(seqDetectCard).toContainText('SequenceTransforms.lean');
});

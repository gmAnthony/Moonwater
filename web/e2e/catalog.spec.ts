import { createHash } from 'node:crypto';
import { expect, test, type Page, type Request } from '@playwright/test';

const census = '/tools/dev.byte-census/versions/0.1.0';

test.beforeEach(async ({ page }) => {
  const wasm: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('.wasm')) wasm.push(request.url());
  });
  await page.goto('/tools');
  await expect(page.getByRole('heading', { name: 'Tools' })).toBeVisible();
  expect(wasm, 'catalog load must not fetch a WASM module').toEqual([]);
});

test('restores search and filters from the URL and clears an empty result', async ({ page }) => {
  await page.locator('#catalog-search').fill('window');
  await expect(page).toHaveURL(/q=window/);
  await expect(page.getByRole('link', { name: 'Window count fixture' }).first()).toBeVisible();
  await expect(page.getByRole('link', { name: 'Byte census calibration' })).toHaveCount(0);
  await page.locator('#filter-maturity').selectOption('planned');
  await expect(page).toHaveURL(/maturity=planned/);
  await expect(page.getByText('No tools match these filters.')).toHaveCount(2);
  await page.getByRole('button', { name: 'Clear filters' }).click();
  await expect(page).not.toHaveURL(/q=|maturity=/);
  await expect(page.getByRole('link', { name: 'Byte census calibration' }).first()).toBeVisible();
  await page.goto('/tools?q=zzzz-no-tool');
  await expect(page.getByText('No tools match these filters.')).toHaveCount(2);
});

test('pins a version and keeps a deprecated record from offering a download', async ({ page }) => {
  await page.goto('/tools/dev.byte-census');
  await expect(page.getByText('Default version 0.1.0')).toBeVisible();
  await page.getByRole('link', { name: 'Open the pinned version' }).click();
  await expect(page).toHaveURL(/\/tools\/dev\.byte-census\/versions\/0\.1\.0/);
  await expect(page.getByText('Pinned version 0.1.0')).toBeVisible();
  await page.locator('#version-switch').selectOption('0.0.1');
  await expect(page.getByText('Pinned version 0.0.1')).toBeVisible();
  await expect(page.getByText('Deprecated.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Run example' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Read contract' })).toBeVisible();
  await page.getByRole('tab', { name: 'downloads' }).click();
  await expect(page.getByText('Public distribution is disabled until redistribution is reviewed.')).toBeVisible();
  await expect(page.getByRole('link', { name: /Download/ })).toHaveCount(0);
});

test('offers Read contract for a planned tool and a recorded fixture', async ({ page }) => {
  await page.getByRole('table').getByRole('link', { name: 'Plan-only reader fixture' }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { name: 'Plan-only reader fixture' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Run example' })).toHaveCount(0);
  await expect(page.getByRole('link', { name: /Download/ })).toHaveCount(0);
  await page.getByRole('button', { name: 'Read contract' }).focus();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/tab=contract/);
  await page.goto('/tools/fixture.window-count/versions/0.1.0?tab=validation');
  await expect(page.getByText('Component conformance: passed-with-documented-divergences.')).toBeVisible();
  await expect(page.getByText('Not scientifically validated.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Run example' })).toHaveCount(0);
});

test('runs the exact example, invalidates a parameter edit, and shows a mismatch', async ({ page }) => {
  await page.goto(`${census}?tab=examples&example=ex-census-exact`);
  await page.getByRole('textbox', { name: 'label' }).fill('edited');
  await expect(page.getByText('Comparison not applicable.')).toBeVisible();
  expect(page.url()).not.toContain('edited');
  await expect.poll(() => page.evaluate(() => localStorage.length + sessionStorage.length)).toBe(0);
  await page.getByRole('button', { name: 'Reset example' }).click();
  await expect(page.getByText('Comparison not applicable.')).toHaveCount(0);
  await page.getByRole('button', { name: 'Run example' }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByRole('button', { name: 'Run example' })).toBeFocused();
  await expect(page.getByLabel('Observed output')).toContainText('"byteLength":3');
  await page.locator('#example-select').selectOption({ label: 'Deliberate byteLength mismatch' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison failed/);
  await expect(page.getByRole('cell', { name: '/byteLength' })).toBeVisible();
  await expect(page.getByRole('cell', { name: '999' })).toBeVisible();
  await expect(page.getByRole('cell', { name: '3', exact: true })).toBeVisible();
});

test('keeps an unimplemented policy and a scientific input error distinct from a trap', async ({ page }) => {
  await page.goto(`${census}?tab=examples&example=ex-census-uncompared`);
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison unavailable/);
  await expect(page.getByRole('status')).not.toHaveText(/Comparison passed/);
  await page.locator('#example-select').selectOption({ label: 'Empty input rejected' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error\./);
  await page.locator('#example-select').selectOption({ label: 'WASM trap' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/WASM trap\./);
});

test('cancels a running worker without further network requests', async ({ page }) => {
  const during: string[] = [];
  const onRequest = (request: Request) => during.push(request.url());
  await page.goto(`${census}?tab=examples&example=ex-census-cancel`);
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText('Running in a worker.');
  page.on('request', onRequest);
  await page.getByRole('button', { name: 'Show raw metadata' }).click();
  await expect(page.locator('#raw-metadata')).toContainText('dev.byte-census');
  await expect(page.getByRole('status')).toHaveText('Running in a worker.');
  expect(during).toEqual([]);
  await page.getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByRole('status')).toHaveText('Canceled. The worker was terminated.');
  await page.waitForTimeout(400);
  await expect(page.getByRole('status')).toHaveText('Canceled. The worker was terminated.');
  page.off('request', onRequest);
});

test('terminates the timeout probe', async ({ page }) => {
  await page.goto(`${census}?tab=examples&example=ex-census-timeout`);
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText('Timed out. The worker was terminated.', { timeout: 20_000 });
});

test('refuses a fixture whose bytes do not match the catalog hash', async ({ page }) => {
  await page.goto(`${census}?tab=examples&example=ex-census-exact`);
  await expect(page.getByLabel('Observed output')).toBeVisible();
  await page.route('**/fixture-abc.txt', (route) => route.fulfill({
    status: 200,
    contentType: 'text/plain',
    body: 'xyz',
  }));
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Asset hash does not match the catalog\. Execution was not started\./);
});

test('download hash matches the hash shown for module.wasm', async ({ page }) => {
  await page.goto(`${census}?tab=downloads`);
  const card = page.locator('article').filter({ hasText: 'module.wasm' });
  const shown = (await card.innerText()).match(/[a-f0-9]{64}/)?.[0];
  expect(shown).toBeTruthy();
  const response = await page.request.get('/catalog/assets/dev.byte-census/0.1.0/module.wasm');
  expect(response.ok()).toBe(true);
  const hash = createHash('sha256').update(Buffer.from(await response.body())).digest('hex');
  expect(hash).toBe(shown);
  expect(response.headers()['content-security-policy']).toContain("default-src 'self'");
  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('link', { name: 'Download module.wasm' }).click();
  expect((await downloadPromise).suggestedFilename()).toBe('module.wasm');
});

test('preview sends the execution content security policy', async ({ page }) => {
  const response = await page.goto('/about/validation');
  expect(response?.headers()['content-security-policy']).toContain("connect-src 'self'");
  expect(response?.headers()['content-security-policy']).toContain("worker-src 'self'");
  expect(response?.headers()['content-security-policy']).toContain('wasm-unsafe-eval');
  expect(response?.headers()['referrer-policy']).toBe('no-referrer');
  expect(response?.headers()['x-content-type-options']).toBe('nosniff');
  await expect(page.getByText('Google Chrome 156.0.8078.47')).toBeVisible();
});

test('shows a recipe without a compiled download', async ({ page }) => {
  await page.goto('/recipes/fixture.linear-notes/versions/0.1.0');
  await expect(page.getByRole('heading', { name: 'Linear notes fixture' })).toBeVisible();
  await expect(page.getByText('Scientific validation: not-provided.')).toBeVisible();
  await expect(page.getByText('No build service is configured. Download compiled pipeline is not available.')).toBeVisible();
  await expect(page.getByRole('link', { name: /compiled/i })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Download recipe JSON' })).toBeVisible();
});

test('reports a failed catalog fetch and a failed validation separately from a ready catalog', async ({ page }) => {
  await page.route('**/catalog/snapshot.json', (route) => route.abort());
  await page.goto('/tools');
  await expect(page.getByRole('alert')).toContainText('Catalog failed to load.');
  await page.unroute('**/catalog/snapshot.json');
  await page.route('**/catalog/snapshot.json', (route) => route.fulfill({
    status: 200,
    contentType: 'application/json',
    body: JSON.stringify({ schemaVersion: 'nope' }),
  }));
  await page.goto('/tools');
  await expect(page.getByRole('alert')).toContainText('Catalog failed to load.');
  await expect(page.getByRole('alert')).toContainText('schemaVersion');
});

test.describe('narrow layout', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('collapses the catalog until it is opened', async ({ page }) => {
    await expect(page.locator('#catalog-search')).toBeHidden();
    await page.locator('#main').getByRole('button', { name: 'Show catalog' }).click();
    await expect(page.locator('#catalog-search')).toBeVisible();
    await page.locator('#main').getByRole('button', { name: 'Hide catalog' }).click();
    await expect(page.locator('#catalog-search')).toBeHidden();
  });
});

test('moves tool sections with the keyboard', async ({ page }) => {
  await openCensus(page);
  await page.getByRole('tab', { name: 'overview' }).focus();
  await page.keyboard.press('ArrowRight');
  await expect(page).toHaveURL(/tab=contract/);
  await expect(page.getByRole('tab', { name: 'contract' })).toBeFocused();
});

test('runs moonwater.seq-stats in the browser and exposes copyable Rust source', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-stats/versions/1.0.0?tab=contract');
  await expect(page.getByRole('heading', { name: 'Complexity' })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'O(B + R_long log D_long + min(L_max_seq, 65_536))' })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'O(L_max + min(L_max_seq, 65_536) + D_long)' })).toBeVisible();

  await page.getByRole('tab', { name: 'source' }).click();
  await expect(page.getByRole('heading', { name: 'Sequence stats' })).toBeVisible();
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('#![forbid(unsafe_code)]');
  await expect(page.getByRole('button', { name: 'Copy source' })).toBeEnabled();

  await page.getByRole('tab', { name: 'examples' }).click();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('"n50":8');
  await expect(page.getByLabel('Observed output')).toContainText('"gcBases":8');

  await page.locator('#example-select').selectOption({ label: 'Multi-read sample with empty read (FASTQ)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('"emptyRecordCount":1');

  await page.locator('#example-select').selectOption({ label: 'Malformed FASTQ length mismatch (rejected)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error\./);
});

test('explains complexity in plain language with the formulas in a tooltip', async ({ page }) => {
  const summary = page.getByRole('table').getByRole('link', { name: 'Single streaming pass; memory bounded by the longest record' }).first();
  await summary.hover();
  await expect(page.getByRole('tooltip')).toContainText('B = total input bytes');
  await summary.click();
  await expect(page).toHaveURL(/tab=contract/);
  await expect(page.getByRole('heading', { name: 'Complexity' })).toBeVisible();
});

test('shows input and output types on the overview and links them to the contract', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-detect');
  const outputs = page.getByRole('link', { name: /^Outputs detection moonwater\.seq-detect\.result v1$/ });
  await expect(outputs).toBeVisible();
  await expect(page.getByText('Scientific validation', { exact: true })).toHaveCount(0);
  await outputs.click();
  await expect(page).toHaveURL(/tab=contract/);
});

test('summarizes measured benchmarks in one table with the setup collapsed', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-detect?tab=benchmarks');
  const table = page.getByRole('table', { name: 'Measured benchmarks' });
  await expect(table.getByRole('row')).toHaveCount(6);
  await expect(table.getByRole('row', { name: /large FASTA Native CLI 32\.2 MB/ })).toContainText('n/a');
  await expect(page.getByText('Measured benchmark', { exact: true })).toHaveCount(0);
  await expect(page.getByText('cargo build --release', { exact: false })).toHaveCount(0);
  await page.getByRole('button', { name: 'How this was measured' }).click();
  await expect(page.getByText(/cargo build --release \(opt-level=z/).first()).toBeVisible();

  await page.goto('/tools/moonwater.seq-filter?tab=benchmarks');
  const filterTable = page.getByRole('table', { name: 'Measured benchmarks' });
  await expect(filterTable.getByRole('row', { name: /FASTQ.*Native CLI/ })).toContainText(/\d+ MB\/s/);
  await expect(filterTable.getByRole('row', { name: /FASTA.*Browser \(WASM\)/ })).toContainText(/\d+ MB\/s/);
});

test('runs moonwater.seq-filter in the browser and displays the filter-and-stats recipe', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-filter/versions/1.0.0?tab=contract');
  await expect(page.getByRole('heading', { name: 'Complexity' })).toBeVisible();

  await expect(page.getByRole('cell', { name: 'O(B)' })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'O(L_max)' })).toBeVisible();

  await page.getByRole('tab', { name: 'source' }).click();
  await expect(page.getByRole('heading', { name: 'Sequence filter' })).toBeVisible();
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('pub fn filter_sequences');
  await expect(page.getByRole('button', { name: 'Copy source' })).toBeEnabled();

  await page.getByRole('tab', { name: 'examples' }).click();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('>contig2');
  await expect(page.getByLabel('Observed output')).toContainText('>contig5');

  await page.locator('#example-select').selectOption({ label: 'Filter reads >= 5 bp with <= 2 N bases (FASTQ)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('@read1');

  await page.goto('/recipes/moonwater.filter-and-stats/versions/1.0.0');
  await expect(page.getByRole('heading', { name: 'Filter sequences and summarize' })).toBeVisible();
  await expect(page.getByText('filter.filtered → stats.sequences')).toBeVisible();
  await expect(page.getByText('Scientific validation: not-provided.')).toBeVisible();
});

test('runs multi-input moonwater.bed-intersect (moonwater-abi-v2) live in Chrome across all three modes', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-intersect/versions/1.0.0?tab=contract');
  await expect(page.getByRole('heading', { name: 'BED interval intersect' })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'a', exact: true })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'b', exact: true })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'O(B_a + B_b + N_a log N_a + N_b log N_b)' })).toBeVisible();

  await page.getByRole('tab', { name: 'source' }).click();
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('#![forbid(unsafe_code)]');
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('pub fn intersect_intervals');

  await page.getByRole('tab', { name: 'examples' }).click();
  await expect(page.getByTestId('tool-input-port-a')).toBeVisible();
  await expect(page.getByTestId('tool-input-port-b')).toBeVisible();

  // 1. Default mode=intersect
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('chr1\t12\t18');
  await expect(page.getByLabel('Observed output')).toContainText('chr2\t60\t80');

  // 2. Switch mode parameter to keep-a -> automatically matches published keep-a golden
  await page.getByRole('combobox', { name: 'mode' }).selectOption('keep-a');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('chr1\t10\t20');
  await expect(page.getByLabel('Observed output')).toContainText('chr2\t50\t80');

  // 3. Switch mode parameter to exclude-a -> automatically matches published exclude-a golden
  await page.getByRole('combobox', { name: 'mode' }).selectOption('exclude-a');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('chr1\t30\t40');
  await expect(page.getByLabel('Observed output')).toContainText('chr10\t5\t15');

  // 4. Select malformed inverted interval example -> Scientific input error
  await page.locator('#example-select').selectOption({ label: 'Inverted interval [50, 30) on port a (rejected)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error\./);
});

test('runs multi-input moonwater.vcf-bed-intersect (moonwater-abi-v2) live in Chrome with keep, exclude, and chrom mismatch guardrail', async ({ page }) => {
  await page.goto('/tools/moonwater.vcf-bed-intersect/versions/1.0.0?tab=contract');
  await expect(page.getByRole('heading', { name: 'VCF × BED interval intersect' })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'regions', exact: true })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'variants', exact: true })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'O(B_v + B_r + N_r log N_r + N_v log N_r)' })).toBeVisible();

  await page.getByRole('tab', { name: 'source' }).click();
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('#![forbid(unsafe_code)]');
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('pub fn intersect_vcf_bed');

  await page.getByRole('tab', { name: 'examples' }).click();
  await expect(page.getByTestId('tool-input-port-regions')).toBeVisible();
  await expect(page.getByTestId('tool-input-port-variants')).toBeVisible();

  // 1. Default mode=keep (catches 3-bp deletion rs_del3 overlapping BED [11, 25))
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('rs_del3');
  await expect(page.getByLabel('Observed output')).toContainText('rs_mito');

  // 2. Switch mode parameter to exclude -> automatically matches published exclude golden
  await page.getByRole('combobox', { name: 'mode' }).selectOption('exclude');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('rs_bookend_left');
  await expect(page.getByLabel('Observed output')).toContainText('rs_unlisted_chrom');

  // 3. Select mismatched chromosome example (chr1 vs 1 / chrM vs MT) -> Scientific input error (chrom_naming_mismatch)
  await page.locator('#example-select').selectOption({ label: 'Silent chromosome mismatch chr1 vs 1 / chrM vs MT (rejected)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error\./);
  await expect(page.getByText('chrom_naming_mismatch', { exact: false })).toBeVisible();
});

test('runs multi-input moonwater.fastq-pair-check (moonwater-abi-v2) live in Chrome across sync, report, and reject policies', async ({ page }) => {
  await page.goto('/tools/moonwater.fastq-pair-check/versions/1.0.0?tab=contract');
  await expect(page.getByRole('heading', { name: 'Paired-end FASTQ pair check' })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'r1', exact: true })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'r2', exact: true })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'O(B_1 + B_2)' })).toBeVisible();
  await expect(page.getByRole('cell', { name: 'O(L_max)' })).toBeVisible();

  await page.getByRole('tab', { name: 'source' }).click();
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('#![forbid(unsafe_code)]');
  await expect(page.getByLabel('Source code for lib.rs')).toContainText('pub fn check_fastq_pairs');

  await page.getByRole('tab', { name: 'examples' }).click();
  await expect(page.getByTestId('tool-input-port-r1')).toBeVisible();
  await expect(page.getByTestId('tool-input-port-r2')).toBeVisible();

  // 1. Default synchronized R1/R2 example -> Comparison passed
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('"synchronized":true');
  await expect(page.getByLabel('Observed output')).toContainText('"matchedPairs":3');

  // 2. Desynchronized R1/R2 under mismatchPolicy=report -> Comparison passed
  await page.locator('#example-select').selectOption({ label: 'Desynchronized R1/R2 with ID mismatch & swapped mate (mismatchPolicy=report)' });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByLabel('Observed output')).toContainText('"synchronized":false');
  await expect(page.getByLabel('Observed output')).toContainText('"mismatchCount":2');

  // 3. Switch mismatchPolicy to reject -> Scientific input error (pair_mismatch)
  await page.getByRole('combobox', { name: 'mismatchPolicy' }).selectOption('reject');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Scientific input error\./);
  await expect(page.getByText('pair_mismatch', { exact: false })).toBeVisible();
});

test('publishes the Roadmap, Decisions, Constitution, and Differential Report with public GitHub and package links', async ({ page }) => {
  await page.goto('/tools');
  await expect(page.getByRole('banner').getByRole('link', { name: 'GitHub' })).toHaveAttribute(
    'href',
    'https://github.com/gmAnthony/Moonwater',
  );
  const projectLinks = page.getByRole('navigation', { name: 'Project links' });
  await expect(projectLinks.getByRole('link', { name: 'Releases & SHA256SUMS' })).toHaveAttribute(
    'href',
    'https://github.com/gmAnthony/Moonwater/releases',
  );
  await expect(projectLinks.getByRole('link', { name: 'npm (@moonwater/wasm)' })).toHaveAttribute(
    'href',
    'https://www.npmjs.com/package/@moonwater/wasm',
  );
  await expect(projectLinks.getByRole('link', { name: 'PyPI (moonwater)' })).toHaveAttribute(
    'href',
    'https://pypi.org/project/moonwater/',
  );

  // The roadmap's "usable today" workflows live on the roadmap only, not repeated on the tools page.
  await expect(page.getByTestId('catalog-workflow-quickstarts')).toHaveCount(0);

  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Roadmap' }).click();
  await expect(page).toHaveURL(/\/about\/roadmap$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Roadmap' })).toBeVisible();
  await expect(page.getByTestId('roadmap-posture-callout')).toContainText('last-mile usefulness');
  await expect(page.getByTestId('roadmap-usable-today')).toBeVisible();
  await expect(page.getByTestId('roadmap-horizons')).toContainText('Evidence-Grade Performance at Real Scale');
  await expect(page.getByTestId('roadmap-horizons')).toContainText('Specialization-Driven Speed Within the Constitution');
  await expect(page.getByTestId('roadmap-horizons')).toContainText('Fused Multi-Tool Execution');
  await expect(page.getByTestId('roadmap-horizons')).toContainText('Full-Catalog Verification and Continuous Evidence');
  await expect(page.getByTestId('roadmap-horizons')).toContainText('Long-Read and Oncology Pipeline Plumbing Completeness');
  await expect(page.getByTestId('roadmap-horizons')).toContainText('Zero-Upload Edge Oncology Workbench and Additive BYOW Inference');
  await expect(
    page.getByTestId('roadmap-horizons').getByRole('link', { name: 'Tracked issues' }).first(),
  ).toHaveAttribute('href', 'https://github.com/gmAnthony/Moonwater/milestone/1');
  await expect(page.getByTestId('roadmap-graduation-tracker')).toContainText('bed-subtract');
  await expect(page.getByTestId('roadmap-graduation-tracker')).toContainText('fasta-index');
  await expect(page.getByTestId('roadmap-graduation-tracker')).toContainText('@0.1.0');
  await expect(page.getByTestId('roadmap-graduation-tracker')).toContainText('ADR-0033');
  await expect(page.getByTestId('roadmap-graduation-tracker')).not.toContainText('bam-cat');
  await expect(page.getByTestId('roadmap-graduation-tracker')).not.toContainText('bam-index');
  await expect(page.getByTestId('roadmap-graduation-tracker')).not.toContainText('mlp-infer');
  await expect(page.getByRole('navigation', { name: 'On this page' })).toBeVisible();
  await expect(page.getByRole('heading', { name: /Scope, Verification Philosophy/ })).toBeVisible();
  await expect(page.getByRole('heading', { name: /How We Track Work/ })).toBeVisible();
  await expect(page.getByRole('heading', { name: /Goal 3 — Fused Multi-Tool Execution/ })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Explicit Non-Goals' })).toBeVisible();
  await expect(page.getByText('Benchmarked', { exact: false }).first()).toBeVisible();
  await expect(page.getByText('moonwater.redact', { exact: false }).first()).toBeVisible();
  await expect(page.getByText('vcf-normalize', { exact: false }).first()).toBeVisible();

  // ADR links inside Roadmap navigate internally to /about/decisions/:slug
  await page.getByRole('link', { name: 'ADR-0008' }).first().click();
  await expect(page).toHaveURL(/\/about\/decisions\/0008-self-certifying-provenance-receipts$/);
  await expect(page.getByRole('heading', { level: 1, name: /Self-Certifying Execution Provenance Receipts/ })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Anthony Miller' })).toHaveAttribute('href', 'https://github.com/gmAnthony');

  // Decisions index lists all ADRs cleanly
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Decisions' }).click();
  await expect(page).toHaveURL(/\/about\/decisions$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Architecture decisions' })).toBeVisible();
  await expect(page.getByText('ADR-0001')).toBeVisible();
  await expect(page.getByText('ADR-0009')).toBeVisible();
  await page.getByRole('link', { name: /ADR-0001/ }).click();
  await expect(page).toHaveURL(/\/about\/decisions\/0001-licensing-source-model-and-first-tool$/);
  await expect(page.getByText(/\bALMA\b/)).toHaveCount(0);

  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Constitution' }).click();
  await expect(page).toHaveURL(/\/about\/constitution$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Constitution' })).toBeVisible();
  await expect(page.getByText('Version 0.6', { exact: false }).first()).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Purpose' })).toBeVisible();
  await expect(page.getByText(/\bALMA\b/)).toHaveCount(0);
  await expect(page.getByRole('link', { name: 'Anthony Miller' }).first()).toHaveAttribute('href', 'https://github.com/gmAnthony');

  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Validation' }).click();
  await expect(page.getByText('Benchmarked ≠ component-verified ≠ clinically validated')).toBeVisible();
  await page.getByRole('link', { name: 'Differential characterization' }).click();
  await expect(page).toHaveURL(/\/about\/validation\/differential$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Differential characterization' })).toBeVisible();

  await page.getByRole('link', { name: '← Validation' }).click();
  await expect(page).toHaveURL(/\/about\/validation$/);
  await page.getByRole('link', { name: 'Formal verification (Lean 4)' }).click();
  await expect(page).toHaveURL(/\/about\/validation\/formal$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Formal verification (Lean 4)' })).toBeVisible();
  await expect(page.getByText('VcfNormalize', { exact: false }).first()).toBeVisible();
  await expect(page.getByText('IntervalAlgebra', { exact: false }).first()).toBeVisible();
  await expect(page.getByText('ParallelMonoid', { exact: false }).first()).toBeVisible();
});

async function openCensus(page: Page) {
  await page.goto(census);
  await expect(page.getByRole('heading', { name: 'Byte census calibration' })).toBeVisible();
}

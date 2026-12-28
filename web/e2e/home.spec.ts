import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';

const REAL_SAMPLE = fileURLToPath(new URL('../public/home/hg002-r1-20k.fastq.gz', import.meta.url));

test('the home page explains the project, links into the catalog and never fetches a WASM module', async ({ page }) => {
  const wasm: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('.wasm')) wasm.push(request.url());
  });
  await page.goto('/');
  await expect(page).toHaveURL(/\/$/);
  const home = page.getByTestId('home-page');
  await expect(home.getByRole('heading', { level: 1 })).toContainText('Genomics tools that run on the computer you already have');
  for (const name of [
    'Bioinformatics shouldn’t need a server room.',
    'Don’t hold what you’ve already read.',
    'Checked five ways, and we show which.',
    'Small enough to ship to a browser tab.',
    'Run a real QC recipe, right here.',
    'Change how it runs, not what it computes.',
    'Use it from wherever you already work.',
  ]) {
    await expect(home.getByRole('heading', { level: 2, name })).toBeVisible();
  }
  // Counts come from the served snapshot, not hard-coded copy.
  await expect(home.getByText(/Moonwater · snapshot dev-2026-12-08/)).toBeVisible();
  // The module-size chart is announced as an image with a text alternative.
  await expect(home.getByRole('img', { name: /Browser module size of \d+ tools grouped by domain/ })).toBeVisible();
  await home.getByRole('link', { name: 'Browse the tools' }).first().click();
  await expect(page).toHaveURL(/\/tools$/);
  await expect(page.getByRole('heading', { name: 'Tools', exact: true })).toBeVisible();
  await expect(page.getByTestId('home-page')).toHaveCount(0);
  expect(wasm, 'home page must not fetch a WASM module').toEqual([]);
});

test('the verification chapter shows every tool’s layers and links each column to its tool', async ({ page }) => {
  await page.goto('/');
  const chapter = page.locator('#verified');
  for (const title of ['Unit tests', 'Independent oracle', 'Cross-validation', 'Differential fuzzing', 'Proof']) {
    await expect(chapter.getByRole('heading', { level: 3, name: title })).toBeVisible();
  }
  await expect(chapter.getByTestId('layer-count-tests')).toHaveText(/^(\d+) of \1 tools$/);
  const grid = chapter.getByTestId('verification-grid');
  await expect(grid.getByRole('link', { name: /^seq-stats: Unit tests, Independent oracle, Cross-validation, Differential fuzzing, Proof$/ })).toHaveAttribute('href', '/tools/moonwater.seq-stats');
  await expect(chapter.getByTestId('verification-last-run')).toContainText('63 of 63 differential cases');
  await chapter.getByRole('button', { name: /Every tool, layer by layer/ }).click();
  await expect(chapter.getByRole('cell', { name: 'bam-index' })).toBeVisible();
});

test('the demo runs fastq-qc-bundle on synthetic reads only after a click, with a report and the JSON on request', async ({ page }) => {
  const wasm: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('.wasm')) wasm.push(request.url());
  });
  await page.goto('/');
  const demo = page.getByTestId('recipe-demo');
  await demo.getByRole('button', { name: 'Synthetic · 10k' }).click();
  await expect(demo.getByText('Synthetic reads.')).toBeVisible();
  expect(wasm, 'no module is fetched before the visitor asks').toEqual([]);
  await demo.getByRole('button', { name: 'Run in this page' }).click();
  await expect(demo.getByRole('button', { name: 'Run again' })).toBeVisible({ timeout: 60_000 });
  await expect(demo.getByText(/of FASTQ in \d+ ms/)).toBeVisible();
  const report = demo.getByTestId('qc-report');
  await expect(report.getByText('10,000', { exact: true })).toBeVisible();
  await expect(report.getByRole('img', { name: /Base quality histogram/ })).toBeVisible();
  await expect(demo.getByTestId('seqkit-check')).toHaveCount(0);
  await demo.getByRole('tab', { name: 'JSON' }).click();
  await expect(demo.getByText(/"outputs"/)).toBeVisible();
  expect(new Set(wasm.map((url) => url.split('/').at(-1))).size).toBe(4);
});

test('the real-reads demo agrees with the recorded seqkit run on every shared metric', async ({ page }) => {
  // The e2e build serves the fixture public dir, so hand it the committed sample.
  await page.route('**/home/hg002-r1-20k.fastq.gz', (route) => route.fulfill({ path: REAL_SAMPLE, contentType: 'application/gzip' }));
  await page.goto('/');
  const demo = page.getByTestId('recipe-demo');
  await expect(demo.getByText('Real reads.')).toBeVisible();
  await demo.getByRole('button', { name: 'Run in this page' }).click();
  await expect(demo.getByRole('button', { name: 'Run again' })).toBeVisible({ timeout: 60_000 });
  const check = demo.getByTestId('seqkit-check');
  await expect(check.getByRole('heading', { name: /all 9 shared metrics agree/ })).toBeVisible();
  await expect(check.getByLabel('differs')).toHaveCount(0);
});

test('install options are keyboard-reachable tabs', async ({ page }) => {
  await page.goto('/');
  const tabs = page.getByRole('tablist', { name: 'Ways to install' });
  await expect(tabs.getByRole('tab', { name: 'Command line' })).toHaveAttribute('aria-selected', 'true');
  await tabs.getByRole('tab', { name: 'Python' }).click();
  await expect(page.getByText('pip install moonwater')).toBeVisible();
});

test('the hero water is decorative, still under reduced motion, and ripples on click', async ({ browser }) => {
  const context = await browser.newContext({ reducedMotion: 'reduce' });
  const page = await context.newPage();
  await page.goto('/');
  const water = page.getByTestId('hero-water');
  await expect(water).toBeVisible();
  await expect(page.locator('[aria-hidden="true"]:has([data-testid="hero-water"])')).toHaveCount(1);
  const pixels = () => water.evaluate((canvas: HTMLCanvasElement) => {
    const data = canvas.getContext('2d')?.getImageData(0, 0, canvas.width, canvas.height).data ?? new Uint8ClampedArray();
    let on = 0;
    for (let i = 3; i < data.length; i += 4) on += data[i] ? 1 : 0;
    return on;
  });
  const before = await pixels();
  await page.waitForTimeout(400);
  expect(await pixels(), 'reduced motion keeps the surface still').toBe(before);
  const box = await water.boundingBox();
  if (!box) throw new Error('no water canvas');
  await page.mouse.click(box.x + box.width * 0.8, box.y + box.height * 0.4);
  await page.waitForTimeout(300);
  expect(await pixels(), 'a click makes a ripple').not.toBe(before);
  await context.close();
});

test('charts animate in once scrolled to, and are fully drawn from the start under reduced motion', async ({ browser }) => {
  const reduced = await browser.newContext({ reducedMotion: 'reduce' });
  const still = await reduced.newPage();
  await still.goto('/');
  await expect(still.getByTestId('home-page')).toBeVisible();
  const total = await still.locator('.mw-reveal').count();
  expect(total).toBeGreaterThan(3);
  await expect(still.locator('.mw-reveal.mw-in')).toHaveCount(total);
  await reduced.close();

  const context = await browser.newContext({ reducedMotion: 'no-preference' });
  const page = await context.newPage();
  await page.goto('/');
  const scatter = page.locator('.mw-reveal:has(svg[role="img"])').first();
  await expect(scatter).not.toHaveClass(/mw-in/);
  await scatter.scrollIntoViewIfNeeded();
  await expect(scatter).toHaveClass(/mw-in/);
  await context.close();
});

test('the logo returns to the home page', async ({ page }) => {
  await page.goto('/tools');
  await page.getByRole('link', { name: 'Moonwater home' }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByTestId('home-page')).toBeVisible();
});

import { expect, test } from '@playwright/test';

test('the home page explains the project, links into the catalog and never fetches a WASM module', async ({ page }) => {
  const wasm: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('.wasm')) wasm.push(request.url());
  });
  await page.goto('/');
  await expect(page).toHaveURL(/\/$/);
  const home = page.getByTestId('home-page');
  await expect(home.getByRole('heading', { level: 1 })).toContainText('Genomics tools that run on the computer you already have');
  for (const name of ['Bioinformatics shouldn’t need a server room.', 'Watch the modules run in this page.', 'Change how it runs, not what it computes.', 'Small enough to ship to a browser tab.']) {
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

test('the demo runs fastq-qc-bundle in the page only after a click', async ({ page }) => {
  const wasm: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('.wasm')) wasm.push(request.url());
  });
  await page.goto('/');
  const demo = page.getByTestId('recipe-demo');
  await expect(demo.getByText('Synthetic data.')).toBeVisible();
  expect(wasm, 'no module is fetched before the visitor asks').toEqual([]);
  await demo.getByRole('button', { name: /10k reads/ }).click();
  await demo.getByRole('button', { name: 'Run in this page' }).click();
  await expect(demo.getByRole('button', { name: 'Run again' })).toBeVisible({ timeout: 60_000 });
  await expect(demo.getByText(/of FASTQ in \d+ ms/)).toBeVisible();
  await expect(demo.getByText(/"outputs"/)).toBeVisible();
  expect(new Set(wasm.map((url) => url.split('/').at(-1))).size).toBe(4);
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

test('the logo returns to the home page', async ({ page }) => {
  await page.goto('/tools');
  await page.getByRole('link', { name: 'Moonwater home' }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByTestId('home-page')).toBeVisible();
});

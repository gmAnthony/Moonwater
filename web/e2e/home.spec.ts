import { expect, test } from '@playwright/test';

test('the home page explains the project, links into the catalog and never fetches a WASM module', async ({ page }) => {
  const wasm: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('.wasm')) wasm.push(request.url());
  });
  await page.goto('/');
  await expect(page).toHaveURL(/\/$/);
  const home = page.getByTestId('home-page');
  await expect(home.getByRole('heading', { level: 1 })).toContainText('Verifiable building blocks for sequencing pipelines');
  for (const name of ['Change how it runs, not what it computes.', 'Small enough to ship to a browser tab.']) {
    await expect(home.getByRole('heading', { level: 2, name })).toBeVisible();
  }
  // Counts come from the served snapshot, not hard-coded copy.
  await expect(home.getByText(/Moonwater · snapshot dev-2026-12-08/)).toBeVisible();
  // The hero schematic and the module-size chart are announced as images with a text alternative.
  await expect(home.getByRole('img', { name: 'Schematic of the fastq-qc-bundle recipe' })).toBeVisible();
  await expect(home.getByRole('img', { name: /Browser module size for each of \d+ tools/ })).toBeVisible();
  await home.getByRole('link', { name: 'Browse the tools' }).first().click();
  await expect(page).toHaveURL(/\/tools$/);
  await expect(page.getByRole('heading', { name: 'Tools', exact: true })).toBeVisible();
  await expect(page.getByTestId('home-page')).toHaveCount(0);
  expect(wasm, 'home page must not fetch a WASM module').toEqual([]);
});

test('install options are keyboard-reachable tabs', async ({ page }) => {
  await page.goto('/');
  const tabs = page.getByRole('tablist', { name: 'Ways to install' });
  await expect(tabs.getByRole('tab', { name: 'Command line' })).toHaveAttribute('aria-selected', 'true');
  await tabs.getByRole('tab', { name: 'Python' }).click();
  await expect(page.getByText('pip install moonwater')).toBeVisible();
});

test('the hero animation can be paused and honours reduced motion', async ({ browser }) => {
  const context = await browser.newContext({ reducedMotion: 'no-preference' });
  const page = await context.newPage();
  await page.goto('/');
  const figure = page.getByTestId('home-page').locator('figure[data-motion]');
  await expect(figure).toHaveAttribute('data-motion', 'playing');
  await page.getByRole('button', { name: 'Pause' }).click();
  await expect(figure).toHaveAttribute('data-motion', 'paused');
  await expect(page.getByRole('button', { name: 'Play' })).toHaveAttribute('aria-pressed', 'true');
  await context.close();

  const reduced = await browser.newContext({ reducedMotion: 'reduce' });
  const still = await reduced.newPage();
  await still.goto('/');
  await expect(still.getByTestId('home-page').locator('figure[data-motion]')).toHaveAttribute('data-motion', 'paused');
  await reduced.close();
});

test('the logo returns to the home page', async ({ page }) => {
  await page.goto('/tools');
  await page.getByRole('link', { name: 'Moonwater home' }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByTestId('home-page')).toBeVisible();
});

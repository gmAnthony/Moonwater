import { expect, test } from '@playwright/test';

test('the home page explains the project, links into the catalog and never fetches a WASM module', async ({ page }) => {
  const wasm: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('.wasm')) wasm.push(request.url());
  });
  await page.goto('/');
  await expect(page).toHaveURL(/\/$/);
  const home = page.getByTestId('home-page');
  await expect(home.getByRole('heading', { level: 1 })).toContainText('Small, readable bioinformatics tools');
  for (const name of ['Fast and light by design', 'Measured, including where Moonwater is slower']) {
    await expect(home.getByRole('heading', { level: 2, name })).toBeVisible();
  }
  // Counts come from the served snapshot, not hard-coded copy.
  await expect(home.getByText(/catalog snapshot dev-2026-12-08/)).toBeVisible();
  // Every illustration is announced as an image with a text alternative.
  const figures = home.locator('svg[role="img"]');
  expect(await figures.count()).toBeGreaterThan(3);
  await home.getByRole('link', { name: 'Browse the tools' }).first().click();
  await expect(page).toHaveURL(/\/tools$/);
  await expect(page.getByRole('heading', { name: 'Tools', exact: true })).toBeVisible();
  await expect(page.getByTestId('home-page')).toHaveCount(0);
  expect(wasm, 'home page must not fetch a WASM module').toEqual([]);
});

test('performance topics are keyboard-reachable tabs restored from the URL', async ({ page }) => {
  await page.goto('/?topic=parallel');
  const tabs = page.getByRole('tablist', { name: 'Performance techniques' });
  await expect(tabs.getByRole('tab', { name: /More hands, same answer/ })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('heading', { name: 'Parallel helpers that cannot change the result' })).toBeVisible();
  await tabs.getByRole('tab', { name: /Jump to the region/ }).click();
  await expect(page).toHaveURL(/topic=index/);
  await expect(page.getByRole('heading', { name: 'Use the index to skip what you do not need' })).toBeVisible();
  await page.goto('/?topic=not-a-topic');
  await expect(page.getByRole('tab', { name: /Stream, don’t load/ })).toHaveAttribute('aria-selected', 'true');
});

test('animations can be paused and honour reduced motion', async ({ browser }) => {
  const context = await browser.newContext({ reducedMotion: 'no-preference' });
  const page = await context.newPage();
  await page.goto('/');
  const home = page.getByTestId('home-page');
  await expect(home).toHaveAttribute('data-motion', 'playing');
  const toggle = page.getByRole('button', { name: 'Pause animations' });
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await toggle.click();
  await expect(home).toHaveAttribute('data-motion', 'paused');
  await expect(page.getByRole('button', { name: 'Play animations' })).toHaveAttribute('aria-pressed', 'true');
  await context.close();

  const reduced = await browser.newContext({ reducedMotion: 'reduce' });
  const still = await reduced.newPage();
  await still.goto('/');
  await expect(still.getByTestId('home-page')).toHaveAttribute('data-motion', 'paused');
  await reduced.close();
});

test('the logo returns to the home page', async ({ page }) => {
  await page.goto('/tools');
  await page.getByRole('link', { name: 'Moonwater home' }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByTestId('home-page')).toBeVisible();
});

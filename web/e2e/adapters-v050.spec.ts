import { readFileSync } from 'node:fs';
import { expect, test } from '@playwright/test';

test('runs moonwater.bgzf-compress BGZF, gzip, and empty examples in Chrome WASM with exact golden hash verification', async ({ page }) => {
  await page.goto('/tools/moonwater.bgzf-compress/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BGZF / Gzip compress' })).toBeVisible();

  const cases = [
    {
      label: null, // default example: sample.fa BGZF (level 6)
      expectedBytes: 85,
      expectedSha256: '7ec23bd7a5fb1e5dbefc94752566594f5d96eb85c475e180117cb47988e7724a',
      expectedFormat: 'bgzf',
    },
    {
      label: 'Deterministic single-member RFC 1952 gzip of BED3 (level 6)',
      expectedBytes: 49,
      expectedSha256: '35c3b6dbe8d4318c8b4d6b49de1fe9c0aa04c21c3a658392efb1243d1d316e26',
      expectedFormat: 'gzip',
    },
    {
      label: 'Empty input emits canonical 28-byte BGZF EOF block',
      expectedBytes: 28,
      expectedSha256: 'd079906378251d29409f7f0f691113fd3b0049b5927b713e2704ca44ac743d48',
      expectedFormat: 'bgzf',
    },
  ] as const;

  for (const item of cases) {
    if (item.label !== null) {
      await page.locator('#example-select').selectOption({ label: item.label });
    }
    await page.getByRole('button', { name: 'Run example' }).click();
    await expect(page.getByRole('status')).toHaveText(/Comparison passed/);

    const downloadPromise = page.waitForEvent('download');
    await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
    const download = await downloadPromise;
    const receiptPath = await download.path();
    expect(receiptPath).not.toBeNull();
    const parsed = JSON.parse(readFileSync(receiptPath!, 'utf8')) as {
      moonwaterVersion: string;
      tool: { id: string; version: string };
      config: { format: string; compressionLevel: number };
      output: { bytes: number; sha256: string };
    };
    expect(parsed.moonwaterVersion).toBe('1.2.0');
    expect(parsed.tool).toEqual({ id: 'moonwater.bgzf-compress', version: '1.0.0' });
    expect(parsed.config).toEqual({ format: item.expectedFormat, compressionLevel: 6 });
    expect(parsed.output).toEqual({
      bytes: item.expectedBytes,
      sha256: item.expectedSha256,
    });
  }
});

test('runs moonwater.bam-stats sample, empty, strict no-EOF, plain-SAM, and truncated examples in Chrome WASM', async ({ page }) => {
  await page.goto('/tools/moonwater.bam-stats/versions/1.0.0?tab=examples');

  await expect(page.getByRole('heading', { name: 'BAM alignment statistics' })).toBeVisible();

  const observed = page.getByLabel('Observed output');

  // 1. Default example: multi-chromosome BGZF sample.bam
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"bgzfEofPresent":true');
  await expect(observed).toContainText('"referenceCount":3');
  await expect(observed).toContainText('"sortOrder":"coordinate"');
  await expect(observed).toContainText('"mappedCount":11');
  await expect(observed).toContainText('"total":12');
  await expect(observed).toContainText('"unplacedUnmapped":2');
  await expect(observed).toContainText('"M":74');
  await expect(observed).toContainText('"eq":2');

  // 2. Header-only empty.bam with explicit null bounds
  await page.locator('#example-select').selectOption({
    label: 'Header-only BGZF BAM with zero alignment records',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(observed).toContainText('"bgzfEofPresent":true');
  await expect(observed).toContainText('"referenceCount":2');
  await expect(observed).toContainText('"min":null');
  await expect(observed).toContainText('"max":null');
  await expect(observed).toContainText('"totalBases":0');

  // 3. no-eof.bam with requireBgzfEof=true rejected fail-closed
  await page.locator('#example-select').selectOption({
    label: 'Gzipped BAM without 28-byte BGZF EOF marker (rejected with requireBgzfEof=true)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/missing_bgzf_eof/);

  // 4. Plain-text SAM rejected fail-closed
  await page.locator('#example-select').selectOption({
    label: 'Plain-text SAM input (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/invalid_bam_magic/);

  // 5. Truncated BAM alignment record rejected fail-closed
  await page.locator('#example-select').selectOption({
    label: 'Truncated BAM alignment record (rejected fail-closed)',
  });
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/truncated_bam_record/);
});

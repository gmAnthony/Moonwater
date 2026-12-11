import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';

const sampleFaGz = fileURLToPath(new URL('../../crates/gzip-decompress/fixtures/sample.fa.gz', import.meta.url));

function flipHexChar(hex: string): string {
  const last = hex.at(-1);
  return `${hex.slice(0, -1)}${last === '0' ? '1' : '0'}`;
}

test('downloads ADR-0008 receipt on moonwater.seq-stats, verifies locally, and detects tampered output.sha256', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-stats/versions/0.1.0?tab=examples');

  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./);

  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const download = await downloadPromise;
  expect(download.suggestedFilename()).toMatch(/moonwater\.seq-stats.*\.receipt\.json$/);
  const receiptPath = await download.path();
  expect(receiptPath).not.toBeNull();
  const rawReceipt = readFileSync(receiptPath!, 'utf8');

  expect(rawReceipt.endsWith('\n')).toBe(true);
  expect(rawReceipt).not.toMatch(/timestamp|hostname|filename/i);
  const parsed = JSON.parse(rawReceipt) as {
    schemaVersion: string;
    kind: string;
    moonwaterVersion: string;
    decompress: string | null;
    tool: { id: string; version: string };
    config: Record<string, unknown>;
    inputs: Record<string, { bytes: number; sha256: string }>;
    output: { bytes: number; sha256: string };
  };
  expect(parsed.schemaVersion).toBe('1');
  expect(parsed.kind).toBe('tool');
  expect(parsed.moonwaterVersion).toBe('0.8.0');
  expect(parsed.decompress).toBeNull();
  expect(parsed.tool).toEqual({ id: 'moonwater.seq-stats', version: '0.1.0' });
  expect(parsed.inputs.sequences?.bytes).toBeGreaterThan(0);
  expect(parsed.inputs.sequences?.sha256).toMatch(/^[a-f0-9]{64}$/);
  expect(parsed.output.bytes).toBeGreaterThan(0);
  expect(parsed.output.sha256).toMatch(/^[a-f0-9]{64}$/);

  // Open collapsible Verify receipt panel and verify unmodified receipt.
  await page.getByRole('button', { name: 'Verify receipt' }).click();
  await page.getByRole('textbox', { name: 'Receipt JSON' }).fill(rawReceipt);
  await page.getByRole('button', { name: 'Verify against current run' }).click();
  await expect(page.getByTestId('receipt-verification-result')).toContainText('Receipt verified');

  // Tamper with output.sha256 and confirm verification fails clearly.
  const tampered = {
    ...parsed,
    output: { ...parsed.output, sha256: flipHexChar(parsed.output.sha256) },
  };
  await page.getByRole('textbox', { name: 'Receipt JSON' }).fill(JSON.stringify(tampered));
  await page.getByRole('button', { name: 'Verify against current run' }).click();
  const resultBox = page.getByTestId('receipt-verification-result');
  await expect(resultBox).toContainText('Receipt mismatch');
  await expect(resultBox).toContainText('output mismatch');
});

test('downloads CLI-identical multi-input ADR-0008 receipt on moonwater.bed-intersect, verifies via file load, and detects tamper', async ({ page }) => {
  await page.goto('/tools/moonwater.bed-intersect/versions/0.1.0?tab=examples');

  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./);

  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const download = await downloadPromise;
  const receiptPath = await download.path();
  expect(receiptPath).not.toBeNull();
  const rawReceipt = readFileSync(receiptPath!, 'utf8');

  // Byte-for-byte identical to `moonwater run moonwater.bed-intersect --config '{"mode":"intersect"}' --input-port a=a.bed --input-port b=b.bed --receipt ...`.
  const expectedCliReceipt = '{"config":{"mode":"intersect"},"decompress":null,"inputs":{"a":{"bytes":270,"sha256":"dd244da86bf8459f203260b46df7568db517281aa8a1addb12e8ee3bde97e1ef"},"b":{"bytes":273,"sha256":"73d2226f5cc71dd48c9454d701a95c0a65c121b734adef2e7ff3998573036a11"}},"kind":"tool","moonwaterVersion":"0.8.0","output":{"bytes":59,"sha256":"524cc9d242df83ab69ee197a25d3a3f6c1665cd757b9eae2617d0f7d54b226b6"},"schemaVersion":"1","tool":{"id":"moonwater.bed-intersect","version":"0.1.0"}}\n';
  expect(rawReceipt).toBe(expectedCliReceipt);

  // Load the downloaded receipt file into the Verify receipt panel.
  await page.getByRole('button', { name: 'Verify receipt' }).click();
  await page.getByLabel('Select receipt JSON file').setInputFiles(receiptPath!);
  await page.getByRole('button', { name: 'Verify against current run' }).click();
  await expect(page.getByTestId('receipt-verification-result')).toContainText('Receipt verified');

  // Tamper with output.sha256 and confirm mismatch diagnostics.
  const parsed = JSON.parse(rawReceipt) as {
    output: { bytes: number; sha256: string };
    [key: string]: unknown;
  };
  const tampered = {
    ...parsed,
    output: { ...parsed.output, sha256: flipHexChar(parsed.output.sha256) },
  };
  await page.getByRole('textbox', { name: 'Receipt JSON' }).fill(JSON.stringify(tampered));
  await page.getByRole('button', { name: 'Verify against current run' }).click();
  const resultBox = page.getByTestId('receipt-verification-result');
  await expect(resultBox).toContainText('Receipt mismatch');
  await expect(resultBox).toContainText('output mismatch');
});

test('binds raw pre-decompression gzip bytes in ADR-0008 receipt when opt-in gzip decompression is enabled', async ({ page }) => {
  await page.goto('/tools/moonwater.seq-stats/versions/0.1.0?tab=examples');

  await page.getByLabel('Select local input file').setInputFiles(sampleFaGz);
  await page.getByRole('checkbox', { name: /Input is gzip \/ BGZF/ }).check();
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./);

  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const download = await downloadPromise;
  const receiptPath = await download.path();
  expect(receiptPath).not.toBeNull();
  const rawReceipt = readFileSync(receiptPath!, 'utf8');
  const parsed = JSON.parse(rawReceipt) as {
    decompress: string | null;
    inputs: Record<string, { bytes: number; sha256: string }>;
  };

  expect(parsed.decompress).toBe('gzip');
  expect(parsed.inputs.sequences).toEqual({
    bytes: 49,
    sha256: 'c362a4d53673b69c5711f144addb6067f923d4dc3e3685218252ebf2d9c47072',
  });

  await page.getByRole('button', { name: 'Verify receipt' }).click();
  await page.getByRole('textbox', { name: 'Receipt JSON' }).fill(rawReceipt);
  await page.getByRole('button', { name: 'Verify against current run' }).click();
  await expect(page.getByTestId('receipt-verification-result')).toContainText('Receipt verified');
});

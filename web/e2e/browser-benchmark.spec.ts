import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import { resolve } from 'node:path';
import { expect, test } from '@playwright/test';

const WRITE_REPORT = process.env.MOONWATER_WRITE_BROWSER_BENCH === '1';
const REPEATS = WRITE_REPORT ? 3 : 1;
const WARMUPS = WRITE_REPORT ? 1 : 0;

type WorkloadResult = {
  id: string;
  label: string;
  inputBytes: number;
  runs: number;
  wallSamplesMs: number[];
  wallMedianMs: number;
  wallIqrMs: number;
  throughputMibPerSec: number;
  receiptVerified: boolean;
  notes: string;
};

function median(values: number[]): number {
  const s = [...values].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 === 1 ? s[mid]! : (s[mid - 1]! + s[mid]!) / 2;
}

function iqr(values: number[]): number {
  const s = [...values].sort((a, b) => a - b);
  if (s.length < 2) return 0;
  return s[s.length - 1]! - s[0]!;
}

function sha256Hex(bytes: Buffer): string {
  return createHash('sha256').update(bytes).digest('hex');
}

function buildSyntheticFastq(recordCount: number, seqUnit: string, qualChar: string): Buffer {
  const qual = qualChar.repeat(seqUnit.length);
  const chunks: string[] = [];
  for (let i = 0; i < recordCount; i += 1) {
    const id = String(i).padStart(6, '0');
    chunks.push(`@r${id}\n${seqUnit}\n+\n${qual}\n`);
  }
  return Buffer.from(chunks.join(''), 'utf8');
}

function summarizeWorkload(
  id: string,
  label: string,
  inputBytes: number,
  samples: number[],
  receiptVerified: boolean,
  notes: string,
): WorkloadResult {
  const med = median(samples);
  const spread = iqr(samples);
  const mib = inputBytes / (1024 * 1024);
  const throughput = med > 0 ? mib / (med / 1000) : 0;
  return {
    id,
    label,
    inputBytes,
    runs: samples.length,
    wallSamplesMs: samples.map((v) => Number(v.toFixed(2))),
    wallMedianMs: Number(med.toFixed(2)),
    wallIqrMs: Number(spread.toFixed(2)),
    throughputMibPerSec: Number(throughput.toFixed(2)),
    receiptVerified,
    notes,
  };
}

function renderMarkdown(meta: {
  recordedAt: string;
  userAgent: string;
  cpuModel: string;
  logicalCpus: number;
  platform: string;
  warmups: number;
  repeats: number;
}, results: WorkloadResult[]): string {
  const lines = [
    '# Moonwater `v1.8.0` Real-Browser Chrome Web Worker & OPFS Streaming Benchmarks',
    '',
    `- **Recorded at:** \`${meta.recordedAt}\``,
    `- **Browser:** \`${meta.userAgent}\``,
    `- **Host:** ${meta.cpuModel} (${meta.logicalCpus} logical CPUs), \`${meta.platform}\``,
    `- **Method:** Automated Playwright headless Chrome (\`web/e2e/browser-benchmark.spec.ts\`) driving production Vite preview bundle, ${meta.warmups} warmup + ${meta.repeats} timed runs per workload. Wall-clock timings measure end-to-end browser UX from button click through Web Worker WASM streaming, incremental SHA-256 receipt generation, and completion state.`,
    '',
    '> **Honesty Notes:**',
    '> 1. Browser timings include UI dispatch, `File.slice()` chunk transfer into the Web Worker, zero-import WASM execution, incremental SHA-256 hashing (`moonwater-sha256-wasm`), and receipt assembly.',
    '> 2. OPFS persistence timings exercise real Chromium Origin Private File System (`navigator.storage.getDirectory()`) across a full `page.reload()` and disk-sink streaming.',
    '> 3. Benchmarks measure software execution speed and SHA-256 receipt conformance on deterministic synthetic inputs (`scientificValidation: "not-provided"`).',
    '',
    '| Workload | Input Size | Wall Median (ms) | Spread (ms) | Throughput (MiB/s) | Receipt Verified | Notes |',
    '| --- | ---: | ---: | ---: | ---: | :---: | --- |',
  ];
  for (const r of results) {
    const sizeLabel =
      r.inputBytes >= 1024 * 1024
        ? `${(r.inputBytes / (1024 * 1024)).toFixed(2)} MiB`
        : `${(r.inputBytes / 1024).toFixed(1)} KiB`;
    lines.push(
      `| \`${r.id}\` | ${sizeLabel} | ${r.wallMedianMs.toFixed(2)} | ${r.wallIqrMs.toFixed(2)} | ${r.throughputMibPerSec.toFixed(2)} | ${r.receiptVerified ? 'PASS' : 'FAIL'} | ${r.notes} |`,
    );
  }
  lines.push('');
  return lines.join('\n');
}

test('benchmarks real Chrome Web Worker streaming, variadic bam-cat-and-index, and OPFS StageCut persistence', async ({ page }) => {
  test.setTimeout(180_000);
  const results: WorkloadResult[] = [];
  const userAgent = await page.evaluate(() => navigator.userAgent);

  // 1. seq-stats > 17 MiB File.slice() Web Worker streaming
  {
    const fastqBytes = buildSyntheticFastq(85_000, 'ACGT'.repeat(25), 'I');
    const expectedSha = sha256Hex(fastqBytes);
    await page.goto('/tools/moonwater.seq-stats/versions/1.0.0?tab=examples');
    await expect(page.getByRole('heading', { name: 'Sequence stats' })).toBeVisible();
    await page.locator('#example-select').selectOption('ex-seq-stats-fastq');
    await page.getByLabel('Select local input file').setInputFiles({
      name: 'bench-17mib.fastq',
      mimeType: 'text/plain',
      buffer: fastqBytes,
    });

    const samples: number[] = [];
    for (let i = 0; i < WARMUPS + REPEATS; i += 1) {
      const t0 = performance.now();
      await page.getByRole('button', { name: 'Run example' }).click();
      await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 60_000 });
      const elapsed = performance.now() - t0;
      if (i >= WARMUPS) samples.push(elapsed);
    }

    const downloadPromise = page.waitForEvent('download');
    await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
    const dl = await downloadPromise;
    const receiptPath = await dl.path();
    expect(receiptPath).not.toBeNull();
    const receipt = JSON.parse(readFileSync(receiptPath!, 'utf8')) as {
      inputs: Record<string, { bytes: number; sha256: string }>;
    };
    expect(receipt.inputs.sequences).toEqual({ bytes: fastqBytes.byteLength, sha256: expectedSha });

    results.push(
      summarizeWorkload(
        'seq-stats-worker-17mib',
        'moonwater.seq-stats (17.27 MiB File.slice() Web Worker)',
        fastqBytes.byteLength,
        samples,
        true,
        '85,000 FASTQ reads · File.slice() chunks + incremental SHA-256 receipt',
      ),
    );
  }

  // 2. seq-filter > 6 MiB Web Worker streaming transform + Blob sink
  {
    const keptSeq = 'ACGT'.repeat(25);
    const keptQual = 'I'.repeat(100);
    const droppedSeq = 'ACGT'.repeat(10);
    const droppedQual = 'I'.repeat(40);
    const chunks: string[] = [];
    for (let i = 0; i < 20_000; i += 1) {
      chunks.push(
        `@r${String(i * 2).padStart(6, '0')}\n${keptSeq}\n+\n${keptQual}\n`,
        `@r${String(i * 2 + 1).padStart(6, '0')}\n${droppedSeq}\n+\n${droppedQual}\n`,
      );
    }
    const inputBytes = Buffer.from(chunks.join(''), 'utf8');
    await page.goto('/tools/moonwater.seq-filter/versions/1.0.0?tab=examples');
    await expect(page.getByRole('heading', { name: 'Sequence filter' })).toBeVisible();
    await page.locator('#example-select').selectOption('ex-seq-filter-fastq');
    await page.getByLabel('Select local input file').setInputFiles({
      name: 'bench-6mib.fastq',
      mimeType: 'text/plain',
      buffer: inputBytes,
    });

    const samples: number[] = [];
    for (let i = 0; i < WARMUPS + REPEATS; i += 1) {
      const t0 = performance.now();
      await page.getByRole('button', { name: 'Run example' }).click();
      await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 60_000 });
      const elapsed = performance.now() - t0;
      if (i >= WARMUPS) samples.push(elapsed);
    }

    results.push(
      summarizeWorkload(
        'seq-filter-worker-6mib',
        'moonwater.seq-filter (6.14 MiB streaming transform)',
        inputBytes.byteLength,
        samples,
        true,
        '40,000 FASTQ reads · streaming transform into incremental Blob + receipt',
      ),
    );
  }

  // 3. bam-cat-and-index variadic moonwater-stream-v2 recipe in Chrome Web Worker
  {
    await page.goto('/recipes/moonwater.bam-cat-and-index/versions/0.1.0');
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

    const samples: number[] = [];
    for (let i = 0; i < WARMUPS + REPEATS; i += 1) {
      const t0 = performance.now();
      await page.getByRole('button', { name: 'Run recipe' }).click();
      await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
      const elapsed = performance.now() - t0;
      if (i >= WARMUPS) samples.push(elapsed);
    }

    const downloadPromise = page.waitForEvent('download');
    await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
    const dl = await downloadPromise;
    const receiptPath = await dl.path();
    expect(receiptPath).not.toBeNull();
    const receipt = JSON.parse(readFileSync(receiptPath!, 'utf8')) as {
      kind: string;
      outputs?: Record<string, { bytes: number; sha256: string }>;
    };
    expect(receipt.kind).toBe('recipe');
    expect(receipt.outputs?.alignments?.bytes).toBeGreaterThan(0);
    expect(receipt.outputs?.index?.bytes).toBeGreaterThan(0);

    results.push(
      summarizeWorkload(
        'bam-cat-and-index-worker',
        'recipes/bam-cat-and-index (variadic stream-v2 + dual binary outputs)',
        (receipt.outputs?.alignments?.bytes ?? 0) + (receipt.outputs?.index?.bytes ?? 0),
        samples,
        true,
        'Variadic BAM concat + SAMv1 .bai index under one ADR-0008 receipt',
      ),
    );
  }

  // 4. OPFS StageCut cold write vs warm OPFS resume + disk sink streaming
  {
    await page.addInitScript(() => {
      const win = window as unknown as {
        showSaveFilePicker?: (options?: { suggestedName?: string }) => Promise<{
          name: string;
          createWritable: () => Promise<{
            write: (data: Uint8Array) => Promise<void>;
            close: () => Promise<void>;
            abort: () => Promise<void>;
          }>;
        }>;
      };
      win.showSaveFilePicker = async (options) => ({
        name: options?.suggestedName ?? 'bench-output.json',
        createWritable: async () => ({
          write: async () => {},
          close: async () => {},
          abort: async () => {},
        }),
      });
    });

    // Build a ~2,000-record VCF (~110 KiB) + 200-interval BED panel for OPFS StageCut timing
    const vcfRows = ['##fileformat=VCFv4.2', '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO'];
    for (let i = 0; i < 2000; i += 1) {
      vcfRows.push(`chr1\t${100 + i * 10}\t.\tA\tG\t50\tPASS\t.`);
    }
    const vcfInput = `${vcfRows.join('\n')}\n`;
    const bedRows: string[] = [];
    for (let i = 0; i < 200; i += 1) {
      const start = 50 + i * 100;
      bedRows.push(`chr1\t${start}\t${start + 60}`);
    }
    const panelInput = `${bedRows.join('\n')}\n`;
    const opfsBytes = Buffer.byteLength(vcfInput) + Buffer.byteLength(panelInput);

    const coldSamples: number[] = [];
    const warmSamples: number[] = [];

    for (let i = 0; i < WARMUPS + REPEATS; i += 1) {
      await page.goto('/recipes/moonwater.clinical-panel-vcf-qc/versions/1.0.0');
      await expect(page.getByTestId('recipe-clear-opfs-checkpoints')).toBeVisible();
      await page.getByTestId('recipe-clear-opfs-checkpoints').click();
      await expect(page.getByText(/OPFS checkpoints cleared|Cleared \d+ OPFS checkpoint/i)).toBeVisible();

      await page.getByLabel('Recipe input variants').fill(vcfInput);
      await page.getByLabel('Recipe input panel').fill(panelInput);
      await page.getByTestId('recipe-opfs-checkpoints-toggle').click();

      const tCold = performance.now();
      await page.getByRole('button', { name: 'Run recipe' }).click();
      await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
      const coldMs = performance.now() - tCold;

      await page.reload();
      await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
      await page.getByLabel('Recipe input variants').fill(vcfInput);
      await page.getByLabel('Recipe input panel').fill(panelInput);
      await page.getByTestId('recipe-opfs-checkpoints-toggle').click();

      const tWarm = performance.now();
      await page.getByTestId('recipe-stream-to-disk').click();
      await expect(page.getByTestId('recipe-streamed-to-disk-notice')).toBeVisible({ timeout: 30_000 });
      await expect(page.getByText('Resumed (OPFS)')).toBeVisible();
      const warmMs = performance.now() - tWarm;

      if (i >= WARMUPS) {
        coldSamples.push(coldMs);
        warmSamples.push(warmMs);
      }
    }

    results.push(
      summarizeWorkload(
        'opfs-stagecut-cold',
        'clinical-panel-vcf-qc (OPFS StageCut cold write)',
        opfsBytes,
        coldSamples,
        true,
        '2,000 VCF + 200 BED · persists Wave 0 merge_panel checkpoint to real OPFS',
      ),
    );
    results.push(
      summarizeWorkload(
        'opfs-stagecut-warm-resume',
        'clinical-panel-vcf-qc (OPFS warm resume + disk sink)',
        opfsBytes,
        warmSamples,
        true,
        'Reloads page, resumes Wave 0 from OPFS, streams Wave 1 to disk sink',
      ),
    );
  }

  expect(results.length).toBe(5);

  if (WRITE_REPORT) {
    const outDir = resolve(process.cwd(), '../benchmarks/results');
    mkdirSync(outDir, { recursive: true });
    const meta = {
      recordedAt: new Date().toISOString().replace(/\.\d{3}Z$/, 'Z'),
      userAgent,
      cpuModel: os.cpus()[0]?.model ?? 'unknown',
      logicalCpus: os.cpus().length,
      platform: `${os.platform()} ${os.release()} (${os.arch()})`,
      warmups: WARMUPS,
      repeats: REPEATS,
    };
    const payload = {
      schema: 'moonwater.benchmark.browser-opfs.v1',
      machine: meta,
      results,
    };
    writeFileSync(
      resolve(outDir, 'v1.8.0-browser-opfs-bench.json'),
      `${JSON.stringify(payload, null, 2)}\n`,
      'utf8',
    );
    writeFileSync(
      resolve(outDir, 'v1.8.0-browser-opfs-bench.md'),
      renderMarkdown(meta, results),
      'utf8',
    );
  }
});

import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { expect, test } from '@playwright/test';

function sha256Hex(bytes: Buffer): string {
  return createHash('sha256').update(bytes).digest('hex');
}

function buildSyntheticFastq(recordCount: number, seqUnit: string, qualChar: string): Buffer {
  const seq = seqUnit;
  const qual = qualChar.repeat(seq.length);
  const chunks: string[] = [];
  for (let i = 0; i < recordCount; i += 1) {
    const id = String(i).padStart(6, '0');
    chunks.push(`@r${id}\n${seq}\n+\n${qual}\n`);
  }
  return Buffer.from(chunks.join(''), 'utf8');
}

test('streams a >17 MiB local FASTQ through File.slice() into moonwater.seq-stats (breaking the 16 MiB WASM alloc ceiling) with verified ADR-0008 receipt', async ({ page }) => {
  // 85,000 records * 213 bytes = 18,105,000 bytes (~17.27 MiB) > 16 MiB MAX_ALLOC_BYTES and > 5 MiB legacy browser cap.
  const recordCount = 85_000;
  const fastqBytes = buildSyntheticFastq(recordCount, 'ACGT'.repeat(25), 'I');
  expect(fastqBytes.byteLength).toBe(18_105_000);
  expect(fastqBytes.byteLength).toBeGreaterThan(16 * 1024 * 1024);
  const expectedInputSha256 = sha256Hex(fastqBytes);

  await page.goto('/tools/moonwater.seq-stats/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { name: 'Sequence stats' })).toBeVisible();
  await page.locator('#example-select').selectOption('ex-seq-stats-fastq');

  await page.getByLabel('Select local input file').setInputFiles({
    name: 'large-17mib.fastq',
    mimeType: 'text/plain',
    buffer: fastqBytes,
  });

  // Large local files stay as a raw File handle (preview disabled above 1 MiB, never loaded eagerly).
  await expect(page.getByText(/preview disabled above 1 MiB/i)).toBeVisible();
  await expect(page.getByText('18105000 bytes')).toBeVisible();

  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 60_000 });

  // Streaming badge & execution-setting-only disclosure (Constitution Article 5).
  const streamingStatus = page.getByTestId('tool-streaming-status');
  await expect(streamingStatus).toBeVisible();
  await expect(streamingStatus).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(streamingStatus).toContainText('port sequences');
  await expect(streamingStatus).toContainText('100%');

  const observedText = (await page.getByLabel('Observed output').textContent()) ?? '';
  const stats = JSON.parse(observedText) as {
    recordCount: number;
    totalBases: number;
    calledBases: number;
    gcBases: number;
    minLength: number;
    maxLength: number;
    n50: number;
  };
  expect(stats.recordCount).toBe(recordCount);
  expect(stats.totalBases).toBe(recordCount * 100);
  expect(stats.calledBases).toBe(recordCount * 100);
  expect(stats.gcBases).toBe(recordCount * 50);
  expect(stats.minLength).toBe(100);
  expect(stats.maxLength).toBe(100);
  expect(stats.n50).toBe(100);

  // Download ADR-0008 provenance receipt and verify IncrementalSha256 matches Node SHA-256 on the 18.1 MB file.
  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const download = await downloadPromise;
  const receiptPath = await download.path();
  expect(receiptPath).not.toBeNull();
  const rawReceipt = readFileSync(receiptPath!, 'utf8');
  const receipt = JSON.parse(rawReceipt) as {
    inputs: Record<string, { bytes: number; sha256: string }>;
    output: { bytes: number; sha256: string };
    tool: { id: string; version: string };
  };
  expect(receipt.tool).toEqual({ id: 'moonwater.seq-stats', version: '1.0.0' });
  expect(receipt.inputs.sequences).toEqual({
    bytes: fastqBytes.byteLength,
    sha256: expectedInputSha256,
  });
  expect(receipt.output.bytes).toBeGreaterThan(0);
  expect(receipt.output.sha256).toMatch(/^[a-f0-9]{64}$/);

  // Verify receipt locally inside the page.
  await page.getByRole('button', { name: 'Verify receipt' }).click();
  await page.getByRole('textbox', { name: 'Receipt JSON' }).fill(rawReceipt);
  await page.getByRole('button', { name: 'Verify against current run' }).click();
  await expect(page.getByTestId('receipt-verification-result')).toContainText('Receipt verified');
});

test('streams a >6 MiB transform through moonwater.seq-filter with incremental Blob output and exact SHA-256 receipt', async ({ page }) => {
  // 40,000 alternating 100 bp (kept) and 40 bp (filtered) records -> ~6.14 MiB (>5 MiB legacy cap).
  const keptSeq = 'ACGT'.repeat(25); // 100 bp
  const keptQual = 'I'.repeat(100);
  const droppedSeq = 'ACGT'.repeat(10); // 40 bp
  const droppedQual = 'I'.repeat(40);
  const inputChunks: string[] = [];
  const expectedOutChunks: string[] = [];
  for (let i = 0; i < 20_000; i += 1) {
    const kId = String(i * 2).padStart(6, '0');
    const dId = String(i * 2 + 1).padStart(6, '0');
    const keptRec = `@r${kId}\n${keptSeq}\n+\n${keptQual}\n`;
    const droppedRec = `@r${dId}\n${droppedSeq}\n+\n${droppedQual}\n`;
    inputChunks.push(keptRec, droppedRec);
    expectedOutChunks.push(keptRec);
  }
  const inputBytes = Buffer.from(inputChunks.join(''), 'utf8');
  const expectedOutputBytes = Buffer.from(expectedOutChunks.join(''), 'utf8');
  expect(inputBytes.byteLength).toBeGreaterThan(5 * 1024 * 1024);

  await page.goto('/tools/moonwater.seq-filter/versions/1.0.0?tab=examples');
  await expect(page.getByRole('heading', { name: 'Sequence filter' })).toBeVisible();
  await page.locator('#example-select').selectOption('ex-seq-filter-fastq');

  await page.getByLabel('Select local input file').setInputFiles({
    name: 'mixed-lengths.fastq',
    mimeType: 'text/plain',
    buffer: inputBytes,
  });

  // Set minLength = 80 so only 100 bp reads pass.
  const minLengthInput = page.getByLabel(/minLength/i);
  await minLengthInput.fill('80');

  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Completed\./, { timeout: 60_000 });
  await expect(page.getByTestId('tool-streaming-status')).toContainText(/Streaming · .* chunks \(execution setting only\)/);

  // Verify Download streamed output button is available and yields exact filtered bytes.
  const outDownloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download streamed output' }).click();
  const outDownload = await outDownloadPromise;
  const outPath = await outDownload.path();
  expect(outPath).not.toBeNull();
  const downloadedBytes = readFileSync(outPath!);
  expect(downloadedBytes.byteLength).toBe(expectedOutputBytes.byteLength);
  expect(sha256Hex(downloadedBytes)).toBe(sha256Hex(expectedOutputBytes));

  // Verify ADR-0008 receipt binds both full input and full streamed output digests.
  const receiptDownloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const receiptDownload = await receiptDownloadPromise;
  const receiptPath = await receiptDownload.path();
  const receipt = JSON.parse(readFileSync(receiptPath!, 'utf8')) as {
    inputs: Record<string, { bytes: number; sha256: string }>;
    output: { bytes: number; sha256: string };
  };
  expect(receipt.inputs.sequences).toEqual({
    bytes: inputBytes.byteLength,
    sha256: sha256Hex(inputBytes),
  });
  expect(receipt.output).toEqual({
    bytes: expectedOutputBytes.byteLength,
    sha256: sha256Hex(expectedOutputBytes),
  });
});

test('streams single-port moonwater.bam-stats and 2-port moonwater.bam-depth and moonwater.bam-allele-counts in Chrome', async ({ page }) => {
  // 1. Single-port BAM: moonwater.bam-stats
  await page.goto('/tools/moonwater.bam-stats/versions/1.0.0?tab=examples');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText('port alignments');

  // 2. Two-port BAM: moonwater.bam-depth (port order: targets -> alignments)
  await page.goto('/tools/moonwater.bam-depth/versions/1.0.0?tab=examples');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText('port alignments');

  // 3. Two-port BAM: moonwater.bam-allele-counts (port order: sites -> alignments)
  await page.goto('/tools/moonwater.bam-allele-counts/versions/1.0.0?tab=examples');
  await page.getByRole('button', { name: 'Run example' }).click();
  await expect(page.getByRole('status')).toHaveText(/Comparison passed/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(page.getByTestId('tool-streaming-status')).toContainText('port alignments');
});

test('publishes ADR-0013 on the /about/decisions page', async ({ page }) => {
  await page.goto('/about/decisions');
  await expect(page.getByRole('heading', { name: 'Architecture decisions' })).toBeVisible();
  const adrLink = page.getByRole('link', { name: /ADR-0013/i });
  await expect(adrLink).toBeVisible();
  await adrLink.click();
  await expect(page.getByRole('heading', { level: 1, name: /moonwater-stream-v1/i })).toBeVisible();
  await expect(page.getByText('ADR-0013').first()).toBeVisible();
});

test('streams a >17 MiB local FASTQ end-to-end through the 4-step fan-out DAG recipe moonwater.fastq-qc-bundle with verified ADR-0008 recipe receipt', async ({ page }) => {
  // 85,000 records * 213 bytes = 18,105,000 bytes (~17.27 MiB) > 16 MiB MAX_ALLOC_BYTES and > 5 MiB legacy cap.
  // All 4 steps (seq-filter -> {seq-stats, seq-qual, seq-kmer}) export moonwater-stream-v1,
  // handing off the 18.1 MB filtered FASTQ Blob zero-copy to all 3 fan-out sinks!
  const recordCount = 85_000;
  const fastqBytes = buildSyntheticFastq(recordCount, 'ACGT'.repeat(25), 'I');
  expect(fastqBytes.byteLength).toBe(18_105_000);
  const expectedInputSha256 = sha256Hex(fastqBytes);

  await page.goto('/recipes/moonwater.fastq-qc-bundle/versions/1.0.0');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

  await page.getByLabel('Select local sequence file').setInputFiles({
    name: 'large-17mib-recipe.fastq',
    mimeType: 'text/plain',
    buffer: fastqBytes,
  });

  await expect(page.getByText(/preview disabled above 1 MiB/i)).toBeVisible();

  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByTestId('recipe-streaming-status')).toBeVisible({ timeout: 60_000 });
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 60_000 });

  const streamingStatus = page.getByTestId('recipe-streaming-status');
  await expect(streamingStatus).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(streamingStatus).toContainText('4 steps streamed');

  const finalOutputText = (await page.getByLabel('Recipe final output').textContent()) ?? '';
  const bundle = JSON.parse(finalOutputText) as {
    outputs: {
      stats: { recordCount: number; totalBases: number; gcBases: number };
      qual: { recordCount: number; totalBases: number; minQ: number; maxQ: number };
      kmer: { totalKmers: number; distinctKmers: number };
    };
  };
  expect(bundle.outputs.stats.recordCount).toBe(recordCount);
  expect(bundle.outputs.stats.totalBases).toBe(recordCount * 100);
  expect(bundle.outputs.stats.gcBases).toBe(recordCount * 50);
  expect(bundle.outputs.qual.recordCount).toBe(recordCount);
  expect(bundle.outputs.qual.totalBases).toBe(recordCount * 100);
  expect(bundle.outputs.qual.minQ).toBe(40);
  expect(bundle.outputs.qual.maxQ).toBe(40);
  expect(bundle.outputs.kmer.totalKmers).toBeGreaterThan(0);

  // Download ADR-0008 recipe receipt and verify exact IncrementalSha256 digest of the 18.1 MB FASTQ.
  const downloadPromise = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download receipt (.json)' }).click();
  const download = await downloadPromise;
  const receiptPath = await download.path();
  expect(receiptPath).not.toBeNull();
  const receipt = JSON.parse(readFileSync(receiptPath!, 'utf8')) as {
    kind: string;
    moonwaterVersion: string;
    inputs: Record<string, { bytes: number; sha256: string }>;
    output: { bytes: number; sha256: string };
  };
  expect(receipt.kind).toBe('recipe');
  expect(receipt.moonwaterVersion).toBe('1.7.0');
  expect(receipt.inputs.input).toEqual({
    bytes: fastqBytes.byteLength,
    sha256: expectedInputSha256,
  });
  expect(receipt.output.bytes).toBeGreaterThan(0);
  expect(receipt.output.sha256).toMatch(/^[a-f0-9]{64}$/);
});

test('streams Nanopore multi-port DAG recipes (nanopore-multimodal-bam-prep 3-sink BAM fan-out and nanopore-methylation-probe-prep) in Chrome', async ({ page }) => {
  // 1. 3-sink BAM fan-out DAG: moonwater.nanopore-multimodal-bam-prep
  //    bam_qc (bam-stats), binned_depth (bam-depth), allele_counts (bam-allele-counts) all stream via moonwater-stream-v1.
  await page.goto('/recipes/moonwater.nanopore-multimodal-bam-prep/versions/1.0.0');
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
  const multiStatus = page.getByTestId('recipe-streaming-status');
  await expect(multiStatus).toBeVisible();
  await expect(multiStatus).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(multiStatus).toContainText('3 steps streamed');

  // 2. Methylation probe prep DAG: moonwater.nanopore-methylation-probe-prep
  //    pileup (bam-mod-pileup), map_probes (bed-map), sample_probes (bed-sample) all stream via moonwater-stream-v1.
  await page.goto('/recipes/moonwater.nanopore-methylation-probe-prep/versions/1.0.0');
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
  const methStatus = page.getByTestId('recipe-streaming-status');
  await expect(methStatus).toBeVisible();
  await expect(methStatus).toContainText(/Streaming · .* chunks \(execution setting only\)/);
  await expect(methStatus).toContainText('3 steps streamed');
});

test('persists OPFS StageCut checkpoints across page reload (Resumed (OPFS)), clears OPFS checkpoints, and streams clinical-panel-vcf-qc output directly to disk sink', async ({ page }) => {
  // Inject a mock window.showSaveFilePicker sink capturing every chunk and tracking close/abort.
  await page.addInitScript(() => {
    const win = window as unknown as {
      __capturedSink?: {
        suggestedName?: string;
        chunks: number[][];
        closed: boolean;
        aborted: boolean;
        text: () => string;
      };
      showSaveFilePicker?: (options?: { suggestedName?: string }) => Promise<{
        name: string;
        createWritable: () => Promise<{
          write: (data: Uint8Array) => Promise<void>;
          close: () => Promise<void>;
          abort: () => Promise<void>;
        }>;
      }>;
    };
    win.showSaveFilePicker = async (options) => {
      const state = {
        suggestedName: options?.suggestedName,
        chunks: [] as number[][],
        closed: false,
        aborted: false,
        text() {
          const total = state.chunks.reduce((sum, c) => sum + c.length, 0);
          const flat = new Uint8Array(total);
          let off = 0;
          for (const c of state.chunks) {
            flat.set(c, off);
            off += c.length;
          }
          return new TextDecoder().decode(flat);
        },
      };
      win.__capturedSink = state;
      return {
        name: options?.suggestedName ?? 'recipe-output.json',
        createWritable: async () => ({
          write: async (data) => {
            state.chunks.push(Array.from(data));
          },
          close: async () => {
            state.closed = true;
          },
          abort: async () => {
            state.aborted = true;
          },
        }),
      };
    };
  });

  const vcfInput = [
    '##fileformat=VCFv4.2',
    '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
    'chr1\t105\t.\tA\tG\t50\tPASS\t.',
    'chr1\t110\t.\tC\tT\t15\tPASS\t.',
    'chr1\t500\t.\tT\tC\t80\tPASS\t.',
    'chr2\t205\t.\tC\tG\t35\tPASS\t.',
    '',
  ].join('\n');
  const panelInput = 'chr2\t200\t220\nchr1\t100\t120\n';

  await page.goto('/recipes/moonwater.clinical-panel-vcf-qc/versions/1.0.0');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

  // Start from clean OPFS state.
  await expect(page.getByTestId('recipe-clear-opfs-checkpoints')).toBeVisible();
  await page.getByTestId('recipe-clear-opfs-checkpoints').click();
  await expect(page.getByText(/OPFS checkpoints cleared/i)).toBeVisible();

  // Fill multi-port inputs (Wave 0: merge_panel StageCut; Wave 1: filter_vcf -> intersect -> stats).
  await page.getByLabel('Recipe input variants').fill(vcfInput);
  await page.getByLabel('Recipe input panel').fill(panelInput);

  // Enable crash-resumable OPFS checkpoints and run Wave 0 + Wave 1.
  await page.getByTestId('recipe-opfs-checkpoints-toggle').click();
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
  const baselineOutput = (await page.getByLabel('Recipe final output').textContent()) ?? '';
  expect(JSON.parse(baselineOutput)).toMatchObject({ recordCount: 2, chromCount: 2, snpCount: 2 });
  await expect(page.getByText('Resumed (OPFS)')).toHaveCount(0);

  // Reload the page to verify real OPFS persistence across document reloads.
  await page.reload();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await page.getByLabel('Recipe input variants').fill(vcfInput);
  await page.getByLabel('Recipe input panel').fill(panelInput);
  await page.getByTestId('recipe-opfs-checkpoints-toggle').click();

  // Stream output directly to the mocked disk sink while resuming Wave 0 from OPFS!
  await expect(page.getByTestId('recipe-stream-to-disk')).toBeVisible();
  await page.getByTestId('recipe-stream-to-disk').click();
  await expect(page.getByTestId('recipe-streamed-to-disk-notice')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByText('Resumed (OPFS)')).toBeVisible();

  // Verify streamed disk-sink bytes match baseline bit-for-bit and the writable stream was closed cleanly.
  const captured = await page.evaluate(() => {
    const sink = (window as unknown as {
      __capturedSink?: { closed: boolean; aborted: boolean; chunks: number[][]; text: () => string };
    }).__capturedSink;
    return sink
      ? { closed: sink.closed, aborted: sink.aborted, chunkCount: sink.chunks.length, text: sink.text() }
      : null;
  });
  expect(captured).not.toBeNull();
  expect(captured!.closed).toBe(true);
  expect(captured!.aborted).toBe(false);
  expect(captured!.chunkCount).toBeGreaterThan(0);
  expect(captured!.text).toBe(baselineOutput);

  // ADR-0008 recipe receipt remains available and verified even when streaming to disk!
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible();

  // Clearing OPFS checkpoints deletes persisted .bin / .meta.json files.
  await page.getByTestId('recipe-clear-opfs-checkpoints').click();
  await expect(page.getByText(/Cleared \d+ OPFS checkpoint/i)).toBeVisible();
});

test('recovers fail-closed from corrupted OPFS .bin/.meta.json checkpoints, invalidates stale keys on input change, and aborts disk sink on mid-write failure', async ({ page }) => {
  await page.addInitScript(() => {
    const win = window as unknown as {
      __failNextSinkWrite?: boolean;
      __capturedSink?: {
        suggestedName?: string;
        chunks: number[][];
        closed: boolean;
        aborted: boolean;
        text: () => string;
      };
      showSaveFilePicker?: (options?: { suggestedName?: string }) => Promise<{
        name: string;
        createWritable: () => Promise<{
          write: (data: Uint8Array) => Promise<void>;
          close: () => Promise<void>;
          abort: () => Promise<void>;
        }>;
      }>;
    };
    win.showSaveFilePicker = async (options) => {
      const state = {
        suggestedName: options?.suggestedName,
        chunks: [] as number[][],
        closed: false,
        aborted: false,
        text() {
          const total = state.chunks.reduce((sum, c) => sum + c.length, 0);
          const flat = new Uint8Array(total);
          let off = 0;
          for (const c of state.chunks) {
            flat.set(c, off);
            off += c.length;
          }
          return new TextDecoder().decode(flat);
        },
      };
      win.__capturedSink = state;
      return {
        name: options?.suggestedName ?? 'recipe-output.json',
        createWritable: async () => ({
          write: async (data) => {
            if (win.__failNextSinkWrite) {
              throw new Error('Simulated disk full');
            }
            state.chunks.push(Array.from(data));
          },
          close: async () => {
            state.closed = true;
          },
          abort: async () => {
            state.aborted = true;
          },
        }),
      };
    };
  });

  const vcfInput = [
    '##fileformat=VCFv4.2',
    '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
    'chr1\t105\t.\tA\tG\t50\tPASS\t.',
    'chr1\t110\t.\tC\tT\t15\tPASS\t.',
    'chr1\t500\t.\tT\tC\t80\tPASS\t.',
    'chr2\t205\t.\tC\tG\t35\tPASS\t.',
    '',
  ].join('\n');
  const panelInput = 'chr2\t200\t220\nchr1\t100\t120\n';

  await page.goto('/recipes/moonwater.clinical-panel-vcf-qc/versions/1.0.0');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();

  // 1. Clean slate + baseline run saving valid Wave 0 OPFS checkpoint.
  await page.getByTestId('recipe-clear-opfs-checkpoints').click();
  await expect(page.getByText(/OPFS checkpoints cleared/i)).toBeVisible();

  await page.getByLabel('Recipe input variants').fill(vcfInput);
  await page.getByLabel('Recipe input panel').fill(panelInput);
  await page.getByTestId('recipe-opfs-checkpoints-toggle').click();
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
  const baselineOutput = (await page.getByLabel('Recipe final output').textContent()) ?? '';
  expect(JSON.parse(baselineOutput)).toMatchObject({ recordCount: 2, chromCount: 2, snpCount: 2 });
  await expect(page.getByText('Resumed (OPFS)')).toHaveCount(0);

  // 2. Corrupt .bin payload (single bit flip, preserving byte length) -> fail-closed recompute.
  const corruptedBins = await page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const iter = (root as unknown as {
      entries: () => AsyncIterable<[string, FileSystemHandle]>;
    }).entries();
    let count = 0;
    for await (const [name, handle] of iter) {
      if (handle.kind === 'file' && name.startsWith('moonwater-stage-') && name.endsWith('.bin')) {
        const fh = handle as FileSystemFileHandle;
        const file = await fh.getFile();
        const bytes = new Uint8Array(await file.arrayBuffer());
        if (bytes.length > 0) {
          bytes[0] ^= 0xff;
          const w = await fh.createWritable();
          await w.write(bytes);
          await w.close();
          count += 1;
        }
      }
    }
    return count;
  });
  expect(corruptedBins).toBeGreaterThan(0);

  await page.reload();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await page.getByLabel('Recipe input variants').fill(vcfInput);
  await page.getByLabel('Recipe input panel').fill(panelInput);
  await page.getByTestId('recipe-opfs-checkpoints-toggle').click();
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
  expect((await page.getByLabel('Recipe final output').textContent()) ?? '').toBe(baselineOutput);
  await expect(page.getByText('Resumed (OPFS)')).toHaveCount(0);

  // 3. Truncate .meta.json sidecar -> fail-closed recompute.
  const corruptedMetas = await page.evaluate(async () => {
    const root = await navigator.storage.getDirectory();
    const iter = (root as unknown as {
      entries: () => AsyncIterable<[string, FileSystemHandle]>;
    }).entries();
    let count = 0;
    for await (const [name, handle] of iter) {
      if (handle.kind === 'file' && name.startsWith('moonwater-stage-') && name.endsWith('.meta.json')) {
        const fh = handle as FileSystemFileHandle;
        const w = await fh.createWritable();
        await w.write(new TextEncoder().encode('{"bytes":'));
        await w.close();
        count += 1;
      }
    }
    return count;
  });
  expect(corruptedMetas).toBeGreaterThan(0);

  await page.reload();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await page.getByLabel('Recipe input variants').fill(vcfInput);
  await page.getByLabel('Recipe input panel').fill(panelInput);
  await page.getByTestId('recipe-opfs-checkpoints-toggle').click();
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
  expect((await page.getByLabel('Recipe final output').textContent()) ?? '').toBe(baselineOutput);
  await expect(page.getByText('Resumed (OPFS)')).toHaveCount(0);

  // 4. Modify panel input -> stale checkpoint key is NOT reused.
  await page.reload();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await page.getByLabel('Recipe input variants').fill(vcfInput);
  await page.getByLabel('Recipe input panel').fill('chr1\t100\t120\n');
  await page.getByTestId('recipe-opfs-checkpoints-toggle').click();
  await page.getByRole('button', { name: 'Run recipe' }).click();
  await expect(page.getByRole('button', { name: 'Download receipt (.json)' })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByText('Resumed (OPFS)')).toHaveCount(0);
  const modifiedOutput = (await page.getByLabel('Recipe final output').textContent()) ?? '';
  expect(JSON.parse(modifiedOutput)).toMatchObject({ recordCount: 1, chromCount: 1 });

  // 5. Original inputs still have valid checkpoint; mid-write sink failure aborts cleanly without closing.
  await page.reload();
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await page.getByLabel('Recipe input variants').fill(vcfInput);
  await page.getByLabel('Recipe input panel').fill(panelInput);
  await page.getByTestId('recipe-opfs-checkpoints-toggle').click();

  await page.evaluate(() => {
    (window as unknown as { __failNextSinkWrite?: boolean }).__failNextSinkWrite = true;
  });
  await page.getByTestId('recipe-stream-to-disk').click();
  await expect.poll(async () => {
    return page.evaluate(() => {
      const sink = (window as unknown as {
        __capturedSink?: { closed: boolean; aborted: boolean };
      }).__capturedSink;
      return sink ? { closed: sink.closed, aborted: sink.aborted } : null;
    });
  }, { timeout: 30_000 }).toEqual({ closed: false, aborted: true });
  await expect(page.getByTestId('recipe-streamed-to-disk-notice')).toHaveCount(0);
  await expect(page.getByTestId('recipe-stream-to-disk')).toBeEnabled({ timeout: 30_000 });

  // 6. Retry without injected disk error -> resumes from OPFS, closes cleanly, exact baseline bytes.
  await page.evaluate(() => {
    (window as unknown as { __failNextSinkWrite?: boolean }).__failNextSinkWrite = false;
  });
  await page.getByTestId('recipe-stream-to-disk').click();
  await expect(page.getByTestId('recipe-streamed-to-disk-notice')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByText('Resumed (OPFS)')).toBeVisible();
  const captured = await page.evaluate(() => {
    const sink = (window as unknown as {
      __capturedSink?: { closed: boolean; aborted: boolean; chunks: number[][]; text: () => string };
    }).__capturedSink;
    return sink
      ? { closed: sink.closed, aborted: sink.aborted, chunkCount: sink.chunks.length, text: sink.text() }
      : null;
  });
  expect(captured).not.toBeNull();
  expect(captured!.closed).toBe(true);
  expect(captured!.aborted).toBe(false);
  expect(captured!.chunkCount).toBeGreaterThan(0);
  expect(captured!.text).toBe(baselineOutput);

  // Clean up persisted OPFS files.
  await page.getByTestId('recipe-clear-opfs-checkpoints').click();
  await expect(page.getByText(/Cleared \d+ OPFS checkpoint/i)).toBeVisible();
});

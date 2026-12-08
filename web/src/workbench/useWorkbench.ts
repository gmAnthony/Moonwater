import { useCallback, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import type { ComparisonPolicy } from '../catalog/types.ts';
import type { ExpectationChoice } from '../catalog/model.ts';
import type { Artifact, Asset, Ref } from '../catalog/types.ts';
import { compareOutput, previewOutput, type Comparison } from './compare.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import {
  GZIP_DECOMPRESS_ABI,
  GZIP_DECOMPRESS_TOOL_ID,
  type GzipDecompressionSummary,
} from './gzipBoundary.ts';
import { assertAssetBudget } from './limits.ts';
import { capTimeout, sitePolicy } from './policy.ts';

export type WorkbenchPhase =
  | 'idle'
  | 'preparing'
  | 'ready'
  | 'running'
  | 'comparing'
  | 'completed'
  | 'canceled'
  | 'timed-out'
  | 'failed';

export type WorkbenchView = {
  phase: WorkbenchPhase;
  summary: string;
  failure?: FailureKind;
  comparison?: Comparison;
  decompression?: GzipDecompressionSummary;
  preview: string;
  previewTruncated: boolean;
  warnings: string[];
  snapshotId?: string;
  artifactSha256?: string;
  fixtureSha256?: string;
  configSha256?: string;
  outputSha256?: string;
};

export type LocalRunInput = {
  kind: 'local';
  filename: string;
  bytes: Uint8Array;
};

export type RunInput = {
  snapshotId: string;
  tool: Ref;
  exampleId: string;
  artifact: Artifact;
  input: Asset;
  localInput?: LocalRunInput;
  moduleAsset: Asset;
  config: Record<string, unknown>;
  expectation: ExpectationChoice;
  policy?: ComparisonPolicy;
  timeoutMs?: number;
  gzipDecompressArtifact?: Artifact;
};

type WorkerResponse =
  | { type: 'ready'; runId: number }
  | { type: 'result'; runId: number; outputBytes: ArrayBuffer; preview: unknown; warnings: string[] }
  | { type: 'error'; runId: number; failure: FailureKind; message: string };

const idleView: WorkbenchView = {
  phase: 'idle',
  summary: 'No run started.',
  preview: '',
  previewTruncated: false,
  warnings: [],
};

export function useWorkbench() {
  const [view, setView] = useState<WorkbenchView>(idleView);
  const runSeq = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const workerRef = useRef<Worker | null>(null);

  const stopWorker = useCallback(() => {
    abortRef.current?.abort();
    workerRef.current?.terminate();
    workerRef.current = null;
  }, []);

  const dismiss = useCallback(() => {
    runSeq.current += 1;
    stopWorker();
    setView(idleView);
  }, [stopWorker]);

  const cancel = useCallback(() => {
    runSeq.current += 1;
    stopWorker();
    setView({ ...idleView, phase: 'canceled', summary: 'Canceled. The worker was terminated.' });
  }, [stopWorker]);

  async function run(input: RunInput) {
    const runId = ++runSeq.current;
    stopWorker();
    const abort = new AbortController();
    abortRef.current = abort;
    let timer = 0;
    setView({ ...idleView, phase: 'preparing', summary: 'Preparing example. Fetching catalog assets.' });
    try {
      if (input.gzipDecompressArtifact && input.tool.id === GZIP_DECOMPRESS_TOOL_ID) {
        throw new WorkbenchError(
          'config',
          'Cannot combine opt-in gzip decompression with moonwater.gzip-decompress.',
        );
      }

      const configBytes = new TextEncoder().encode(canonicalJson(input.config));
      const expectedDeclared = input.expectation.kind === 'compare' ? input.expectation.asset.bytes : 0;
      const adapterId = input.artifact.demoAdapterId;
      const declaredInputBytes = input.localInput ? input.localInput.bytes.byteLength : input.input.bytes;
      const declaredModuleBytes = input.moduleAsset.bytes + (input.gzipDecompressArtifact?.asset.bytes ?? 0);

      assertAssetBudget({
        inputBytes: declaredInputBytes,
        moduleBytes: declaredModuleBytes,
        expectedBytes: expectedDeclared,
        configBytes: input.gzipDecompressArtifact ? 2 : configBytes.byteLength,
        adapterId: input.gzipDecompressArtifact ? GZIP_DECOMPRESS_ABI : adapterId,
      });

      const [fixture, moduleBytes, expectedBytes, gzipModuleBytes] = await Promise.all([
        input.localInput ? Promise.resolve(input.localInput.bytes) : fetchCatalogAsset(input.input, abort.signal),
        fetchCatalogAsset(input.moduleAsset, abort.signal),
        input.expectation.kind === 'compare' ? fetchCatalogAsset(input.expectation.asset, abort.signal) : Promise.resolve(undefined),
        input.gzipDecompressArtifact ? fetchCatalogAsset(input.gzipDecompressArtifact.asset, abort.signal) : Promise.resolve(undefined),
      ]);
      if (runSeq.current !== runId) return;

      const actualModuleBytes = moduleBytes.byteLength + (gzipModuleBytes?.byteLength ?? 0);
      assertAssetBudget({
        inputBytes: fixture.byteLength,
        moduleBytes: actualModuleBytes,
        expectedBytes: expectedBytes?.byteLength ?? 0,
        configBytes: input.gzipDecompressArtifact ? 2 : configBytes.byteLength,
        adapterId: input.gzipDecompressArtifact ? GZIP_DECOMPRESS_ABI : adapterId,
      });

      const worker = new Worker(new URL('./calibration.worker.ts', import.meta.url), { type: 'module' });
      workerRef.current = worker;

      let toolInputBytes = fixture;
      let decompression: GzipDecompressionSummary | undefined;

      const startTimer = () => {
        if (timer !== 0) return;
        timer = window.setTimeout(() => {
          if (runSeq.current !== runId) return;
          runSeq.current += 1;
          worker.terminate();
          if (workerRef.current === worker) workerRef.current = null;
          abort.abort();
          setView({ ...idleView, phase: 'timed-out', summary: 'Timed out. The worker was terminated.' });
        }, capTimeout(input.timeoutMs));
      };

      if (input.gzipDecompressArtifact && gzipModuleBytes) {
        const gzCopy = gzipModuleBytes.slice();
        worker.postMessage(
          { type: 'prepare', runId, adapterId: GZIP_DECOMPRESS_ABI, moduleBytes: gzCopy.buffer },
          [gzCopy.buffer],
        );
        const gzPrepared = await nextMessage(worker, runId, abort.signal);
        if (runSeq.current !== runId) return;
        if (gzPrepared.type === 'error') throw new WorkbenchError(gzPrepared.failure, gzPrepared.message);

        setView({ ...idleView, phase: 'running', summary: 'Decompressing gzip / BGZF input in a worker.' });
        startTimer();
        const decompressStart = performance.now();
        const compressedCopy = fixture.slice();
        worker.postMessage(
          { type: 'execute', runId, inputBytes: compressedCopy.buffer, config: {} },
          [compressedCopy.buffer],
        );
        const gzResult = await nextMessage(worker, runId, abort.signal);
        const decompressElapsedMs = Math.max(0, performance.now() - decompressStart);
        if (runSeq.current !== runId) return;
        if (gzResult.type === 'error') throw new WorkbenchError(gzResult.failure, gzResult.message);
        if (gzResult.type !== 'result') {
          throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
        }

        const decompressed = new Uint8Array(gzResult.outputBytes);
        assertAssetBudget({
          inputBytes: decompressed.byteLength,
          moduleBytes: actualModuleBytes,
          expectedBytes: expectedBytes?.byteLength ?? 0,
          configBytes: configBytes.byteLength,
          adapterId,
        });
        const decompressedSha256 = await sha256Hex(decompressed);
        if (runSeq.current !== runId) return;
        decompression = {
          artifactId: input.gzipDecompressArtifact.id,
          artifactSha256: input.gzipDecompressArtifact.asset.sha256,
          inputBytes: fixture.byteLength,
          outputBytes: decompressed.byteLength,
          elapsedMs: decompressElapsedMs,
          decompressedSha256,
        };
        toolInputBytes = decompressed;
      }

      const moduleCopy = moduleBytes.slice();
      worker.postMessage({ type: 'prepare', runId, adapterId, moduleBytes: moduleCopy.buffer }, [moduleCopy.buffer]);
      const prepared = await nextMessage(worker, runId, abort.signal);
      if (runSeq.current !== runId) return;
      if (prepared.type === 'error') throw new WorkbenchError(prepared.failure, prepared.message);
      if (!decompression) {
        setView({ ...idleView, phase: 'ready', summary: 'Ready. Starting execution.' });
        await Promise.resolve();
        if (runSeq.current !== runId) return;
      }
      setView({ ...idleView, phase: 'running', summary: 'Running in a worker.', decompression });
      startTimer();
      const inputCopy = toolInputBytes.slice();
      worker.postMessage({ type: 'execute', runId, inputBytes: inputCopy.buffer, config: input.config }, [inputCopy.buffer]);
      const result = await nextMessage(worker, runId, abort.signal);
      window.clearTimeout(timer);
      if (runSeq.current !== runId) return;
      worker.terminate();
      workerRef.current = null;
      if (result.type === 'error') throw new WorkbenchError(result.failure, result.message);
      if (result.type !== 'result') throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
      setView({
        ...idleView,
        phase: 'comparing',
        summary: 'Comparing with the published expected output.',
        decompression,
        warnings: result.warnings,
      });
      const output = new Uint8Array(result.outputBytes);
      const comparison = finishComparison(input, expectedBytes, output);
      const preview = previewOutput(output, sitePolicy.previewBudgetBytes);
      const [outputSha256, configSha256, fixtureSha256] = await Promise.all([
        sha256Hex(output),
        sha256Hex(new TextEncoder().encode(canonicalJson(input.config))),
        input.localInput ? sha256Hex(fixture) : Promise.resolve(input.input.sha256),
      ]);
      if (runSeq.current !== runId) return;
      setView({
        phase: 'completed',
        summary: `Completed. ${comparison.summary}`,
        comparison,
        decompression,
        preview: preview.text,
        previewTruncated: preview.truncated,
        warnings: result.warnings,
        snapshotId: input.snapshotId,
        artifactSha256: input.moduleAsset.sha256,
        fixtureSha256,
        configSha256,
        outputSha256,
      });
    } catch (error) {
      window.clearTimeout(timer);
      workerRef.current?.terminate();
      workerRef.current = null;
      if (runSeq.current !== runId) return;
      if (error instanceof DOMException && error.name === 'AbortError') return;
      const failure = error instanceof WorkbenchError ? error.failure : 'preparation';
      const message = error instanceof Error ? error.message : 'Execution failed.';
      setView({ ...idleView, phase: 'failed', failure, summary: message });
    }
  }

  return { view, run, cancel, dismiss };
}

function finishComparison(input: RunInput, expectedBytes: Uint8Array | undefined, output: Uint8Array): Comparison {
  if (input.expectation.kind === 'not-applicable') {
    return { status: 'not-applicable', summary: `Comparison not applicable. ${input.expectation.summary}` };
  }
  if (input.expectation.kind === 'unavailable') {
    const summary = input.expectation.summary.startsWith('Comparison')
      ? input.expectation.summary
      : `Comparison unavailable. ${input.expectation.summary}`;
    return { status: 'unavailable', summary };
  }
  if (!expectedBytes) {
    return { status: 'unavailable', summary: 'Comparison unavailable. Expected bytes were not loaded. This is not a pass.' };
  }
  return compareOutput(input.policy, expectedBytes, output);
}

function nextMessage(worker: Worker, runId: number, signal: AbortSignal): Promise<WorkerResponse> {
  return new Promise((resolve, reject) => {
    const onMessage = (event: MessageEvent<WorkerResponse>) => {
      if (event.data.runId !== runId) return;
      cleanup();
      resolve(event.data);
    };
    const onError = () => {
      cleanup();
      reject(new WorkbenchError('preparation', 'The execution worker failed. Execution was not started.'));
    };
    const onAbort = () => {
      cleanup();
      reject(new DOMException('The run was stopped.', 'AbortError'));
    };
    const cleanup = () => {
      worker.removeEventListener('message', onMessage);
      worker.removeEventListener('error', onError);
      signal.removeEventListener('abort', onAbort);
    };
    if (signal.aborted) {
      onAbort();
      return;
    }
    signal.addEventListener('abort', onAbort);
    worker.addEventListener('message', onMessage);
    worker.addEventListener('error', onError);
  });
}

import { useCallback, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import type { ComparisonPolicy } from '../catalog/types.ts';
import type { ExpectationChoice } from '../catalog/model.ts';
import type { Artifact, Asset, Ref } from '../catalog/types.ts';
import { compareOutput, previewOutput, type Comparison } from './compare.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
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
  preview: string;
  previewTruncated: boolean;
  warnings: string[];
  snapshotId?: string;
  artifactSha256?: string;
  fixtureSha256?: string;
  configSha256?: string;
  outputSha256?: string;
};

export type RunInput = {
  snapshotId: string;
  tool: Ref;
  exampleId: string;
  artifact: Artifact;
  input: Asset;
  moduleAsset: Asset;
  config: Record<string, unknown>;
  expectation: ExpectationChoice;
  policy?: ComparisonPolicy;
  timeoutMs?: number;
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
      const configBytes = new TextEncoder().encode(canonicalJson(input.config));
      const expectedDeclared = input.expectation.kind === 'compare' ? input.expectation.asset.bytes : 0;
      const adapterId = input.artifact.demoAdapterId;
      assertAssetBudget({
        inputBytes: input.input.bytes,
        moduleBytes: input.moduleAsset.bytes,
        expectedBytes: expectedDeclared,
        configBytes: configBytes.byteLength,
        adapterId,
      });
      const [fixture, moduleBytes, expectedBytes] = await Promise.all([
        fetchCatalogAsset(input.input, abort.signal),
        fetchCatalogAsset(input.moduleAsset, abort.signal),
        input.expectation.kind === 'compare' ? fetchCatalogAsset(input.expectation.asset, abort.signal) : Promise.resolve(undefined),
      ]);
      if (runSeq.current !== runId) return;
      assertAssetBudget({
        inputBytes: fixture.byteLength,
        moduleBytes: moduleBytes.byteLength,
        expectedBytes: expectedBytes?.byteLength ?? 0,
        configBytes: configBytes.byteLength,
        adapterId,
      });
      const worker = new Worker(new URL('./calibration.worker.ts', import.meta.url), { type: 'module' });
      workerRef.current = worker;
      const moduleCopy = moduleBytes.slice();
      worker.postMessage({ type: 'prepare', runId, adapterId, moduleBytes: moduleCopy.buffer }, [moduleCopy.buffer]);
      const prepared = await nextMessage(worker, runId, abort.signal);
      if (runSeq.current !== runId) return;
      if (prepared.type === 'error') throw new WorkbenchError(prepared.failure, prepared.message);
      setView({ ...idleView, phase: 'ready', summary: 'Ready. Starting execution.' });
      await Promise.resolve();
      if (runSeq.current !== runId) return;
      setView({ ...idleView, phase: 'running', summary: 'Running in a worker.' });
      timer = window.setTimeout(() => {
        if (runSeq.current !== runId) return;
        runSeq.current += 1;
        worker.terminate();
        abort.abort();
        setView({ ...idleView, phase: 'timed-out', summary: 'Timed out. The worker was terminated.' });
      }, capTimeout(input.timeoutMs));
      const inputCopy = fixture.slice();
      worker.postMessage({ type: 'execute', runId, inputBytes: inputCopy.buffer, config: input.config }, [inputCopy.buffer]);
      const result = await nextMessage(worker, runId, abort.signal);
      window.clearTimeout(timer);
      if (runSeq.current !== runId) return;
      worker.terminate();
      workerRef.current = null;
      if (result.type === 'error') throw new WorkbenchError(result.failure, result.message);
      if (result.type !== 'result') throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
      setView({ ...idleView, phase: 'comparing', summary: 'Comparing with the published expected output.', warnings: result.warnings });
      const output = new Uint8Array(result.outputBytes);
      const comparison = finishComparison(input, expectedBytes, output);
      const preview = previewOutput(output, sitePolicy.previewBudgetBytes);
      const [outputSha256, configSha256] = await Promise.all([
        sha256Hex(output),
        sha256Hex(new TextEncoder().encode(canonicalJson(input.config))),
      ]);
      if (runSeq.current !== runId) return;
      setView({
        phase: 'completed',
        summary: `Completed. ${comparison.summary}`,
        comparison,
        preview: preview.text,
        previewTruncated: preview.truncated,
        warnings: result.warnings,
        snapshotId: input.snapshotId,
        artifactSha256: input.moduleAsset.sha256,
        fixtureSha256: input.input.sha256,
        configSha256,
        outputSha256,
      });
    } catch (error) {
      window.clearTimeout(timer);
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

import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import type { Artifact, Ref } from '../catalog/types.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import {
  RECIPE_RUNNER_ABI,
  RecipeTimeoutError,
  createIdleRecipeState,
  runRecipePipeline,
  type RecipeRunState,
  type ResolvedRecipeStep,
  type StepExecutionInput,
  type StepExecutionOutput,
} from './recipeRunner.ts';

type WorkerResponse =
  | { type: 'ready'; runId: number }
  | { type: 'result'; runId: number; outputBytes: ArrayBuffer; preview: unknown; warnings: string[] }
  | { type: 'error'; runId: number; failure: FailureKind; message: string };

export function useRecipeRunner(steps: readonly ResolvedRecipeStep[], recipeRef?: Ref) {
  const [state, setState] = useState<RecipeRunState>(() => createIdleRecipeState(steps));
  const runSeq = useRef(0);
  const msgSeq = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const workerRef = useRef<Worker | null>(null);

  const stopWorker = useCallback(() => {
    abortRef.current?.abort();
    abortRef.current = null;
    workerRef.current?.terminate();
    workerRef.current = null;
  }, []);

  useEffect(() => stopWorker, [stopWorker]);

  const reset = useCallback(() => {
    runSeq.current += 1;
    stopWorker();
    setState(createIdleRecipeState(steps));
  }, [steps, stopWorker]);

  const cancel = useCallback(() => {
    runSeq.current += 1;
    stopWorker();
    setState((previous) => ({
      ...previous,
      phase: 'canceled',
      summary: 'Canceled. The execution worker was terminated.',
      activeStepIndex: undefined,
      steps: previous.steps.map((trace) =>
        trace.status === 'running' ? { ...trace, status: 'idle' } : trace,
      ),
    }));
  }, [stopWorker]);

  const run = useCallback(
    async (
      input: Uint8Array | Record<string, Uint8Array>,
      options?: { timeoutMs?: number; gzipDecompressArtifact?: Artifact },
    ) => {
      const runId = ++runSeq.current;
      stopWorker();
      const abort = new AbortController();
      abortRef.current = abort;
      const workerSlot: { current: Worker | null } = { current: null };

      const executeInWorker = async ({
        step,
        moduleBytes,
        inputBytes: stepInputBytes,
        inputPorts,
        config,
        timeoutMs,
        signal,
      }: StepExecutionInput): Promise<StepExecutionOutput> => {
        if (!workerSlot.current) {
          const created = new Worker(new URL('./calibration.worker.ts', import.meta.url), { type: 'module' });
          workerSlot.current = created;
          workerRef.current = created;
        }
        const activeWorker = workerSlot.current;
        const stepDeadline = performance.now() + timeoutMs;

        const prepareId = ++msgSeq.current;
        const moduleCopy = moduleBytes.slice();
        const adapterId = step.artifact.demoAdapterId ?? step.artifact.interface ?? RECIPE_RUNNER_ABI;
        activeWorker.postMessage(
          { type: 'prepare', runId: prepareId, adapterId, moduleBytes: moduleCopy.buffer },
          [moduleCopy.buffer],
        );
        const prepared = await nextMessage(
          activeWorker,
          prepareId,
          signal,
          stepDeadline - performance.now(),
          step.stepId,
        );
        if (prepared.type === 'error') {
          throw new WorkbenchError(prepared.failure, prepared.message);
        }
        if (prepared.type !== 'ready') {
          throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
        }

        const remainingForExec = stepDeadline - performance.now();
        if (remainingForExec <= 0) {
          activeWorker.terminate();
          throw new RecipeTimeoutError(`Timed out while running step "${step.stepId}". The execution worker was terminated.`);
        }

        const executeId = ++msgSeq.current;
        if (inputPorts) {
          const portBuffers: Record<string, ArrayBuffer> = {};
          const transfers: ArrayBuffer[] = [];
          for (const [portName, bytes] of Object.entries(inputPorts)) {
            const copy = bytes.slice();
            portBuffers[portName] = copy.buffer;
            transfers.push(copy.buffer);
          }
          activeWorker.postMessage(
            { type: 'execute', runId: executeId, inputs: portBuffers, config },
            transfers,
          );
        } else {
          const inputCopy = stepInputBytes.slice();
          activeWorker.postMessage(
            { type: 'execute', runId: executeId, inputBytes: inputCopy.buffer, config },
            [inputCopy.buffer],
          );
        }
        const result = await nextMessage(
          activeWorker,
          executeId,
          signal,
          remainingForExec,
          step.stepId,
        );
        if (result.type === 'error') {
          throw new WorkbenchError(result.failure, result.message);
        }
        if (result.type !== 'result') {
          throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
        }
        return {
          outputBytes: new Uint8Array(result.outputBytes),
          warnings: result.warnings,
        };
      };

      try {
        await runRecipePipeline(steps, input, {
          loadModule: (artifact, signal) => fetchCatalogAsset(artifact.asset, signal),
          executeStep: executeInWorker,
          recipeRef,
          gzipDecompressArtifact: options?.gzipDecompressArtifact,
          timeoutMs: options?.timeoutMs,
          signal: abort.signal,
          onUpdate: (next) => {
            if (runSeq.current === runId) setState(next);
          },
        });
      } finally {
        workerSlot.current?.terminate();
        if (workerRef.current === workerSlot.current) workerRef.current = null;
        if (abortRef.current === abort) abortRef.current = null;
      }
    },
    [recipeRef, steps, stopWorker],
  );

  return { state, run, cancel, reset };
}

function nextMessage(
  worker: Worker,
  msgId: number,
  signal: AbortSignal | undefined,
  timeoutMs: number,
  stepId: string,
): Promise<WorkerResponse> {
  return new Promise((resolve, reject) => {
    let settled = false;
    let timer = 0;

    const cleanup = () => {
      window.clearTimeout(timer);
      worker.removeEventListener('message', onMessage);
      worker.removeEventListener('error', onError);
      signal?.removeEventListener('abort', onAbort);
    };

    const finish = (callback: () => void) => {
      if (settled) return;
      settled = true;
      cleanup();
      callback();
    };

    const onMessage = (event: MessageEvent<WorkerResponse>) => {
      if (event.data.runId !== msgId) return;
      finish(() => resolve(event.data));
    };

    const onError = () => {
      finish(() => reject(new WorkbenchError('preparation', 'The execution worker failed. Execution was not started.')));
    };

    const onAbort = () => {
      finish(() => reject(new DOMException('The recipe run was canceled.', 'AbortError')));
    };

    if (signal?.aborted) {
      onAbort();
      return;
    }

    timer = window.setTimeout(() => {
      worker.terminate();
      finish(() =>
        reject(new RecipeTimeoutError(`Timed out while running step "${stepId}". The execution worker was terminated.`)),
      );
    }, Math.max(1, Math.ceil(timeoutMs)));

    signal?.addEventListener('abort', onAbort);
    worker.addEventListener('message', onMessage);
    worker.addEventListener('error', onError);
  });
}

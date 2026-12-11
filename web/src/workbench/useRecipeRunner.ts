import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { canonicalJson } from '../catalog/hash.ts';
import type { Artifact, Ref } from '../catalog/types.ts';
import type { StreamInputSource } from './adapter.ts';
import { resolveBrowserExecutionProfile, type BrowserExecutionProfileOptions } from './environment.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import { assertAssetBudget } from './limits.ts';
import type { StreamDigest } from './receipt.ts';
import {
  RECIPE_RUNNER_ABI,
  RECIPE_RUNNER_V2_ABI,
  RecipeTimeoutError,
  createIdleRecipeState,
  materializeStreamSource,
  runRecipePipeline,
  sourceByteLength,
  type RecipeInitialInput,
  type RecipeRunState,
  type RecipeStepExecutor,
  type ResolvedRecipeStep,
  type StepExecutionInput,
  type StepExecutionOutput,
} from './recipeRunner.ts';

type WorkerProgressMessage = {
  type: 'progress';
  runId: number;
  port: string;
  bytesProcessed: number;
  totalBytes: number;
  chunkBytes: number;
};

type WorkerResponse =
  | { type: 'ready'; runId: number; supportsStreaming?: boolean; streamPortOrder?: string[] }
  | WorkerProgressMessage
  | { type: 'result'; runId: number; outputBytes: ArrayBuffer; preview: unknown; warnings: string[] }
  | {
      type: 'stream-result';
      runId: number;
      outputBytes?: ArrayBuffer;
      outputBlob: Blob;
      previewBytes: ArrayBuffer;
      preview: unknown;
      warnings: string[];
      inputDigests: Record<string, StreamDigest>;
      outputDigest: StreamDigest;
      portOrder: string[];
      chunkBytes: number;
    }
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
      streaming: previous.streaming ? { ...previous.streaming, active: false } : undefined,
      steps: previous.steps.map((trace) =>
        trace.status === 'running' ? { ...trace, status: 'idle' } : trace,
      ),
    }));
  }, [stopWorker]);

  const run = useCallback(
    async (
      input: RecipeInitialInput,
      options?: {
        timeoutMs?: number;
        gzipDecompressArtifact?: Artifact;
        executionProfileOptions?: BrowserExecutionProfileOptions;
        chunkBytes?: number;
      },
    ) => {
      const runId = ++runSeq.current;
      stopWorker();
      const abort = new AbortController();
      abortRef.current = abort;
      const workerSlot: { current: Worker | null } = { current: null };

      const executeInWorker: RecipeStepExecutor = async ({
        step,
        moduleBytes,
        inputBytes: stepInputBytes,
        inputPorts,
        inputSource,
        inputPortSources,
        config,
        streamProfile,
        chunkBytes,
        totalModuleBytes,
        timeoutMs,
        signal,
        onStreamProgress,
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

        const isMultiPort =
          step.artifact.interface === RECIPE_RUNNER_V2_ABI
          || inputPorts !== undefined
          || inputPortSources !== undefined;

        const remainingForExec = stepDeadline - performance.now();
        if (remainingForExec <= 0) {
          activeWorker.terminate();
          throw new RecipeTimeoutError(`Timed out while running step "${step.stepId}". The execution worker was terminated.`);
        }

        if (prepared.supportsStreaming) {
          const profile = streamProfile ?? resolveBrowserExecutionProfile(options?.executionProfileOptions);
          const effectiveChunk = chunkBytes ?? profile.chunkBytes;
          const portOrder =
            prepared.streamPortOrder && prepared.streamPortOrder.length > 0
              ? prepared.streamPortOrder
              : isMultiPort
                ? Object.keys(inputPortSources ?? inputPorts ?? {}).sort()
                : [step.tool.inputs[0]?.name ?? 'input'];

          const streamInputs: Record<string, StreamInputSource> = {};
          const transferables: Transferable[] = [];

          if (isMultiPort) {
            const sources = inputPortSources ?? inputPorts ?? {};
            for (const [portName, src] of Object.entries(sources)) {
              if (src instanceof Uint8Array) {
                const copy = src.slice();
                streamInputs[portName] = copy;
                transferables.push(copy.buffer);
              } else {
                // Zero-copy structured clone of Blob / File into the worker!
                streamInputs[portName] = src;
              }
            }
          } else {
            const targetPort = portOrder[0];
            const src = inputSource ?? stepInputBytes;
            if (src instanceof Uint8Array) {
              const copy = src.slice();
              streamInputs[targetPort] = copy;
              transferables.push(copy.buffer);
            } else {
              streamInputs[targetPort] = src;
            }
          }

          const executeId = ++msgSeq.current;
          activeWorker.postMessage(
            {
              type: 'execute-stream',
              runId: executeId,
              streamInputs,
              config,
              meta: { maxDecompressedBytes: profile.maxDecompressedBytes },
              chunkBytes: effectiveChunk,
            },
            transferables,
          );

          const result = await nextTerminalMessage(
            activeWorker,
            executeId,
            signal,
            Math.max(remainingForExec, timeoutMs),
            step.stepId,
            (progress) => {
              onStreamProgress?.({
                port: progress.port,
                bytesProcessed: progress.bytesProcessed,
                totalBytes: progress.totalBytes,
                chunkBytes: progress.chunkBytes,
              });
            },
          );
          if (result.type === 'error') {
            throw new WorkbenchError(result.failure, result.message);
          }
          if (result.type !== 'stream-result') {
            throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
          }
          return {
            outputBytes: result.outputBytes ? new Uint8Array(result.outputBytes) : new Uint8Array(0),
            outputBytesOmitted: result.outputBytes === undefined,
            outputBlob: result.outputBlob,
            previewBytes: new Uint8Array(result.previewBytes),
            inputDigests: result.inputDigests,
            outputDigest: result.outputDigest,
            portOrder: result.portOrder,
            streamed: true,
            chunkBytes: result.chunkBytes,
            warnings: result.warnings,
          };
        }

        // Non-streaming WASM module: enforce contiguous browser policy budget BEFORE materializing any Blob.
        const configBytes = new TextEncoder().encode(canonicalJson(config));
        const stepTotalInputBytes = isMultiPort
          ? Object.values(inputPortSources ?? inputPorts ?? {}).reduce((sum, src) => sum + sourceByteLength(src), 0)
          : sourceByteLength(inputSource ?? stepInputBytes);
        assertAssetBudget({
          inputBytes: stepTotalInputBytes,
          moduleBytes: totalModuleBytes ?? moduleBytes.byteLength,
          expectedBytes: 0,
          configBytes: configBytes.byteLength,
          adapterId,
        });

        const executeId = ++msgSeq.current;
        if (isMultiPort) {
          const sources = inputPortSources ?? inputPorts ?? {};
          const portBuffers: Record<string, ArrayBuffer> = {};
          const transfers: ArrayBuffer[] = [];
          for (const [portName, src] of Object.entries(sources)) {
            const bytes = await materializeStreamSource(src);
            if (signal?.aborted) throw new DOMException('The recipe run was canceled.', 'AbortError');
            const copy = bytes.slice();
            portBuffers[portName] = copy.buffer;
            transfers.push(copy.buffer);
          }
          activeWorker.postMessage(
            { type: 'execute', runId: executeId, inputs: portBuffers, config },
            transfers,
          );
        } else {
          const bytes = inputSource ? await materializeStreamSource(inputSource) : stepInputBytes;
          if (signal?.aborted) throw new DOMException('The recipe run was canceled.', 'AbortError');
          const inputCopy = bytes.slice();
          activeWorker.postMessage(
            { type: 'execute', runId: executeId, inputBytes: inputCopy.buffer, config },
            [inputCopy.buffer],
          );
        }
        const result = await nextMessage(
          activeWorker,
          executeId,
          signal,
          stepDeadline - performance.now(),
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
          streamed: false,
          warnings: result.warnings,
        };
      };
      Object.defineProperty(executeInWorker, 'supportsStreaming', { value: true, enumerable: true });

      try {
        await runRecipePipeline(steps, input, {
          loadModule: (artifact, signal) => fetchCatalogAsset(artifact.asset, signal),
          executeStep: executeInWorker,
          recipeRef,
          gzipDecompressArtifact: options?.gzipDecompressArtifact,
          timeoutMs: options?.timeoutMs,
          executionProfileOptions: options?.executionProfileOptions,
          chunkBytes: options?.chunkBytes,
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
  return nextTerminalMessage(worker, msgId, signal, timeoutMs, stepId);
}

function nextTerminalMessage(
  worker: Worker,
  msgId: number,
  signal: AbortSignal | undefined,
  timeoutMs: number,
  stepId: string,
  onProgress?: (event: WorkerProgressMessage) => void,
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

    const armTimeout = () => {
      if (timer !== 0) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        worker.terminate();
        finish(() =>
          reject(new RecipeTimeoutError(`Timed out while running step "${stepId}". The execution worker was terminated.`)),
        );
      }, Math.max(1, Math.ceil(timeoutMs)));
    };

    const onMessage = (event: MessageEvent<WorkerResponse>) => {
      if (event.data.runId !== msgId) return;
      if (event.data.type === 'progress') {
        // Refresh inactivity timer whenever a chunk completes so multi-GB streams stay alive.
        armTimeout();
        onProgress?.(event.data);
        return;
      }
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

    armTimeout();
    signal?.addEventListener('abort', onAbort);
    worker.addEventListener('message', onMessage);
    worker.addEventListener('error', onError);
  });
}

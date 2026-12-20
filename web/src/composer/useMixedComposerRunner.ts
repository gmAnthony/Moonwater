import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { canonicalJson } from '../catalog/hash.ts';
import type { Artifact, Ref } from '../catalog/types.ts';
import type { StreamInputSource } from '../workbench/adapter.ts';
import { resolveBrowserExecutionProfile } from '../workbench/environment.ts';
import { WorkbenchError, type FailureKind } from '../workbench/errors.ts';
import { assertAssetBudget } from '../workbench/limits.ts';
import { openBrowserOpfsStageStore } from '../workbench/opfsStageStore.ts';
import type { StreamDigest } from '../workbench/receipt.ts';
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
} from '../workbench/recipeRunner.ts';
import { IncrementalSha256 } from '../workbench/sha256.ts';
import type { UseRecipeRunnerOptions } from '../workbench/useRecipeRunner.ts';
import type { OutputWritableSink } from '../workbench/useWorkbench.ts';
import {
  executeByoWasmStep,
  isByoWasmArtifactId,
  type ByoWasmModule,
} from './byoWasm.ts';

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

/**
 * Local browser DAG runner for recipes containing user-supplied BYO-WASM steps
 * alongside Moonwater catalog tools.
 *
 * - Custom BYO-WASM steps (`byo-wasm:...`) run locally via `executeByoWasmStep`
 *   using zero-import instantiation (`executeStream` or `MoonwaterAbiV1/V2Adapter`).
 * - Catalog steps delegate to the standard isolated catalog Web Worker.
 */
export function useMixedComposerRunner(
  steps: readonly ResolvedRecipeStep[],
  recipeRef: Ref | undefined,
  byoModules: ReadonlyMap<string, ByoWasmModule>,
) {
  const [state, setState] = useState<RecipeRunState>(() => createIdleRecipeState(steps));
  const runSeq = useRef(0);
  const msgSeq = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const workerRef = useRef<Worker | null>(null);
  const activeSinkRef = useRef<OutputWritableSink | null>(null);

  const stopWorker = useCallback(() => {
    abortRef.current?.abort();
    abortRef.current = null;
    workerRef.current?.terminate();
    workerRef.current = null;
    const sink = activeSinkRef.current;
    if (sink) {
      activeSinkRef.current = null;
      void sink.abort().catch(() => {});
    }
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
      options?: UseRecipeRunnerOptions,
    ) => {
      const runId = ++runSeq.current;
      stopWorker();
      const abort = new AbortController();
      abortRef.current = abort;
      const workerSlot: { current: Worker | null } = { current: null };
      const outputSink = options?.outputSink;
      activeSinkRef.current = outputSink ?? null;
      let sinkHandled = false;
      const abortThisSink = async (reason?: unknown) => {
        if (!outputSink || sinkHandled) return;
        sinkHandled = true;
        if (activeSinkRef.current === outputSink) {
          activeSinkRef.current = null;
        }
        await outputSink.abort(reason).catch(() => {});
      };

      const loadModule = async (artifact: Artifact, signal?: AbortSignal): Promise<Uint8Array> => {
        if (isByoWasmArtifactId(artifact.id)) {
          const loaded = byoModules.get(artifact.asset.sha256);
          if (!loaded) {
            throw new WorkbenchError(
              'preparation',
              `Missing local .wasm binary for custom step (expected SHA-256 ${artifact.asset.sha256}).`,
            );
          }
          // Fail-closed SHA-256 verification before passing bytes to the executor.
          const actualSha = new IncrementalSha256().update(loaded.bytes).digestHex();
          if (actualSha !== artifact.asset.sha256) {
            throw new WorkbenchError(
              'preparation',
              `SHA-256 mismatch on custom WASM binary "${loaded.filename}": expected ${artifact.asset.sha256}, observed ${actualSha}.`,
            );
          }
          return loaded.bytes;
        }
        return fetchCatalogAsset(artifact.asset, signal);
      };

      const executeMixedStep: RecipeStepExecutor = async (
        execInput: StepExecutionInput,
      ): Promise<StepExecutionOutput> => {
        if (isByoWasmArtifactId(execInput.step.artifact.id)) {
          return executeByoWasmStep(execInput);
        }

        const {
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
        } = execInput;

        if (!workerSlot.current) {
          const created = new Worker(
            new URL('../workbench/calibration.worker.ts', import.meta.url),
            { type: 'module' },
          );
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
        const prepared = await nextTerminalMessage(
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
          throw new WorkbenchError(
            'preparation',
            'The worker returned an unexpected message. Execution was not started.',
          );
        }

        const isMultiPort =
          step.artifact.interface === RECIPE_RUNNER_V2_ABI
          || inputPorts !== undefined
          || inputPortSources !== undefined;

        const remainingForExec = stepDeadline - performance.now();
        if (remainingForExec <= 0) {
          activeWorker.terminate();
          throw new RecipeTimeoutError(
            `Timed out while running step "${step.stepId}". The execution worker was terminated.`,
          );
        }

        if (prepared.supportsStreaming) {
          const profile =
            streamProfile ?? resolveBrowserExecutionProfile(options?.executionProfileOptions);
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
            throw new WorkbenchError(
              'preparation',
              'The worker returned an unexpected message. Execution was not started.',
            );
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

        const configBytes = new TextEncoder().encode(canonicalJson(config));
        const stepTotalInputBytes = isMultiPort
          ? Object.values(inputPortSources ?? inputPorts ?? {}).reduce(
              (sum, src) => sum + sourceByteLength(src),
              0,
            )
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
        const result = await nextTerminalMessage(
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
          throw new WorkbenchError(
            'preparation',
            'The worker returned an unexpected message. Execution was not started.',
          );
        }
        return {
          outputBytes: new Uint8Array(result.outputBytes),
          streamed: false,
          warnings: result.warnings,
        };
      };
      Object.defineProperty(executeMixedStep, 'supportsStreaming', { value: true, enumerable: true });

      try {
        const stageCutStore = options?.enableOpfsCheckpoints
          ? (await openBrowserOpfsStageStore({ keepCheckpoints: true })) ?? undefined
          : undefined;
        let writeChain = Promise.resolve();
        let sinkWriteError: Error | null = null;
        const onOutputChunk = outputSink
          ? (chunk: Uint8Array) => {
              const owned = chunk.slice();
              const next = writeChain.then(async () => {
                if (sinkWriteError || sinkHandled || runSeq.current !== runId) return;
                try {
                  await outputSink.write(owned);
                } catch (err) {
                  sinkWriteError = err instanceof Error ? err : new Error(String(err));
                  throw sinkWriteError;
                }
              });
              writeChain = next.catch(() => {});
              return next;
            }
          : undefined;
        const finalState = await runRecipePipeline(steps, input, {
          loadModule,
          executeStep: executeMixedStep,
          recipeRef,
          gzipDecompressArtifact: options?.gzipDecompressArtifact,
          timeoutMs: options?.timeoutMs,
          executionProfileOptions: options?.executionProfileOptions,
          chunkBytes: options?.chunkBytes,
          signal: abort.signal,
          streamToSink: Boolean(outputSink),
          onOutputChunk,
          stageCutStore,
          resumeFromCheckpoints: options?.resumeFromCheckpoints ?? options?.enableOpfsCheckpoints,
          onUpdate: (next) => {
            if (runSeq.current === runId) setState(next);
          },
        });
        await writeChain;
        if (sinkWriteError) {
          throw sinkWriteError;
        }
        if (outputSink) {
          if (finalState.phase === 'completed') {
            try {
              await outputSink.close();
              sinkHandled = true;
              if (activeSinkRef.current === outputSink) {
                activeSinkRef.current = null;
              }
            } catch (closeErr) {
              await abortThisSink(closeErr);
              throw closeErr;
            }
          } else {
            await abortThisSink(new Error(finalState.summary));
          }
        }
      } catch (error) {
        await abortThisSink(error);
        if (runSeq.current === runId) {
          const failure: FailureKind = error instanceof WorkbenchError ? error.failure : 'preparation';
          const message = error instanceof Error ? error.message : 'Execution failed.';
          setState((previous) => ({
            ...previous,
            phase: 'failed',
            summary: message,
            failure,
          }));
        }
      } finally {
        workerSlot.current?.terminate();
        if (workerRef.current === workerSlot.current) workerRef.current = null;
        if (abortRef.current === abort) abortRef.current = null;
      }
    },
    [byoModules, recipeRef, steps, stopWorker],
  );

  return { state, run, cancel, reset };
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
          reject(
            new RecipeTimeoutError(
              `Timed out while running step "${stepId}". The execution worker was terminated.`,
            ),
          ),
        );
      }, Math.max(1, Math.ceil(timeoutMs)));
    };

    const onMessage = (event: MessageEvent<WorkerResponse>) => {
      if (event.data.runId !== msgId) return;
      if (event.data.type === 'progress') {
        armTimeout();
        onProgress?.(event.data);
        return;
      }
      finish(() => resolve(event.data));
    };

    const onError = () => {
      finish(() =>
        reject(new WorkbenchError('preparation', 'The execution worker failed. Execution was not started.')),
      );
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

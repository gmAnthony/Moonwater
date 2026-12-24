import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import type { Artifact, RecipeOutputBinding, Ref } from '../catalog/types.ts';
import type { StreamInputSource } from './adapter.ts';
import { type BrowserExecutionProfileOptions } from './environment.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import { capTimeout } from './policy.ts';
import {
  RecipeTimeoutError,
  createIdleRecipeState,
  createInitialStepTraces,
  inputValueByteLength,
  isStreamInputSource,
  sourceByteLength,
  type RecipeInitialInput,
  type RecipeInitialInputValue,
  type RecipeRunState,
  type ResolvedRecipeStep,
} from './recipeRunner.ts';
import type { OutputWritableSink } from './useWorkbench.ts';

type WorkerRecipeResponse =
  | { type: 'recipe-state'; runId: number; state: RecipeRunState }
  | { type: 'output-chunk'; runId: number; seq: number; port?: string; chunk: ArrayBuffer }
  | { type: 'recipe-done'; runId: number; state: RecipeRunState }
  | { type: 'error'; runId: number; failure: FailureKind; message: string };

export type UseRecipeRunnerOptions = {
  timeoutMs?: number;
  gzipDecompressArtifact?: Artifact;
  executionProfileOptions?: BrowserExecutionProfileOptions;
  chunkBytes?: number;
  outputSink?: OutputWritableSink;
  /** Per-port disk sinks for ADR-0026 named outputs (e.g. `{ alignments, index }`). */
  outputSinks?: Record<string, OutputWritableSink>;
  recipeOutputs?: readonly RecipeOutputBinding[];
  enableOpfsCheckpoints?: boolean;
  resumeFromCheckpoints?: boolean;
};

export function useRecipeRunner(steps: readonly ResolvedRecipeStep[], recipeRef?: Ref) {
  const [state, setState] = useState<RecipeRunState>(() => createIdleRecipeState(steps));
  const runSeq = useRef(0);
  const msgSeq = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const workerRef = useRef<Worker | null>(null);
  const activeRunMsgIdRef = useRef<number | null>(null);
  const activeSinksRef = useRef<OutputWritableSink[]>([]);

  const stopWorker = useCallback((terminateWorker = true) => {
    abortRef.current?.abort();
    abortRef.current = null;
    if (activeRunMsgIdRef.current !== null && workerRef.current) {
      workerRef.current.postMessage({ type: 'cancel-recipe', runId: activeRunMsgIdRef.current });
      activeRunMsgIdRef.current = null;
    }
    if (terminateWorker) {
      workerRef.current?.terminate();
      workerRef.current = null;
    }
    const sinks = activeSinksRef.current;
    if (sinks.length > 0) {
      activeSinksRef.current = [];
      for (const sink of sinks) {
        void sink.abort().catch(() => {});
      }
    }
  }, []);

  useEffect(() => () => stopWorker(true), [stopWorker]);

  const reset = useCallback(() => {
    runSeq.current += 1;
    stopWorker(true);
    setState(createIdleRecipeState(steps));
  }, [steps, stopWorker]);

  const cancel = useCallback(() => {
    runSeq.current += 1;
    stopWorker(true);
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
      // Abort any prior in-flight run without tearing down the warm cached Worker unless it is mid-execution.
      stopWorker(activeRunMsgIdRef.current !== null);
      const abort = new AbortController();
      abortRef.current = abort;

      const outputSink = options?.outputSink;
      const outputSinks = options?.outputSinks;
      const allSinks: OutputWritableSink[] = [
        ...(outputSink ? [outputSink] : []),
        ...(outputSinks ? Object.values(outputSinks) : []),
      ];
      activeSinksRef.current = allSinks;
      let sinksHandled = false;
      const abortAllSinks = async (reason?: unknown) => {
        if (allSinks.length === 0 || sinksHandled) return;
        sinksHandled = true;
        if (activeSinksRef.current === allSinks) {
          activeSinksRef.current = [];
        }
        await Promise.all(allSinks.map((sink) => sink.abort(reason).catch(() => {})));
      };

      const traces = createInitialStepTraces(steps);
      if (steps.length === 0) {
        await abortAllSinks(new Error('Recipe defines no steps.'));
        setState({
          phase: 'failed',
          summary: 'Recipe defines no steps. Execution was not started.',
          steps: traces,
          streamingStepIds: [],
          failure: 'preparation',
        });
        return;
      }

      const isMulti = !isStreamInputSource(input);
      const totalInitialBytes = isMulti
        ? Object.values(input).reduce((sum, src) => sum + inputValueByteLength(src), 0)
        : sourceByteLength(input);

      const uniqueArtifacts = new Map<string, Artifact>();
      if (options?.gzipDecompressArtifact) {
        uniqueArtifacts.set(options.gzipDecompressArtifact.id, options.gzipDecompressArtifact);
      }
      for (const step of steps) {
        uniqueArtifacts.set(step.artifact.id, step.artifact);
      }

      const sinkLabels = allSinks.map((sink) => sink.filename).join(', ');
      setState({
        phase: 'preparing',
        summary: allSinks.length > 0
          ? `Preparing ${uniqueArtifacts.size} verified WASM ${uniqueArtifacts.size === 1 ? 'module' : 'modules'} to stream to ${sinkLabels}.`
          : `Preparing ${uniqueArtifacts.size} verified WASM ${uniqueArtifacts.size === 1 ? 'module' : 'modules'}.`,
        steps: traces,
        streamingStepIds: [],
        inputBytes: totalInitialBytes,
      });

      try {
        const fetched = await Promise.all(
          [...uniqueArtifacts.values()].map(async (artifact) => {
            const bytes = await fetchCatalogAsset(artifact.asset, abort.signal);
            return [artifact.id, bytes] as const;
          }),
        );
        if (runSeq.current !== runId || abort.signal.aborted) {
          await abortAllSinks(new Error('Canceled.'));
          return;
        }

        if (!workerRef.current) {
          workerRef.current = new Worker(new URL('./calibration.worker.ts', import.meta.url), {
            type: 'module',
          });
        }
        const worker = workerRef.current;

        const modulesByArtifactId: Record<string, ArrayBuffer> = {};
        const transfers: ArrayBuffer[] = [];
        for (const [artifactId, bytes] of fetched) {
          const owned = bytes.slice();
          modulesByArtifactId[artifactId] = owned.buffer;
          transfers.push(owned.buffer);
        }

        const cloneSource = (src: StreamInputSource): StreamInputSource => {
          if (src instanceof Uint8Array) {
            const owned = src.slice();
            transfers.push(owned.buffer);
            return owned;
          }
          return src;
        };

        let initialInputPayload: RecipeInitialInput;
        if (isMulti) {
          const clonedMap: Record<string, RecipeInitialInputValue> = {};
          for (const [portName, src] of Object.entries(input)) {
            if (Array.isArray(src)) {
              clonedMap[portName] = src.map((item) => cloneSource(item));
            } else {
              clonedMap[portName] = cloneSource(src as StreamInputSource);
            }
          }
          initialInputPayload = clonedMap;
        } else {
          initialInputPayload = cloneSource(input);
        }

        const msgId = ++msgSeq.current;
        activeRunMsgIdRef.current = msgId;
        const timeoutMs = capTimeout(options?.timeoutMs);

        const writeChains = new Map<string, Promise<void>>();
        let sinkWriteError: Error | null = null;

        const finalState = await new Promise<RecipeRunState>((resolve, reject) => {
          let settled = false;
          let timer = 0;

          const cleanup = () => {
            window.clearTimeout(timer);
            worker.removeEventListener('message', onMessage);
            worker.removeEventListener('error', onError);
            abort.signal.removeEventListener('abort', onAbort);
          };

          const finish = (cb: () => void) => {
            if (settled) return;
            settled = true;
            if (activeRunMsgIdRef.current === msgId) activeRunMsgIdRef.current = null;
            cleanup();
            cb();
          };

          const armTimeout = () => {
            if (timer !== 0) window.clearTimeout(timer);
            timer = window.setTimeout(() => {
              worker.terminate();
              if (workerRef.current === worker) workerRef.current = null;
              finish(() => reject(new RecipeTimeoutError('Timed out. The execution worker was terminated.')));
            }, Math.max(1, Math.ceil(timeoutMs)));
          };

          const onMessage = (event: MessageEvent<WorkerRecipeResponse>) => {
            const msg = event.data;
            if (msg.runId !== msgId) return;
            if (msg.type === 'output-chunk') {
              const targetSink = msg.port ? outputSinks?.[msg.port] : outputSink;
              if (!targetSink) return;
              const chainKey = msg.port ?? '__default__';
              const chunkCopy = new Uint8Array(msg.chunk);
              const prevChain = writeChains.get(chainKey) ?? Promise.resolve();
              const nextChain = prevChain.then(async () => {
                if (sinkWriteError || sinksHandled || runSeq.current !== runId) return;
                try {
                  await targetSink.write(chunkCopy);
                  armTimeout();
                  if (runSeq.current === runId) {
                    worker.postMessage({ type: 'output-chunk-ack', runId: msgId, seq: msg.seq });
                  }
                } catch (err) {
                  const errorObj = err instanceof Error ? err : new Error(String(err));
                  sinkWriteError = errorObj;
                  if (runSeq.current === runId) {
                    worker.postMessage({
                      type: 'output-chunk-error',
                      runId: msgId,
                      seq: msg.seq,
                      message: `Failed to write streamed output to "${targetSink.filename}": ${errorObj.message}`,
                    });
                  }
                }
              });
              writeChains.set(chainKey, nextChain);
              return;
            }
            if (msg.type === 'recipe-state') {
              armTimeout();
              if (runSeq.current === runId) setState(msg.state);
              return;
            }
            if (msg.type === 'recipe-done') {
              const doneState = msg.state;
              finish(() => resolve(doneState));
              return;
            }
            if (msg.type === 'error') {
              const { failure, message } = msg;
              finish(() => reject(new WorkbenchError(failure, message)));
            }
          };

          const onError = () => {
            worker.terminate();
            if (workerRef.current === worker) workerRef.current = null;
            finish(() => reject(new WorkbenchError('preparation', 'The execution worker failed. Execution was not started.')));
          };

          const onAbort = () => {
            finish(() => reject(new DOMException('The recipe run was canceled.', 'AbortError')));
          };

          if (abort.signal.aborted) {
            onAbort();
            return;
          }

          armTimeout();
          abort.signal.addEventListener('abort', onAbort);
          worker.addEventListener('message', onMessage);
          worker.addEventListener('error', onError);

          const outputSinkNames = outputSinks ? Object.keys(outputSinks) : undefined;
          worker.postMessage(
            {
              type: 'run-recipe',
              runId: msgId,
              steps,
              ...(options?.recipeOutputs ? { recipeOutputs: options.recipeOutputs } : {}),
              initialInput: initialInputPayload,
              modulesByArtifactId,
              recipeRef,
              gzipDecompressArtifact: options?.gzipDecompressArtifact,
              timeoutMs: options?.timeoutMs,
              executionProfileOptions: options?.executionProfileOptions,
              chunkBytes: options?.chunkBytes,
              ...(outputSink ? { streamToSink: true } : {}),
              ...(outputSinkNames && outputSinkNames.length > 0 ? { outputSinkNames } : {}),
              ...(options?.enableOpfsCheckpoints ? { enableOpfsCheckpoints: true } : {}),
              ...(options?.resumeFromCheckpoints !== undefined
                ? { resumeFromCheckpoints: options.resumeFromCheckpoints }
                : {}),
            },
            transfers,
          );
        });

        await Promise.all(writeChains.values());
        if (sinkWriteError) {
          throw sinkWriteError;
        }
        if (allSinks.length > 0) {
          if (finalState.phase === 'completed') {
            try {
              for (const sink of allSinks) {
                await sink.close();
              }
              sinksHandled = true;
              if (activeSinksRef.current === allSinks) {
                activeSinksRef.current = [];
              }
            } catch (closeErr) {
              await abortAllSinks(closeErr);
              throw new WorkbenchError(
                'preparation',
                `Failed to finalize streamed output (${sinkLabels}): ${closeErr instanceof Error ? closeErr.message : String(closeErr)}`,
              );
            }
          } else {
            await abortAllSinks(new Error(finalState.summary));
          }
        }

        if (runSeq.current === runId) {
          setState(finalState);
        }
      } catch (error) {
        await abortAllSinks(error);
        if (runSeq.current !== runId) return;
        if (error instanceof DOMException && error.name === 'AbortError') {
          setState((previous) => ({
            ...previous,
            phase: 'canceled',
            summary: 'Canceled. The execution worker was terminated.',
            activeStepIndex: undefined,
            streaming: previous.streaming ? { ...previous.streaming, active: false } : undefined,
            steps: previous.steps.map((t) => (t.status === 'running' ? { ...t, status: 'idle' } : t)),
          }));
          return;
        }
        if (error instanceof RecipeTimeoutError) {
          setState((previous) => ({
            ...previous,
            phase: 'timed-out',
            summary: error.message,
            activeStepIndex: undefined,
            streaming: previous.streaming ? { ...previous.streaming, active: false } : undefined,
          }));
          return;
        }
        const failure: FailureKind = error instanceof WorkbenchError ? error.failure : 'preparation';
        const message = error instanceof Error ? error.message : 'Execution failed.';
        setState({
          phase: 'failed',
          summary: message,
          steps: traces,
          streamingStepIds: [],
          inputBytes: totalInitialBytes,
          failure,
        });
      } finally {
        if (abortRef.current === abort) abortRef.current = null;
      }
    },
    [recipeRef, steps, stopWorker],
  );

  return { state, run, cancel, reset };
}

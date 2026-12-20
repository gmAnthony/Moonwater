import { useCallback, useEffect, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import type { Artifact, Ref } from '../catalog/types.ts';
import type { StreamInputSource } from './adapter.ts';
import { type BrowserExecutionProfileOptions } from './environment.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import { capTimeout } from './policy.ts';
import {
  RecipeTimeoutError,
  createIdleRecipeState,
  createInitialStepTraces,
  isStreamInputSource,
  sourceByteLength,
  type RecipeInitialInput,
  type RecipeRunState,
  type ResolvedRecipeStep,
} from './recipeRunner.ts';
import type { OutputWritableSink } from './useWorkbench.ts';

type WorkerRecipeResponse =
  | { type: 'recipe-state'; runId: number; state: RecipeRunState }
  | { type: 'output-chunk'; runId: number; seq: number; chunk: ArrayBuffer }
  | { type: 'recipe-done'; runId: number; state: RecipeRunState }
  | { type: 'error'; runId: number; failure: FailureKind; message: string };

export type UseRecipeRunnerOptions = {
  timeoutMs?: number;
  gzipDecompressArtifact?: Artifact;
  executionProfileOptions?: BrowserExecutionProfileOptions;
  chunkBytes?: number;
  outputSink?: OutputWritableSink;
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
  const activeSinkRef = useRef<OutputWritableSink | null>(null);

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
    const sink = activeSinkRef.current;
    if (sink) {
      activeSinkRef.current = null;
      void sink.abort().catch(() => {});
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

      const traces = createInitialStepTraces(steps);
      if (steps.length === 0) {
        await abortThisSink(new Error('Recipe defines no steps.'));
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
        ? Object.values(input).reduce((sum, src) => sum + sourceByteLength(src), 0)
        : sourceByteLength(input);

      const uniqueArtifacts = new Map<string, Artifact>();
      if (options?.gzipDecompressArtifact) {
        uniqueArtifacts.set(options.gzipDecompressArtifact.id, options.gzipDecompressArtifact);
      }
      for (const step of steps) {
        uniqueArtifacts.set(step.artifact.id, step.artifact);
      }

      setState({
        phase: 'preparing',
        summary: outputSink
          ? `Preparing ${uniqueArtifacts.size} verified WASM ${uniqueArtifacts.size === 1 ? 'module' : 'modules'} to stream to ${outputSink.filename}.`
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
          await abortThisSink(new Error('Canceled.'));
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

        let initialInputPayload: RecipeInitialInput;
        if (isMulti) {
          const clonedMap: Record<string, StreamInputSource> = {};
          for (const [portName, src] of Object.entries(input)) {
            if (src instanceof Uint8Array) {
              const owned = src.slice();
              clonedMap[portName] = owned;
              transfers.push(owned.buffer);
            } else {
              clonedMap[portName] = src;
            }
          }
          initialInputPayload = clonedMap;
        } else if (input instanceof Uint8Array) {
          const owned = input.slice();
          initialInputPayload = owned;
          transfers.push(owned.buffer);
        } else {
          initialInputPayload = input;
        }

        const msgId = ++msgSeq.current;
        activeRunMsgIdRef.current = msgId;
        const timeoutMs = capTimeout(options?.timeoutMs);

        let writeChain = Promise.resolve();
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
              if (!outputSink) return;
              const chunkCopy = new Uint8Array(msg.chunk);
              writeChain = writeChain.then(async () => {
                if (sinkWriteError || sinkHandled || runSeq.current !== runId) return;
                try {
                  await outputSink.write(chunkCopy);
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
                      message: `Failed to write streamed output to "${outputSink.filename}": ${errorObj.message}`,
                    });
                  }
                }
              });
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

          worker.postMessage(
            {
              type: 'run-recipe',
              runId: msgId,
              steps,
              initialInput: initialInputPayload,
              modulesByArtifactId,
              recipeRef,
              gzipDecompressArtifact: options?.gzipDecompressArtifact,
              timeoutMs: options?.timeoutMs,
              executionProfileOptions: options?.executionProfileOptions,
              chunkBytes: options?.chunkBytes,
              ...(outputSink ? { streamToSink: true } : {}),
              ...(options?.enableOpfsCheckpoints ? { enableOpfsCheckpoints: true } : {}),
              ...(options?.resumeFromCheckpoints !== undefined
                ? { resumeFromCheckpoints: options.resumeFromCheckpoints }
                : {}),
            },
            transfers,
          );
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
              throw new WorkbenchError(
                'preparation',
                `Failed to finalize streamed output "${outputSink.filename}": ${closeErr instanceof Error ? closeErr.message : String(closeErr)}`,
              );
            }
          } else {
            await abortThisSink(new Error(finalState.summary));
          }
        }

        if (runSeq.current === runId) {
          setState(finalState);
        }
      } catch (error) {
        await abortThisSink(error);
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

import type { Artifact, RecipeOutputBinding, Ref } from '../catalog/types.ts';
import {
  createAdapter,
  type DemoAdapter,
  type StreamExecutionMeta,
  type StreamPortInput,
} from './adapter.ts';
import type { BrowserExecutionProfileOptions } from './environment.ts';
import { WorkbenchError } from './errors.ts';
import { openBrowserOpfsStageStore } from './opfsStageStore.ts';
import {
  createAdapterStepExecutor,
  runRecipePipeline,
  type RecipeInitialInput,
  type RecipeRunState,
  type ResolvedRecipeStep,
} from './recipeRunner.ts';

type WorkerHost = {
  fetch: typeof fetch;
  XMLHttpRequest: typeof XMLHttpRequest;
  WebSocket: typeof WebSocket;
  onmessage: ((event: MessageEvent) => void) | null;
  postMessage: (message: unknown, transfer?: Transferable[]) => void;
};

const scope = self as unknown as WorkerHost;
const networkDisabled = () => Promise.reject(new Error('Network is disabled in the execution worker'));
scope.fetch = networkDisabled as typeof fetch;
scope.XMLHttpRequest = function blockedRequest() {
  throw new Error('Network is disabled in the execution worker');
} as unknown as typeof XMLHttpRequest;
scope.WebSocket = function blockedSocket() {
  throw new Error('Network is disabled in the execution worker');
} as unknown as typeof WebSocket;

const MAX_COMPILED_MODULE_CACHE = 16;
const PROGRESS_THROTTLE_MS = 40;
const compiledModuleCache = new Map<string, WebAssembly.Module>();

async function compileCachedModule(cacheKey: string, moduleBytes: Uint8Array): Promise<WebAssembly.Module> {
  const existing = compiledModuleCache.get(cacheKey);
  if (existing) {
    // Refresh LRU recency order.
    compiledModuleCache.delete(cacheKey);
    compiledModuleCache.set(cacheKey, existing);
    return existing;
  }
  const owned = new Uint8Array(moduleBytes.byteLength);
  owned.set(moduleBytes);
  const compiled = await WebAssembly.compile(owned);
  if (compiledModuleCache.size >= MAX_COMPILED_MODULE_CACHE) {
    const oldestKey = compiledModuleCache.keys().next().value;
    if (oldestKey !== undefined) compiledModuleCache.delete(oldestKey);
  }
  compiledModuleCache.set(cacheKey, compiled);
  return compiled;
}

let adapter: DemoAdapter | null = null;
const recipeAborts = new Map<number, AbortController>();
const pendingChunkAcks = new Map<string, { resolve: () => void; reject: (err: Error) => void }>();

function rejectPendingChunkAcks(runId: number, reason: string): void {
  const runPrefix = `${runId}:`;
  for (const [key, pending] of pendingChunkAcks) {
    if (key.startsWith(runPrefix)) {
      pendingChunkAcks.delete(key);
      pending.reject(new WorkbenchError('preparation', reason));
    }
  }
}

type WorkerRequest = {
  type: string;
  runId: number;
  adapterId?: string;
  moduleBytes?: ArrayBuffer;
  gzipModuleBytes?: ArrayBuffer;
  decompressPorts?: string[];
  inputBytes?: ArrayBuffer;
  inputs?: Record<string, ArrayBuffer>;
  streamInputs?: Record<string, StreamPortInput>;
  config?: unknown;
  meta?: StreamExecutionMeta;
  chunkBytes?: number;
  streamToSink?: boolean;
  outputSinkNames?: string[];
  enableOpfsCheckpoints?: boolean;
  resumeFromCheckpoints?: boolean;
  seq?: number;
  message?: string;
  steps?: ResolvedRecipeStep[];
  recipeOutputs?: RecipeOutputBinding[];
  initialInput?: RecipeInitialInput;
  modulesByArtifactId?: Record<string, ArrayBuffer>;
  recipeRef?: Ref;
  gzipDecompressArtifact?: Artifact;
  timeoutMs?: number;
  executionProfileOptions?: BrowserExecutionProfileOptions;
};

scope.onmessage = (event: MessageEvent<WorkerRequest>) => {
  void handle(event.data);
};

async function handle(message: WorkerRequest) {
  try {
    if (message.type === 'output-chunk-ack') {
      if (message.seq !== undefined) {
        const key = `${message.runId}:${message.seq}`;
        const pending = pendingChunkAcks.get(key);
        if (pending) {
          pendingChunkAcks.delete(key);
          pending.resolve();
        }
      }
      return;
    }
    if (message.type === 'output-chunk-error') {
      if (message.seq !== undefined) {
        const key = `${message.runId}:${message.seq}`;
        const pending = pendingChunkAcks.get(key);
        if (pending) {
          pendingChunkAcks.delete(key);
          pending.reject(
            new WorkbenchError('preparation', message.message ?? 'Failed to write output chunk to disk sink.'),
          );
        }
      }
      return;
    }
    if (message.type === 'cancel-recipe') {
      recipeAborts.get(message.runId)?.abort();
      recipeAborts.delete(message.runId);
      rejectPendingChunkAcks(message.runId, 'Recipe execution was canceled before output chunk write completed.');
      return;
    }
    if (message.type === 'run-recipe') {
      if (!message.steps || !message.initialInput || !message.modulesByArtifactId) {
        throw new WorkbenchError('preparation', 'Recipe execution payload is incomplete. Execution was not started.');
      }
      const abort = new AbortController();
      recipeAborts.set(message.runId, abort);

      const moduleMap = new Map<string, Uint8Array>();
      for (const [artifactId, buf] of Object.entries(message.modulesByArtifactId)) {
        moduleMap.set(artifactId, new Uint8Array(buf));
      }

      const executeStep = createAdapterStepExecutor({
        compileModule: compileCachedModule,
      });

      const stageCutStore = message.enableOpfsCheckpoints
        ? (await openBrowserOpfsStageStore({ keepCheckpoints: true })) ?? undefined
        : undefined;

      let nextChunkSeq = 0;
      const runPrefix = `${message.runId}:`;
      const onOutputChunk = message.streamToSink
        ? (chunk: Uint8Array) =>
            new Promise<void>((resolve, reject) => {
              if (abort.signal.aborted) {
                reject(new DOMException('The recipe run was canceled.', 'AbortError'));
                return;
              }
              const seq = nextChunkSeq++;
              const key = `${runPrefix}${seq}`;
              pendingChunkAcks.set(key, { resolve, reject });
              const buf = chunk.slice().buffer;
              scope.postMessage({ type: 'output-chunk', runId: message.runId, seq, chunk: buf }, [buf]);
            })
        : undefined;

      const onNamedOutputChunk =
        message.outputSinkNames && message.outputSinkNames.length > 0
          ? (port: string, chunk: Uint8Array) =>
              new Promise<void>((resolve, reject) => {
                if (abort.signal.aborted) {
                  reject(new DOMException('The recipe run was canceled.', 'AbortError'));
                  return;
                }
                const seq = nextChunkSeq++;
                const key = `${runPrefix}${seq}`;
                pendingChunkAcks.set(key, { resolve, reject });
                const buf = chunk.slice().buffer;
                scope.postMessage({ type: 'output-chunk', runId: message.runId, seq, port, chunk: buf }, [buf]);
              })
          : undefined;

      let lastPostTime = 0;
      let lastKey = '';
      try {
        const finalState = await runRecipePipeline(message.steps, message.initialInput, {
          loadModule: async (artifact) => {
            const bytes = moduleMap.get(artifact.id);
            if (!bytes) {
              throw new WorkbenchError('preparation', `WASM artifact "${artifact.id}" was not loaded.`);
            }
            return bytes;
          },
          executeStep,
          recipeRef: message.recipeRef,
          recipeOutputs: message.recipeOutputs,
          gzipDecompressArtifact: message.gzipDecompressArtifact,
          timeoutMs: message.timeoutMs,
          executionProfileOptions: message.executionProfileOptions,
          chunkBytes: message.chunkBytes,
          signal: abort.signal,
          streamToSink: message.streamToSink,
          onOutputChunk,
          outputSinkNames: message.outputSinkNames,
          onNamedOutputChunk,
          stageCutStore,
          resumeFromCheckpoints: message.resumeFromCheckpoints ?? message.enableOpfsCheckpoints,
          onUpdate: (snapshot: RecipeRunState) => {
            const statusKey = `${snapshot.phase}|${snapshot.activeStepIndex ?? -1}|${snapshot.steps.map((s) => `${s.status}${s.resumedFromCheckpoint ? 'R' : ''}`).join(',')}|${snapshot.streaming?.port ?? ''}`;
            const nowMs = performance.now();
            const isTerminalTick =
              snapshot.phase !== 'running'
              || statusKey !== lastKey
              || (snapshot.streaming !== undefined
                && snapshot.streaming.totalBytes > 0
                && snapshot.streaming.bytesProcessed >= snapshot.streaming.totalBytes);
            if (!isTerminalTick && nowMs - lastPostTime < PROGRESS_THROTTLE_MS) {
              return;
            }
            lastKey = statusKey;
            lastPostTime = nowMs;
            scope.postMessage({ type: 'recipe-state', runId: message.runId, state: snapshot });
          },
        });
        scope.postMessage({ type: 'recipe-done', runId: message.runId, state: finalState });
      } finally {
        recipeAborts.delete(message.runId);
        rejectPendingChunkAcks(message.runId, 'Streaming recipe execution ended before output chunk write completed.');
      }
      return;
    }
    if (message.type === 'prepare') {
      if (!message.moduleBytes) throw new WorkbenchError('preparation', 'Module bytes were not provided. Execution was not started.');
      adapter?.dispose();
      adapter = createAdapter(message.adapterId ?? 'calibration-abi-v1');
      await adapter.prepare(message.moduleBytes);
      const supportsStreaming = adapter.supportsStreaming?.() ?? false;
      const streamPortOrder = supportsStreaming ? adapter.streamPortOrder?.() : undefined;
      scope.postMessage({
        type: 'ready',
        runId: message.runId,
        supportsStreaming,
        streamPortOrder,
      });
      return;
    }
    if (message.type === 'execute') {
      if (!adapter) throw new WorkbenchError('preparation', 'Module was not prepared. Execution was not started.');
      const result = message.inputs
        ? await executeMultiOnAdapter(adapter, message.inputs, message.config)
        : message.inputBytes
          ? await adapter.execute(message.inputBytes, message.config)
          : (() => {
              throw new WorkbenchError('preparation', 'Input bytes were not provided. Execution was not started.');
            })();
      scope.postMessage({
        type: 'result',
        runId: message.runId,
        outputBytes: result.outputBytes,
        preview: result.preview,
        warnings: result.warnings,
      }, [result.outputBytes]);
      return;
    }
    if (message.type === 'execute-stream') {
      if (!adapter) throw new WorkbenchError('preparation', 'Module was not prepared. Execution was not started.');
      if (!adapter.executeStream || !adapter.supportsStreaming?.()) {
        throw new WorkbenchError(
          'preparation',
          `Adapter ${adapter.id} module does not support moonwater-stream-v1. Execution was not started.`,
        );
      }
      if (!message.streamInputs) {
        throw new WorkbenchError('preparation', 'Streaming inputs were not provided. Execution was not started.');
      }
      let lastProgressAt = 0;
      let lastPort = '';
      let lastItemIndex: number | undefined;
      let nextChunkSeq = 0;
      const runPrefix = `${message.runId}:`;
      const onOutputChunk = message.streamToSink
        ? (chunk: Uint8Array) =>
            new Promise<void>((resolve, reject) => {
              const seq = nextChunkSeq++;
              const key = `${runPrefix}${seq}`;
              pendingChunkAcks.set(key, { resolve, reject });
              const buf = chunk.slice().buffer;
              scope.postMessage({ type: 'output-chunk', runId: message.runId, seq, chunk: buf }, [buf]);
            })
        : undefined;
      let result;
      try {
        result = await adapter.executeStream({
          inputs: message.streamInputs,
          config: message.config,
          meta: message.meta,
          chunkBytes: message.chunkBytes,
          gzipDecompressModuleBytes: message.gzipModuleBytes,
          decompressPorts: message.decompressPorts,
          onOutputChunk,
          onProgress: (event) => {
            const nowMs = performance.now();
            const flush =
              event.port !== lastPort
              || event.itemIndex !== lastItemIndex
              || event.bytesProcessed === 0
              || event.bytesProcessed >= event.totalBytes
              || nowMs - lastProgressAt >= PROGRESS_THROTTLE_MS;
            if (!flush) return;
            lastPort = event.port;
            lastItemIndex = event.itemIndex;
            lastProgressAt = nowMs;
            scope.postMessage({
              type: 'progress',
              runId: message.runId,
              port: event.port,
              bytesProcessed: event.bytesProcessed,
              totalBytes: event.totalBytes,
              chunkBytes: event.chunkBytes,
              ...(event.itemIndex !== undefined ? { itemIndex: event.itemIndex } : {}),
              ...(event.itemCount !== undefined ? { itemCount: event.itemCount } : {}),
            });
          },
        });
      } finally {
        for (const [key, pending] of pendingChunkAcks) {
          if (key.startsWith(runPrefix)) {
            pendingChunkAcks.delete(key);
            pending.reject(
              new WorkbenchError('preparation', 'Streaming execution ended before output chunk write completed.'),
            );
          }
        }
      }
      const previewBuffer = result.previewBytes.slice().buffer;
      const outputBuffer = result.outputBytes ? result.outputBytes.slice().buffer : undefined;
      const transfer: Transferable[] = outputBuffer ? [outputBuffer, previewBuffer] : [previewBuffer];
      scope.postMessage({
        type: 'stream-result',
        runId: message.runId,
        outputBytes: outputBuffer,
        outputBlob: result.outputBlob,
        previewBytes: previewBuffer,
        preview: result.preview,
        warnings: result.warnings,
        inputDigests: result.inputDigests,
        outputDigest: result.outputDigest,
        portOrder: result.portOrder,
        chunkBytes: result.chunkBytes,
        streamedToSink: result.streamedToSink,
        decompression: result.decompression,
      }, transfer);
      return;
    }
    if (message.type === 'dispose') {
      adapter?.dispose();
      adapter = null;
    }
  } catch (error) {
    const failure = error instanceof WorkbenchError ? error.failure : 'trap';
    const text = error instanceof Error ? error.message : 'Execution failed.';
    scope.postMessage({ type: 'error', runId: message.runId, failure, message: text });
  }
}

async function executeMultiOnAdapter(
  activeAdapter: DemoAdapter,
  inputs: Record<string, ArrayBuffer>,
  config: unknown,
) {
  if (!activeAdapter.executeMulti) {
    throw new WorkbenchError(
      'preparation',
      `Adapter ${activeAdapter.id} does not support multi-input execution. Execution was not started.`,
    );
  }
  return activeAdapter.executeMulti(inputs, config);
}

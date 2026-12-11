import {
  createAdapter,
  type DemoAdapter,
  type StreamExecutionMeta,
  type StreamInputSource,
} from './adapter.ts';
import { WorkbenchError } from './errors.ts';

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

let adapter: DemoAdapter | null = null;

type WorkerRequest = {
  type: string;
  runId: number;
  adapterId?: string;
  moduleBytes?: ArrayBuffer;
  inputBytes?: ArrayBuffer;
  inputs?: Record<string, ArrayBuffer>;
  streamInputs?: Record<string, StreamInputSource>;
  config?: unknown;
  meta?: StreamExecutionMeta;
  chunkBytes?: number;
};

scope.onmessage = (event: MessageEvent<WorkerRequest>) => {
  void handle(event.data);
};

async function handle(message: WorkerRequest) {
  try {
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
      const result = await adapter.executeStream({
        inputs: message.streamInputs,
        config: message.config,
        meta: message.meta,
        chunkBytes: message.chunkBytes,
        onProgress: (event) => {
          scope.postMessage({
            type: 'progress',
            runId: message.runId,
            port: event.port,
            bytesProcessed: event.bytesProcessed,
            totalBytes: event.totalBytes,
            chunkBytes: event.chunkBytes,
          });
        },
      });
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

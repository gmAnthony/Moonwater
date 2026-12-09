import { createAdapter, type DemoAdapter } from './adapter.ts';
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
  config?: unknown;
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
      scope.postMessage({ type: 'ready', runId: message.runId });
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

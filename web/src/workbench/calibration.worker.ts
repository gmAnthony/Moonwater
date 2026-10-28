import { CalibrationAdapter } from './adapter.ts';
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

let adapter: CalibrationAdapter | null = null;

scope.onmessage = (event: MessageEvent<{ type: string; runId: number; moduleBytes?: ArrayBuffer; inputBytes?: ArrayBuffer; config?: unknown }>) => {
  void handle(event.data);
};

async function handle(message: { type: string; runId: number; moduleBytes?: ArrayBuffer; inputBytes?: ArrayBuffer; config?: unknown }) {
  try {
    if (message.type === 'prepare') {
      if (!message.moduleBytes) throw new WorkbenchError('preparation', 'Module bytes were not provided. Execution was not started.');
      adapter?.dispose();
      adapter = new CalibrationAdapter();
      await adapter.prepare(message.moduleBytes);
      scope.postMessage({ type: 'ready', runId: message.runId });
      return;
    }
    if (message.type === 'execute') {
      if (!adapter || !message.inputBytes) throw new WorkbenchError('preparation', 'Module was not prepared. Execution was not started.');
      const result = await adapter.execute(message.inputBytes, message.config);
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

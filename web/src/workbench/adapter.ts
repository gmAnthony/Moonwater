import { canonicalJson } from '../catalog/hash.ts';
import { WorkbenchError } from './errors.ts';

type CalibrationExports = {
  memory: WebAssembly.Memory;
  arena_ptr: () => number;
  arena_len: () => number;
  output_ptr: () => number;
  output_len: () => number;
  execute: (inputPtr: number, inputLen: number, configPtr: number, configLen: number) => number;
};

export type AdapterResult = {
  outputBytes: ArrayBuffer;
  preview: unknown;
  warnings: string[];
};

export class CalibrationAdapter {
  readonly id = 'calibration-abi-v1';
  readonly supportedAbi = 'calibration-abi-v1';
  private exports: CalibrationExports | null = null;

  async prepare(moduleBytes: ArrayBuffer): Promise<void> {
    let instance: WebAssembly.Instance;
    try {
      ({ instance } = await WebAssembly.instantiate(moduleBytes, {}));
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'The module bytes were rejected.';
      throw new WorkbenchError('preparation', `Module failed to instantiate. Execution was not started. ${detail}`);
    }
    const exports = instance.exports as Partial<CalibrationExports>;
    if (typeof exports.execute !== 'function' || typeof exports.arena_ptr !== 'function' || !exports.memory) {
      throw new WorkbenchError('preparation', 'Module is missing calibration-abi-v1 exports. Execution was not started.');
    }
    this.exports = exports as CalibrationExports;
  }

  async execute(inputBytes: ArrayBuffer, config: unknown): Promise<AdapterResult> {
    const exports = this.exports;
    if (!exports) throw new WorkbenchError('preparation', 'Module was not prepared. Execution was not started.');
    const configBytes = new TextEncoder().encode(canonicalJson(config));
    const input = new Uint8Array(inputBytes);
    const arena = exports.arena_ptr();
    if (input.byteLength + configBytes.byteLength > exports.arena_len()) {
      throw new WorkbenchError('limit', 'Input exceeds the calibration module arena (64 KiB). Execution was not started.');
    }
    new Uint8Array(exports.memory.buffer).set(input, arena);
    new Uint8Array(exports.memory.buffer).set(configBytes, arena + input.byteLength);
    let status: number;
    try {
      status = exports.execute(arena, input.byteLength, arena + input.byteLength, configBytes.byteLength);
    } catch {
      throw new WorkbenchError('trap', 'WASM trap. The module aborted. This is not a scientific input error.');
    }
    const output = new Uint8Array(exports.memory.buffer, exports.output_ptr(), exports.output_len()).slice();
    const text = new TextDecoder().decode(output);
    if (status === 2) throw new WorkbenchError('input', `Scientific input error. ${text}`);
    if (status === 3) throw new WorkbenchError('config', `The module rejected the configuration. ${text}`);
    if (status !== 0) throw new WorkbenchError('preparation', `Module returned status ${status}. Execution was not started.`);
    let preview: unknown = text;
    try {
      preview = JSON.parse(text);
    } catch {
      preview = text;
    }
    return { outputBytes: output.buffer, preview, warnings: [] };
  }

  dispose(): void {
    this.exports = null;
  }
}

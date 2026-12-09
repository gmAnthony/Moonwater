import { canonicalJson } from '../catalog/hash.ts';
import { WorkbenchError } from './errors.ts';

export type AdapterResult = {
  outputBytes: ArrayBuffer;
  preview: unknown;
  warnings: string[];
};

export interface DemoAdapter {
  readonly id: string;
  readonly supportedAbi: string;
  prepare(moduleBytes: ArrayBuffer): Promise<void>;
  execute(inputBytes: ArrayBuffer, config: unknown): Promise<AdapterResult>;
  executeMulti?(inputs: Record<string, ArrayBuffer>, config: unknown): Promise<AdapterResult>;
  dispose(): void;
}

type CalibrationExports = {
  memory: WebAssembly.Memory;
  arena_ptr: () => number;
  arena_len: () => number;
  output_ptr: () => number;
  output_len: () => number;
  execute: (inputPtr: number, inputLen: number, configPtr: number, configLen: number) => number;
};

export class CalibrationAdapter implements DemoAdapter {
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
    return { outputBytes: output.buffer, preview: parsePreview(text), warnings: [] };
  }

  dispose(): void {
    this.exports = null;
  }
}

type MoonwaterAbiV1Exports = {
  memory: WebAssembly.Memory;
  mw_abi_version: () => number;
  mw_alloc: (len: number) => number;
  mw_dealloc: (ptr: number, len: number) => void;
  mw_execute: (inputPtr: number, inputLen: number, configPtr: number, configLen: number) => number;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
};

export class MoonwaterAbiV1Adapter implements DemoAdapter {
  readonly id = 'moonwater-abi-v1';
  readonly supportedAbi = 'moonwater-abi-v1';
  private exports: MoonwaterAbiV1Exports | null = null;

  async prepare(moduleBytes: ArrayBuffer): Promise<void> {
    let instance: WebAssembly.Instance;
    try {
      ({ instance } = await WebAssembly.instantiate(moduleBytes, {}));
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'The module bytes were rejected.';
      throw new WorkbenchError('preparation', `Module failed to instantiate. Execution was not started. ${detail}`);
    }
    const exports = instance.exports as Partial<MoonwaterAbiV1Exports>;
    if (
      !exports.memory
      || typeof exports.mw_abi_version !== 'function'
      || typeof exports.mw_alloc !== 'function'
      || typeof exports.mw_dealloc !== 'function'
      || typeof exports.mw_execute !== 'function'
      || typeof exports.mw_output_ptr !== 'function'
      || typeof exports.mw_output_len !== 'function'
    ) {
      throw new WorkbenchError('preparation', 'Module is missing moonwater-abi-v1 exports. Execution was not started.');
    }
    if (exports.mw_abi_version() !== 1) {
      throw new WorkbenchError('preparation', 'Module ABI version does not match moonwater-abi-v1. Execution was not started.');
    }
    this.exports = exports as MoonwaterAbiV1Exports;
  }

  async execute(inputBytes: ArrayBuffer, config: unknown): Promise<AdapterResult> {
    const exports = this.exports;
    if (!exports) throw new WorkbenchError('preparation', 'Module was not prepared. Execution was not started.');

    const input = new Uint8Array(inputBytes);
    const configBytes = new TextEncoder().encode(canonicalJson(config));

    const inputPtr = exports.mw_alloc(input.byteLength);
    if (input.byteLength > 0 && inputPtr === 0) {
      throw new WorkbenchError('limit', 'Module refused to allocate input buffer. Execution was not started.');
    }
    let configPtr = 0;
    try {
      configPtr = exports.mw_alloc(configBytes.byteLength);
      if (configBytes.byteLength > 0 && configPtr === 0) {
        throw new WorkbenchError('limit', 'Module refused to allocate config buffer. Execution was not started.');
      }

      // Re-read memory.buffer after allocations because WASM linear memory may have grown.
      if (input.byteLength > 0) {
        new Uint8Array(exports.memory.buffer, inputPtr, input.byteLength).set(input);
      }
      if (configBytes.byteLength > 0) {
        new Uint8Array(exports.memory.buffer, configPtr, configBytes.byteLength).set(configBytes);
      }

      let status: number;
      try {
        status = exports.mw_execute(inputPtr, input.byteLength, configPtr, configBytes.byteLength);
      } catch {
        throw new WorkbenchError('trap', 'WASM trap. The module aborted. This is not a scientific input error.');
      }

      const outLen = exports.mw_output_len();
      const outPtr = exports.mw_output_ptr();
      const output = outLen > 0
        ? new Uint8Array(exports.memory.buffer, outPtr, outLen).slice()
        : new Uint8Array(0);
      const text = new TextDecoder().decode(output);

      if (status === 2) throw new WorkbenchError('input', `Scientific input error. ${formatErrorDetail(text)}`);
      if (status === 3) throw new WorkbenchError('config', `The module rejected the configuration. ${formatErrorDetail(text)}`);
      if (status === 4) throw new WorkbenchError('limit', `Execution limit exceeded. ${formatErrorDetail(text)}`);
      if (status !== 0) throw new WorkbenchError('preparation', `Module returned status ${status}. Execution was not started.`);

      return { outputBytes: output.buffer, preview: parsePreview(text), warnings: [] };
    } finally {
      if (configPtr !== 0 && configBytes.byteLength > 0) exports.mw_dealloc(configPtr, configBytes.byteLength);
      if (inputPtr !== 0 && input.byteLength > 0) exports.mw_dealloc(inputPtr, input.byteLength);
    }
  }

  dispose(): void {
    this.exports = null;
  }
}

function compareUtf8Bytes(left: Uint8Array, right: Uint8Array): number {
  const len = Math.min(left.byteLength, right.byteLength);
  for (let i = 0; i < len; i += 1) {
    if (left[i] !== right[i]) return left[i] - right[i];
  }
  return left.byteLength - right.byteLength;
}

export function encodeMoonwaterAbiV2Inputs(
  namedInputs: Record<string, ArrayBuffer | Uint8Array>,
): Uint8Array {
  const encoder = new TextEncoder();
  const entries = Object.entries(namedInputs).map(([name, raw]) => {
    if (name.length === 0) {
      throw new WorkbenchError('config', 'Input port name must not be empty.');
    }
    const nameBytes = encoder.encode(name);
    const dataBytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
    return { name, nameBytes, dataBytes };
  });
  entries.sort((left, right) => compareUtf8Bytes(left.nameBytes, right.nameBytes));

  let totalBytes = 4;
  for (let i = 0; i < entries.length; i += 1) {
    if (i > 0 && entries[i - 1].name === entries[i].name) {
      throw new WorkbenchError('config', `Duplicate input port ${entries[i].name}.`);
    }
    totalBytes += 4 + entries[i].nameBytes.byteLength + 4 + entries[i].dataBytes.byteLength;
  }

  const out = new Uint8Array(totalBytes);
  const view = new DataView(out.buffer);
  let offset = 0;
  view.setUint32(offset, entries.length, true);
  offset += 4;
  for (const entry of entries) {
    view.setUint32(offset, entry.nameBytes.byteLength, true);
    offset += 4;
    out.set(entry.nameBytes, offset);
    offset += entry.nameBytes.byteLength;
    view.setUint32(offset, entry.dataBytes.byteLength, true);
    offset += 4;
    out.set(entry.dataBytes, offset);
    offset += entry.dataBytes.byteLength;
  }
  return out;
}

export class MoonwaterAbiV2Adapter implements DemoAdapter {
  readonly id = 'moonwater-abi-v2';
  readonly supportedAbi = 'moonwater-abi-v2';
  private exports: MoonwaterAbiV1Exports | null = null;

  async prepare(moduleBytes: ArrayBuffer): Promise<void> {
    let instance: WebAssembly.Instance;
    try {
      ({ instance } = await WebAssembly.instantiate(moduleBytes, {}));
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'The module bytes were rejected.';
      throw new WorkbenchError('preparation', `Module failed to instantiate. Execution was not started. ${detail}`);
    }
    const exports = instance.exports as Partial<MoonwaterAbiV1Exports>;
    if (
      !exports.memory
      || typeof exports.mw_abi_version !== 'function'
      || typeof exports.mw_alloc !== 'function'
      || typeof exports.mw_dealloc !== 'function'
      || typeof exports.mw_execute !== 'function'
      || typeof exports.mw_output_ptr !== 'function'
      || typeof exports.mw_output_len !== 'function'
    ) {
      throw new WorkbenchError('preparation', 'Module is missing moonwater-abi-v2 exports. Execution was not started.');
    }
    if (exports.mw_abi_version() !== 2) {
      throw new WorkbenchError('preparation', 'Module ABI version does not match moonwater-abi-v2. Execution was not started.');
    }
    this.exports = exports as MoonwaterAbiV1Exports;
  }

  async execute(inputBytes: ArrayBuffer, config: unknown): Promise<AdapterResult> {
    return this.executeEnvelope(new Uint8Array(inputBytes), config);
  }

  async executeMulti(inputs: Record<string, ArrayBuffer>, config: unknown): Promise<AdapterResult> {
    const envelope = encodeMoonwaterAbiV2Inputs(inputs);
    return this.executeEnvelope(envelope, config);
  }

  private async executeEnvelope(envelope: Uint8Array, config: unknown): Promise<AdapterResult> {
    const exports = this.exports;
    if (!exports) throw new WorkbenchError('preparation', 'Module was not prepared. Execution was not started.');

    const configBytes = new TextEncoder().encode(canonicalJson(config));

    const inputsPtr = exports.mw_alloc(envelope.byteLength);
    if (envelope.byteLength > 0 && inputsPtr === 0) {
      throw new WorkbenchError('limit', 'Module refused to allocate multi-input envelope buffer. Execution was not started.');
    }
    let configPtr = 0;
    try {
      configPtr = exports.mw_alloc(configBytes.byteLength);
      if (configBytes.byteLength > 0 && configPtr === 0) {
        throw new WorkbenchError('limit', 'Module refused to allocate config buffer. Execution was not started.');
      }

      // Re-read memory.buffer after allocations because WASM linear memory may have grown.
      if (envelope.byteLength > 0) {
        new Uint8Array(exports.memory.buffer, inputsPtr, envelope.byteLength).set(envelope);
      }
      if (configBytes.byteLength > 0) {
        new Uint8Array(exports.memory.buffer, configPtr, configBytes.byteLength).set(configBytes);
      }

      let status: number;
      try {
        status = exports.mw_execute(inputsPtr, envelope.byteLength, configPtr, configBytes.byteLength);
      } catch {
        throw new WorkbenchError('trap', 'WASM trap. The module aborted. This is not a scientific input error.');
      }

      const outLen = exports.mw_output_len();
      const outPtr = exports.mw_output_ptr();
      const output = outLen > 0
        ? new Uint8Array(exports.memory.buffer, outPtr, outLen).slice()
        : new Uint8Array(0);
      const text = new TextDecoder().decode(output);

      if (status === 2) throw new WorkbenchError('input', `Scientific input error. ${formatErrorDetail(text)}`);
      if (status === 3) throw new WorkbenchError('config', `The module rejected the configuration. ${formatErrorDetail(text)}`);
      if (status === 4) throw new WorkbenchError('limit', `Execution limit exceeded. ${formatErrorDetail(text)}`);
      if (status !== 0) throw new WorkbenchError('preparation', `Module returned status ${status}. Execution was not started.`);

      return { outputBytes: output.buffer, preview: parsePreview(text), warnings: [] };
    } finally {
      if (configPtr !== 0 && configBytes.byteLength > 0) exports.mw_dealloc(configPtr, configBytes.byteLength);
      if (inputsPtr !== 0 && envelope.byteLength > 0) exports.mw_dealloc(inputsPtr, envelope.byteLength);
    }
  }

  dispose(): void {
    this.exports = null;
  }
}

export function createAdapter(adapterId: string): DemoAdapter {
  if (adapterId === 'calibration-abi-v1') return new CalibrationAdapter();
  if (adapterId === 'moonwater-abi-v1') return new MoonwaterAbiV1Adapter();
  if (adapterId === 'moonwater-abi-v2') return new MoonwaterAbiV2Adapter();
  throw new WorkbenchError('preparation', `No browser adapter is registered for ${adapterId}. Execution was not started.`);
}

function parsePreview(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

function formatErrorDetail(text: string): string {
  try {
    const parsed = JSON.parse(text) as { message?: unknown; kind?: unknown; line?: unknown; record?: unknown };
    if (typeof parsed.message === 'string') {
      return typeof parsed.kind === 'string' && parsed.kind.length > 0
        ? `[${parsed.kind}] ${parsed.message}`
        : parsed.message;
    }
  } catch {
    // Fall back to raw text.
  }
  return text;
}

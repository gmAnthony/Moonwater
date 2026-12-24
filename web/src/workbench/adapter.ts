import { canonicalJson } from '../catalog/hash.ts';
import {
  DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
  MAX_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
  resolveBrowserExecutionProfile,
} from './environment.ts';
import { WorkbenchError } from './errors.ts';
import { sitePolicy } from './policy.ts';
import type { StreamDigest } from './receipt.ts';
import { IncrementalSha256 } from './sha256.ts';

export type AdapterResult = {
  outputBytes: ArrayBuffer;
  preview: unknown;
  warnings: string[];
};

export type StreamInputSource = Uint8Array | Blob;
export type StreamPortInput = StreamInputSource | StreamInputSource[];

export type StreamPortSpec = {
  name: string;
  variadic: boolean;
  minItems: number;
};

export type StreamProgressEvent = {
  port: string;
  bytesProcessed: number;
  totalBytes: number;
  chunkBytes: number;
  itemIndex?: number;
  itemCount?: number;
};

export type StreamExecutionMeta = {
  maxDecompressedBytes?: number;
  maxItems?: number;
  [key: string]: unknown;
};

export type ExecuteStreamParams = {
  inputs: Record<string, StreamPortInput>;
  config: unknown;
  meta?: StreamExecutionMeta;
  chunkBytes?: number;
  inlineOutputLimitBytes?: number;
  gzipDecompressModuleBytes?: ArrayBuffer;
  decompressPorts?: string[];
  onProgress?: (event: StreamProgressEvent) => void;
  onOutputChunk?: (chunk: Uint8Array) => void | Promise<void>;
};

export type StreamDecompressionMetrics = {
  inputBytes: number;
  outputBytes: number;
  elapsedMs: number;
  decompressedSha256: string;
  ports: string[];
};

export type StreamAdapterResult = {
  outputBytes?: Uint8Array;
  outputBlob: Blob;
  previewBytes: Uint8Array;
  preview: unknown;
  warnings: string[];
  inputDigests: Record<string, StreamDigest>;
  outputDigest: StreamDigest;
  portOrder: string[];
  chunkBytes: number;
  streamedToSink?: boolean;
  decompression?: StreamDecompressionMetrics;
};

export type BrowserStreamSession = {
  readonly portOrder: readonly string[];
  readonly portSpecs?: readonly StreamPortSpec[];
  push: (port: string, chunk: Uint8Array, onEmit?: (emittedView: Uint8Array) => void) => void;
  endItem?: (port: string, onEmit?: (emittedView: Uint8Array) => void) => void;
  endPort: (port: string, onEmit?: (emittedView: Uint8Array) => void) => void;
  finish: (onEmit?: (emittedView: Uint8Array) => void) => void;
  dispose: () => void;
};

export type CreateBrowserStreamSessionOptions = {
  config: unknown;
  meta?: StreamExecutionMeta;
  chunkCapacityBytes?: number;
};

export interface DemoAdapter {
  readonly id: string;
  readonly supportedAbi: string;
  prepare(moduleBytes: ArrayBuffer): Promise<void>;
  execute(inputBytes: ArrayBuffer, config: unknown): Promise<AdapterResult>;
  executeMulti?(inputs: Record<string, ArrayBuffer>, config: unknown): Promise<AdapterResult>;
  supportsStreaming?(): boolean;
  streamPortOrder?(): string[];
  executeStream?(params: ExecuteStreamParams): Promise<StreamAdapterResult>;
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

export type MoonwaterStreamV1Exports = {
  memory: WebAssembly.Memory;
  mw_abi_version?: () => number;
  mw_alloc: (len: number) => number;
  mw_dealloc: (ptr: number, len: number) => void;
  mw_execute?: (inputPtr: number, inputLen: number, configPtr: number, configLen: number) => number;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
  mw_stream_abi_version: () => number;
  mw_stream_port_order: () => number;
  mw_stream_port_specs?: () => number;
  mw_stream_begin: (configPtr: number, configLen: number, metaPtr: number, metaLen: number) => number;
  mw_stream_push: (portPtr: number, portLen: number, chunkPtr: number, chunkLen: number) => number;
  mw_stream_end_item?: (portPtr: number, portLen: number) => number;
  mw_stream_end_port: (portPtr: number, portLen: number) => number;
  mw_stream_finish: () => number;
};

export function supportsStreaming(exports: unknown): exports is MoonwaterStreamV1Exports {
  if (!exports || typeof exports !== 'object') return false;
  const candidate = exports as Partial<MoonwaterStreamV1Exports>;
  if (
    !candidate.memory
    || typeof candidate.mw_alloc !== 'function'
    || typeof candidate.mw_dealloc !== 'function'
    || typeof candidate.mw_output_ptr !== 'function'
    || typeof candidate.mw_output_len !== 'function'
    || typeof candidate.mw_stream_abi_version !== 'function'
    || typeof candidate.mw_stream_port_order !== 'function'
    || typeof candidate.mw_stream_begin !== 'function'
    || typeof candidate.mw_stream_push !== 'function'
    || typeof candidate.mw_stream_end_port !== 'function'
    || typeof candidate.mw_stream_finish !== 'function'
  ) {
    return false;
  }
  try {
    const ver = candidate.mw_stream_abi_version();
    if (ver === 1) return true;
    if (ver === 2) {
      return (
        typeof candidate.mw_stream_port_specs === 'function'
        && typeof candidate.mw_stream_end_item === 'function'
      );
    }
    return false;
  } catch {
    return false;
  }
}

export function readStreamPortOrder(exports: MoonwaterStreamV1Exports): string[] {
  let status: number;
  try {
    status = exports.mw_stream_port_order();
  } catch {
    throw new WorkbenchError('trap', 'WASM trap while reading stream port order. This is not a scientific input error.');
  }
  const output = readModuleOutputSlice(exports);
  const text = new TextDecoder().decode(output);
  if (status !== 0) {
    throwStatusError(status, text, 'mw_stream_port_order');
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new WorkbenchError('preparation', 'Module returned invalid JSON from mw_stream_port_order. Execution was not started.');
  }
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new WorkbenchError('preparation', 'Module returned an empty or non-array stream port order. Execution was not started.');
  }
  const seen = new Set<string>();
  const ports: string[] = [];
  for (const item of parsed) {
    if (typeof item !== 'string' || item.length === 0) {
      throw new WorkbenchError('preparation', 'Module stream port order contains an invalid port name. Execution was not started.');
    }
    if (seen.has(item)) {
      throw new WorkbenchError('preparation', `Module stream port order contains duplicate port "${item}". Execution was not started.`);
    }
    seen.add(item);
    ports.push(item);
  }
  return ports;
}

export function readStreamPortSpecs(exports: MoonwaterStreamV1Exports): StreamPortSpec[] {
  const version = exports.mw_stream_abi_version();
  if (version === 1 || typeof exports.mw_stream_port_specs !== 'function') {
    return readStreamPortOrder(exports).map((name) => ({ name, variadic: false, minItems: 1 }));
  }
  let status: number;
  try {
    status = exports.mw_stream_port_specs();
  } catch {
    throw new WorkbenchError('trap', 'WASM trap while reading stream port specs. This is not a scientific input error.');
  }
  const output = readModuleOutputSlice(exports);
  const text = new TextDecoder().decode(output);
  if (status !== 0) {
    throwStatusError(status, text, 'mw_stream_port_specs');
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new WorkbenchError('preparation', 'Module returned invalid JSON from mw_stream_port_specs. Execution was not started.');
  }
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new WorkbenchError('preparation', 'Module returned an empty or non-array stream port specs list. Execution was not started.');
  }
  const specs: StreamPortSpec[] = [];
  const seen = new Set<string>();
  for (const entry of parsed) {
    if (
      !entry
      || typeof entry !== 'object'
      || Array.isArray(entry)
      || typeof (entry as Record<string, unknown>).name !== 'string'
      || ((entry as Record<string, unknown>).name as string).length === 0
      || typeof (entry as Record<string, unknown>).variadic !== 'boolean'
      || typeof (entry as Record<string, unknown>).minItems !== 'number'
    ) {
      throw new WorkbenchError('preparation', 'Module stream port specs contains an invalid descriptor. Execution was not started.');
    }
    const name = (entry as { name: string }).name;
    if (seen.has(name)) {
      throw new WorkbenchError('preparation', `Module stream port specs contains duplicate port "${name}". Execution was not started.`);
    }
    seen.add(name);
    specs.push({
      name,
      variadic: (entry as { variadic: boolean }).variadic,
      minItems: (entry as { minItems: number }).minItems,
    });
  }
  return specs;
}

function variadicStreamDigest(itemDigests: readonly StreamDigest[]): StreamDigest {
  let totalBytes = 0;
  const canonicalItems = itemDigests.map((d) => {
    totalBytes += d.bytes;
    return { bytes: d.bytes, sha256: d.sha256 };
  });
  const hasher = new IncrementalSha256();
  hasher.update(new TextEncoder().encode(canonicalJson(canonicalItems)));
  return {
    bytes: totalBytes,
    sha256: hasher.digestHex(),
  };
}

function initBrowserStreamSession(
  exports: MoonwaterStreamV1Exports,
  config: unknown,
  resolvedMeta: StreamExecutionMeta,
  chunkCapacityBytes?: number,
  precomputedPortOrder?: string[],
  precomputedPortSpecs?: StreamPortSpec[],
): BrowserStreamSession {
  const portSpecs =
    precomputedPortSpecs
    ?? (precomputedPortOrder
      ? precomputedPortOrder.map((name) => ({ name, variadic: false, minItems: 1 }))
      : readStreamPortSpecs(exports));
  const portOrder = precomputedPortOrder ?? portSpecs.map((spec) => spec.name);
  const encoder = new TextEncoder();
  const configBytes = encoder.encode(canonicalJson(config));
  const metaBytes = encoder.encode(canonicalJson(resolvedMeta));

  const configPtr = configBytes.byteLength > 0 ? exports.mw_alloc(configBytes.byteLength) : 0;
  if (configBytes.byteLength > 0 && configPtr === 0) {
    throw new WorkbenchError('limit', 'Module refused to allocate config buffer. Execution was not started.');
  }
  let metaPtr = 0;
  try {
    metaPtr = metaBytes.byteLength > 0 ? exports.mw_alloc(metaBytes.byteLength) : 0;
    if (metaBytes.byteLength > 0 && metaPtr === 0) {
      throw new WorkbenchError('limit', 'Module refused to allocate stream metadata buffer. Execution was not started.');
    }
    if (configBytes.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, configPtr, configBytes.byteLength).set(configBytes);
    }
    if (metaBytes.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, metaPtr, metaBytes.byteLength).set(metaBytes);
    }

    let beginStatus: number;
    try {
      beginStatus = exports.mw_stream_begin(configPtr, configBytes.byteLength, metaPtr, metaBytes.byteLength);
    } catch {
      throw new WorkbenchError('trap', 'WASM trap during mw_stream_begin. The module aborted. This is not a scientific input error.');
    }
    if (beginStatus !== 0) {
      const errText = new TextDecoder().decode(readModuleOutputSlice(exports));
      throwStatusError(beginStatus, errText, 'mw_stream_begin');
    }
  } finally {
    if (metaPtr !== 0 && metaBytes.byteLength > 0) exports.mw_dealloc(metaPtr, metaBytes.byteLength);
    if (configPtr !== 0 && configBytes.byteLength > 0) exports.mw_dealloc(configPtr, configBytes.byteLength);
  }

  const portBuffers = new Map<string, { ptr: number; len: number }>();
  let chunkPtr = 0;
  let chunkCap = 0;
  let disposed = false;

  const dispose = () => {
    if (disposed) return;
    disposed = true;
    if (chunkPtr !== 0 && chunkCap > 0) {
      exports.mw_dealloc(chunkPtr, chunkCap);
      chunkPtr = 0;
      chunkCap = 0;
    }
    for (const entry of portBuffers.values()) {
      if (entry.ptr !== 0 && entry.len > 0) {
        exports.mw_dealloc(entry.ptr, entry.len);
      }
    }
    portBuffers.clear();
  };

  try {
    const portEncoded: Array<{ bytes: Uint8Array; ptr: number }> = [];
    for (const port of portOrder) {
      const bytes = encoder.encode(port);
      const ptr = bytes.byteLength > 0 ? exports.mw_alloc(bytes.byteLength) : 0;
      if (bytes.byteLength > 0 && ptr === 0) {
        throw new WorkbenchError('limit', `Module refused to allocate port name buffer for "${port}". Execution was not started.`);
      }
      portBuffers.set(port, { ptr, len: bytes.byteLength });
      portEncoded.push({ bytes, ptr });
    }

    const requestedCap =
      chunkCapacityBytes !== undefined && chunkCapacityBytes > 0
        ? Math.min(MAX_STREAM_CHUNK_BYTES, Math.floor(chunkCapacityBytes))
        : 0;
    if (requestedCap > 0) {
      chunkPtr = exports.mw_alloc(requestedCap);
      if (chunkPtr === 0) {
        throw new WorkbenchError('limit', `Module refused to allocate ${requestedCap}-byte stream chunk buffer.`);
      }
      chunkCap = requestedCap;
    }

    for (const entry of portEncoded) {
      if (entry.bytes.byteLength > 0) {
        new Uint8Array(exports.memory.buffer, entry.ptr, entry.bytes.byteLength).set(entry.bytes);
      }
    }
  } catch (error) {
    dispose();
    throw error;
  }

  const ensureOpen = () => {
    if (disposed) {
      throw new WorkbenchError('preparation', 'Streaming session has been disposed. Execution was not started.');
    }
  };

  const resolvePortBuf = (port: string) => {
    const existing = portBuffers.get(port);
    if (existing) return existing;
    const bytes = encoder.encode(port);
    const ptr = bytes.byteLength > 0 ? exports.mw_alloc(bytes.byteLength) : 0;
    if (bytes.byteLength > 0 && ptr === 0) {
      throw new WorkbenchError('limit', `Module refused to allocate port name buffer for "${port}".`);
    }
    if (bytes.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, ptr, bytes.byteLength).set(bytes);
    }
    const entry = { ptr, len: bytes.byteLength };
    portBuffers.set(port, entry);
    return entry;
  };

  const emitView = (onEmit?: (emittedView: Uint8Array) => void) => {
    if (!onEmit) return;
    const outLen = exports.mw_output_len();
    if (outLen <= 0) return;
    const outPtr = exports.mw_output_ptr();
    onEmit(new Uint8Array(exports.memory.buffer, outPtr, outLen));
  };

  const ensureChunkCapacity = (needed: number) => {
    if (needed <= chunkCap) return;
    if (chunkPtr !== 0 && chunkCap > 0) {
      exports.mw_dealloc(chunkPtr, chunkCap);
      chunkPtr = 0;
      chunkCap = 0;
    }
    const allocLen = Math.min(MAX_STREAM_CHUNK_BYTES, needed);
    const nextPtr = exports.mw_alloc(allocLen);
    if (nextPtr === 0) {
      throw new WorkbenchError('limit', `Module refused to allocate ${allocLen}-byte stream chunk buffer.`);
    }
    chunkPtr = nextPtr;
    chunkCap = allocLen;
  };

  return {
    portOrder,
    push(port, chunk, onEmit) {
      ensureOpen();
      const portEntry = resolvePortBuf(port);
      if (chunk.byteLength === 0) {
        let status: number;
        try {
          status = exports.mw_stream_push(portEntry.ptr, portEntry.len, 0, 0);
        } catch {
          throw new WorkbenchError('trap', `WASM trap during mw_stream_push on port "${port}". This is not a scientific input error.`);
        }
        if (status !== 0) {
          const errText = new TextDecoder().decode(readModuleOutputSlice(exports));
          throwStatusError(status, errText, 'mw_stream_push');
        }
        emitView(onEmit);
        return;
      }

      for (let offset = 0; offset < chunk.byteLength; offset += MAX_STREAM_CHUNK_BYTES) {
        const end = Math.min(chunk.byteLength, offset + MAX_STREAM_CHUNK_BYTES);
        const slice =
          offset === 0 && end === chunk.byteLength ? chunk : chunk.subarray(offset, end);
        ensureChunkCapacity(slice.byteLength);
        new Uint8Array(exports.memory.buffer, chunkPtr, slice.byteLength).set(slice);
        let status: number;
        try {
          status = exports.mw_stream_push(portEntry.ptr, portEntry.len, chunkPtr, slice.byteLength);
        } catch {
          throw new WorkbenchError('trap', `WASM trap during mw_stream_push on port "${port}". This is not a scientific input error.`);
        }
        if (status !== 0) {
          const errText = new TextDecoder().decode(readModuleOutputSlice(exports));
          throwStatusError(status, errText, 'mw_stream_push');
        }
        emitView(onEmit);
      }
    },
    ...(typeof exports.mw_stream_end_item === 'function'
      ? {
          endItem(port: string, onEmit?: (emittedView: Uint8Array) => void) {
            ensureOpen();
            const portEntry = resolvePortBuf(port);
            let status: number;
            try {
              status = exports.mw_stream_end_item!(portEntry.ptr, portEntry.len);
            } catch {
              throw new WorkbenchError(
                'trap',
                `WASM trap during mw_stream_end_item on port "${port}". This is not a scientific input error.`,
              );
            }
            if (status !== 0) {
              const errText = new TextDecoder().decode(readModuleOutputSlice(exports));
              throwStatusError(status, errText, 'mw_stream_end_item');
            }
            emitView(onEmit);
          },
        }
      : {}),
    endPort(port, onEmit) {
      ensureOpen();
      const portEntry = resolvePortBuf(port);
      let status: number;
      try {
        status = exports.mw_stream_end_port(portEntry.ptr, portEntry.len);
      } catch {
        throw new WorkbenchError('trap', `WASM trap during mw_stream_end_port on port "${port}". This is not a scientific input error.`);
      }
      if (status !== 0) {
        const errText = new TextDecoder().decode(readModuleOutputSlice(exports));
        throwStatusError(status, errText, 'mw_stream_end_port');
      }
      emitView(onEmit);
    },
    finish(onEmit) {
      ensureOpen();
      let status: number;
      try {
        status = exports.mw_stream_finish();
      } catch {
        throw new WorkbenchError('trap', 'WASM trap during mw_stream_finish. The module aborted. This is not a scientific input error.');
      }
      if (status !== 0) {
        const errText = new TextDecoder().decode(readModuleOutputSlice(exports));
        throwStatusError(status, errText, 'mw_stream_finish');
      }
      emitView(onEmit);
    },
    dispose,
  };
}

export async function tryCreateBrowserStreamSession(
  moduleOrBytes: WebAssembly.Module | ArrayBuffer | Uint8Array,
  options: CreateBrowserStreamSessionOptions,
): Promise<BrowserStreamSession | null> {
  let compiled: WebAssembly.Module;
  if (moduleOrBytes instanceof WebAssembly.Module) {
    compiled = moduleOrBytes;
  } else {
    const owned = new Uint8Array(moduleOrBytes.byteLength);
    owned.set(moduleOrBytes instanceof Uint8Array ? moduleOrBytes : new Uint8Array(moduleOrBytes));
    try {
      compiled = await WebAssembly.compile(owned);
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'The module bytes were rejected.';
      throw new WorkbenchError('preparation', `Module failed to compile. Execution was not started. ${detail}`);
    }
  }

  if (WebAssembly.Module.imports(compiled).length > 0) {
    throw new WorkbenchError('preparation', 'Module declares host imports and cannot execute in the zero-import sandbox.');
  }

  let instance: WebAssembly.Instance;
  try {
    instance = await WebAssembly.instantiate(compiled, {});
  } catch (error) {
    const detail = error instanceof Error ? error.message : 'The module bytes were rejected.';
    throw new WorkbenchError('preparation', `Module failed to instantiate. Execution was not started. ${detail}`);
  }

  if (!supportsStreaming(instance.exports)) {
    return null;
  }

  const profile = resolveBrowserExecutionProfile();
  const resolvedMeta: StreamExecutionMeta = {
    maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
    ...options.meta,
  };
  return initBrowserStreamSession(
    instance.exports,
    options.config,
    resolvedMeta,
    options.chunkCapacityBytes ?? profile.chunkBytes,
  );
}

export async function executeStream(
  exports: MoonwaterStreamV1Exports,
  params: ExecuteStreamParams,
): Promise<StreamAdapterResult> {
  if (!supportsStreaming(exports)) {
    throw new WorkbenchError('preparation', 'Module does not support moonwater-stream-v1. Execution was not started.');
  }

  const profile = resolveBrowserExecutionProfile();
  let chunkBytes: number;
  if (params.chunkBytes !== undefined) {
    if (!Number.isSafeInteger(params.chunkBytes) || params.chunkBytes <= 0) {
      throw new WorkbenchError('config', 'Streaming chunkBytes must be a positive safe integer.');
    }
    if (params.chunkBytes > MAX_STREAM_CHUNK_BYTES) {
      throw new WorkbenchError(
        'limit',
        `Streaming chunkBytes (${params.chunkBytes}) exceeds the ${MAX_STREAM_CHUNK_BYTES}-byte safe ceiling.`,
      );
    }
    chunkBytes = params.chunkBytes;
  } else {
    chunkBytes = profile.chunkBytes;
  }

  const inlineOutputLimitBytes =
    params.inlineOutputLimitBytes !== undefined
      ? Math.max(0, Math.floor(params.inlineOutputLimitBytes))
      : STREAM_INLINE_OUTPUT_LIMIT_BYTES;

  const portSpecs = readStreamPortSpecs(exports);
  const portOrder = portSpecs.map((spec) => spec.name);
  const expectedPorts = new Set(portOrder);
  for (const port of portOrder) {
    if (!Object.prototype.hasOwnProperty.call(params.inputs, port)) {
      throw new WorkbenchError('config', `Missing required streaming input port "${port}".`);
    }
  }
  for (const suppliedPort of Object.keys(params.inputs)) {
    if (!expectedPorts.has(suppliedPort)) {
      throw new WorkbenchError('config', `Unexpected streaming input port "${suppliedPort}".`);
    }
  }

  const resolvedMeta: StreamExecutionMeta = {
    maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
    ...params.meta,
  };

  const sinkCallback = params.onOutputChunk;
  const useSink = typeof sinkCallback === 'function';
  const outputHasher = new IncrementalSha256();
  const outputChunks: Uint8Array<ArrayBuffer>[] = [];
  const pendingSinkChunks: Uint8Array<ArrayBuffer>[] = [];
  let outputTotalBytes = 0;

  const previewChunks: Uint8Array<ArrayBuffer>[] = [];
  let previewCollectedBytes = 0;
  const previewBudget = sitePolicy.previewBudgetBytes;

  const collectOutputView = (view: Uint8Array) => {
    if (view.byteLength === 0) return;
    outputHasher.update(view);
    const owned = new Uint8Array(view);
    if (useSink) {
      pendingSinkChunks.push(owned);
    } else {
      outputChunks.push(owned);
    }
    outputTotalBytes += owned.byteLength;
    if (previewCollectedBytes < previewBudget) {
      const remaining = previewBudget - previewCollectedBytes;
      // Copy when streaming to a sink so caller/worker transfer cannot detach preview buffers.
      const take =
        !useSink && owned.byteLength <= remaining
          ? owned
          : owned.slice(0, Math.min(owned.byteLength, remaining));
      previewChunks.push(take);
      previewCollectedBytes += take.byteLength;
    }
  };

  const flushPendingSinkChunks = async () => {
    if (!sinkCallback || pendingSinkChunks.length === 0) return;
    const batch = pendingSinkChunks.splice(0, pendingSinkChunks.length);
    for (const chunk of batch) {
      await sinkCallback(chunk);
    }
  };

  const requestedDecompressPorts = (params.decompressPorts ?? []).filter((p) => p.length > 0);
  const decompressPortSet = new Set<string>(requestedDecompressPorts);
  for (const port of decompressPortSet) {
    if (!portOrder.includes(port)) {
      throw new WorkbenchError(
        'config',
        `Opt-in gzip decompression references unknown port "${port}" (expected one of [${portOrder.join(', ')}]).`,
      );
    }
  }

  let gzCompiled: WebAssembly.Module | null = null;
  if (decompressPortSet.size > 0) {
    if (!params.gzipDecompressModuleBytes) {
      throw new WorkbenchError(
        'preparation',
        'Opt-in gzip decompression module bytes were not provided. Execution was not started.',
      );
    }
    try {
      gzCompiled = await WebAssembly.compile(params.gzipDecompressModuleBytes.slice(0));
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'The gzip module bytes were rejected.';
      throw new WorkbenchError(
        'preparation',
        `Gzip decompression module failed to compile. Execution was not started. ${detail}`,
      );
    }
    if (WebAssembly.Module.imports(gzCompiled).length > 0) {
      throw new WorkbenchError(
        'preparation',
        'Gzip decompression module declares host imports, which Moonwater forbids.',
      );
    }
  }

  let maxInputBytes = 0;
  for (const spec of portSpecs) {
    const raw = params.inputs[spec.name];
    const items = Array.isArray(raw) ? raw : [raw];
    for (const src of items) {
      const len = src instanceof Uint8Array ? src.byteLength : src.size;
      if (len > maxInputBytes) maxInputBytes = len;
    }
  }
  const initialChunkCap = maxInputBytes > 0 ? Math.min(chunkBytes, maxInputBytes) : 0;

  const session = initBrowserStreamSession(
    exports,
    params.config,
    resolvedMeta,
    initialChunkCap,
    portOrder,
    portSpecs,
  );

  const inputDigests: Record<string, StreamDigest> = {};
  let gzInputBytesTotal = 0;
  let gzOutputBytesTotal = 0;
  let gzElapsedMsTotal = 0;
  const gzDecompressedHasher = new IncrementalSha256();
  const gzDecompressedPorts: string[] = [];

  const streamOneItem = async (
    port: string,
    source: StreamInputSource,
    itemIndex?: number,
    itemCount?: number,
  ): Promise<StreamDigest> => {
    const isBlob = !(source instanceof Uint8Array);
    const totalBytes = isBlob ? source.size : source.byteLength;
    const portHasher = new IncrementalSha256();
    const extra = itemIndex !== undefined && itemCount !== undefined ? { itemIndex, itemCount } : {};

    if (gzCompiled && decompressPortSet.has(port)) {
      const gzSession = await tryCreateBrowserStreamSession(gzCompiled, {
        config: {},
        meta: resolvedMeta,
        chunkCapacityBytes: totalBytes > 0 ? Math.min(chunkBytes, totalBytes) : 0,
      });
      if (!gzSession) {
        throw new WorkbenchError(
          'preparation',
          'Gzip decompression module does not support moonwater-stream-v1. Execution was not started.',
        );
      }
      const gzStart = performance.now();
      const forwardDecompressed = (decompressedView: Uint8Array) => {
        if (decompressedView.byteLength === 0) return;
        gzOutputBytesTotal += decompressedView.byteLength;
        gzDecompressedHasher.update(decompressedView);
        session.push(port, decompressedView, collectOutputView);
      };
      try {
        if (totalBytes === 0) {
          params.onProgress?.({ port, bytesProcessed: 0, totalBytes: 0, chunkBytes, ...extra });
        } else {
          for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
            const end = Math.min(totalBytes, offset + chunkBytes);
            const chunk = isBlob
              ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
              : source.subarray(offset, end);
            portHasher.update(chunk);
            gzInputBytesTotal += chunk.byteLength;
            gzSession.push('compressed', chunk, forwardDecompressed);
            await flushPendingSinkChunks();
            params.onProgress?.({ port, bytesProcessed: end, totalBytes, chunkBytes, ...extra });
          }
        }
        gzSession.endPort('compressed', forwardDecompressed);
        await flushPendingSinkChunks();
        gzSession.finish(forwardDecompressed);
        await flushPendingSinkChunks();
      } finally {
        gzSession.dispose();
      }
      gzElapsedMsTotal += Math.max(0, performance.now() - gzStart);
      if (!gzDecompressedPorts.includes(port)) gzDecompressedPorts.push(port);
    } else if (totalBytes === 0) {
      params.onProgress?.({ port, bytesProcessed: 0, totalBytes: 0, chunkBytes, ...extra });
    } else {
      for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
        const end = Math.min(totalBytes, offset + chunkBytes);
        const chunk = isBlob
          ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
          : source.subarray(offset, end);
        portHasher.update(chunk);
        session.push(port, chunk, collectOutputView);
        await flushPendingSinkChunks();
        params.onProgress?.({ port, bytesProcessed: end, totalBytes, chunkBytes, ...extra });
      }
    }

    return {
      bytes: portHasher.totalBytes(),
      sha256: portHasher.digestHex(),
    };
  };

  try {
    for (const spec of portSpecs) {
      const port = spec.name;
      const raw = params.inputs[port];
      if (spec.variadic) {
        if (!session.endItem) {
          throw new WorkbenchError(
            'preparation',
            `Variadic port "${port}" requires moonwater-stream-v2 mw_stream_end_item export.`,
          );
        }
        const items = Array.isArray(raw) ? raw : [raw];
        const itemDigests: StreamDigest[] = [];
        for (let idx = 0; idx < items.length; idx += 1) {
          const digest = await streamOneItem(port, items[idx], idx, items.length);
          session.endItem(port, collectOutputView);
          await flushPendingSinkChunks();
          itemDigests.push(digest);
        }
        session.endPort(port, collectOutputView);
        await flushPendingSinkChunks();
        inputDigests[port] = variadicStreamDigest(itemDigests);
      } else {
        if (Array.isArray(raw)) {
          throw new WorkbenchError(
            'config',
            `Non-variadic input port "${port}" expects a single input source, not an array.`,
          );
        }
        const digest = await streamOneItem(port, raw);
        session.endPort(port, collectOutputView);
        await flushPendingSinkChunks();
        inputDigests[port] = digest;
      }
    }

    session.finish(collectOutputView);
    await flushPendingSinkChunks();
  } finally {
    session.dispose();
  }

  const outputBlob = useSink
    ? new Blob([], { type: 'application/octet-stream' })
    : new Blob(outputChunks, { type: 'application/octet-stream' });
  const outputBytes =
    !useSink && outputTotalBytes <= inlineOutputLimitBytes
      ? concatChunks(outputChunks, outputTotalBytes)
      : undefined;
  const previewBytes = concatChunks(previewChunks, previewCollectedBytes);
  const previewText = new TextDecoder().decode(previewBytes);
  const preview = outputTotalBytes <= previewBudget ? parsePreview(previewText) : previewText;
  const decompression: StreamDecompressionMetrics | undefined =
    gzDecompressedPorts.length > 0
      ? {
          inputBytes: gzInputBytesTotal,
          outputBytes: gzOutputBytesTotal,
          elapsedMs: gzElapsedMsTotal,
          decompressedSha256: gzDecompressedHasher.digestHex(),
          ports: gzDecompressedPorts,
        }
      : undefined;

  return {
    outputBytes,
    outputBlob,
    previewBytes,
    preview,
    warnings: [],
    inputDigests,
    outputDigest: {
      bytes: outputHasher.totalBytes(),
      sha256: outputHasher.digestHex(),
    },
    portOrder,
    chunkBytes,
    ...(useSink ? { streamedToSink: true } : {}),
    ...(decompression ? { decompression } : {}),
  };
}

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

  supportsStreaming(): boolean {
    return supportsStreaming(this.exports);
  }

  streamPortOrder(): string[] {
    if (!supportsStreaming(this.exports)) {
      throw new WorkbenchError('preparation', 'Module does not support moonwater-stream-v1. Execution was not started.');
    }
    return readStreamPortOrder(this.exports);
  }

  async executeStream(params: ExecuteStreamParams): Promise<StreamAdapterResult> {
    if (!supportsStreaming(this.exports)) {
      throw new WorkbenchError('preparation', 'Module does not support moonwater-stream-v1. Execution was not started.');
    }
    return executeStream(this.exports, params);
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

  supportsStreaming(): boolean {
    return supportsStreaming(this.exports);
  }

  streamPortOrder(): string[] {
    if (!supportsStreaming(this.exports)) {
      throw new WorkbenchError('preparation', 'Module does not support moonwater-stream-v1. Execution was not started.');
    }
    return readStreamPortOrder(this.exports);
  }

  async executeStream(params: ExecuteStreamParams): Promise<StreamAdapterResult> {
    if (!supportsStreaming(this.exports)) {
      throw new WorkbenchError('preparation', 'Module does not support moonwater-stream-v1. Execution was not started.');
    }
    return executeStream(this.exports, params);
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

export class MoonwaterStreamV2Adapter implements DemoAdapter {
  readonly id = 'moonwater-stream-v2';
  readonly supportedAbi = 'moonwater-stream-v2';
  private exports: MoonwaterStreamV1Exports | null = null;

  async prepare(moduleBytes: ArrayBuffer): Promise<void> {
    let instance: WebAssembly.Instance;
    try {
      ({ instance } = await WebAssembly.instantiate(moduleBytes, {}));
    } catch (error) {
      const detail = error instanceof Error ? error.message : 'The module bytes were rejected.';
      throw new WorkbenchError('preparation', `Module failed to instantiate. Execution was not started. ${detail}`);
    }
    if (!supportsStreaming(instance.exports) || instance.exports.mw_stream_abi_version() !== 2) {
      throw new WorkbenchError(
        'preparation',
        'Module is missing moonwater-stream-v2 exports. Execution was not started.',
      );
    }
    this.exports = instance.exports;
  }

  supportsStreaming(): boolean {
    return supportsStreaming(this.exports);
  }

  streamPortOrder(): string[] {
    if (!supportsStreaming(this.exports)) {
      throw new WorkbenchError('preparation', 'Module does not support moonwater-stream-v2. Execution was not started.');
    }
    return readStreamPortOrder(this.exports);
  }

  async executeStream(params: ExecuteStreamParams): Promise<StreamAdapterResult> {
    if (!supportsStreaming(this.exports)) {
      throw new WorkbenchError('preparation', 'Module does not support moonwater-stream-v2. Execution was not started.');
    }
    return executeStream(this.exports, params);
  }

  async execute(inputBytes: ArrayBuffer, config: unknown): Promise<AdapterResult> {
    if (!supportsStreaming(this.exports)) {
      throw new WorkbenchError('preparation', 'Module was not prepared. Execution was not started.');
    }
    const ports = readStreamPortOrder(this.exports);
    if (ports.length !== 1) {
      throw new WorkbenchError('preparation', 'Multi-port moonwater-stream-v2 module requires streaming execution.');
    }
    const res = await executeStream(this.exports, {
      inputs: { [ports[0]]: [new Uint8Array(inputBytes)] },
      config,
    });
    const buf = res.outputBytes
      ? res.outputBytes.slice().buffer
      : await res.outputBlob.arrayBuffer();
    return { outputBytes: buf, preview: res.preview, warnings: res.warnings };
  }

  dispose(): void {
    this.exports = null;
  }
}

export function createAdapter(adapterId: string): DemoAdapter {
  if (adapterId === 'calibration-abi-v1') return new CalibrationAdapter();
  if (adapterId === 'moonwater-abi-v1') return new MoonwaterAbiV1Adapter();
  if (adapterId === 'moonwater-abi-v2') return new MoonwaterAbiV2Adapter();
  if (adapterId === 'moonwater-stream-v2') return new MoonwaterStreamV2Adapter();
  throw new WorkbenchError('preparation', `No browser adapter is registered for ${adapterId}. Execution was not started.`);
}

function readModuleOutputSlice(exports: {
  memory: WebAssembly.Memory;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
}): Uint8Array<ArrayBuffer> {
  const outLen = exports.mw_output_len();
  if (outLen <= 0) return new Uint8Array(0);
  const outPtr = exports.mw_output_ptr();
  return new Uint8Array(exports.memory.buffer, outPtr, outLen).slice();
}

function throwStatusError(status: number, text: string, context: string): never {
  if (status === 2) throw new WorkbenchError('input', `Scientific input error. ${formatErrorDetail(text)}`);
  if (status === 3) throw new WorkbenchError('config', `The module rejected the configuration. ${formatErrorDetail(text)}`);
  if (status === 4) throw new WorkbenchError('limit', `Execution limit exceeded. ${formatErrorDetail(text)}`);
  throw new WorkbenchError('preparation', `Module returned status ${status} during ${context}. Execution was not started.`);
}

function concatChunks(chunks: Uint8Array[], totalBytes: number): Uint8Array<ArrayBuffer> {
  if (totalBytes === 0 || chunks.length === 0) return new Uint8Array(0);
  if (chunks.length === 1 && chunks[0].byteLength === totalBytes) {
    return chunks[0].slice();
  }
  const out = new Uint8Array(totalBytes);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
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

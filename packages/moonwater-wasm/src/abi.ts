/**
 * Zero-dependency Moonwater WASM ABI runner (`moonwater-abi-v1`, `moonwater-abi-v2`,
 * and `moonwater-stream-v1`) for browsers and Node 22+.
 *
 * Enforces zero host imports (`WebAssembly.Module.imports(mod).length === 0`) by default
 * and keeps input/output hashing O(1) RAM via `IncrementalSha256`.
 *
 * License: MIT OR Apache-2.0
 */

import { canonicalJson } from './canonical.js';
import {
  DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
  MAX_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
  resolveBrowserExecutionProfile,
} from './environment.js';
import {
  buildToolReceipt,
  type ReceiptDecompressCodec,
  type ReceiptDigest,
} from './receipt.js';
import { IncrementalSha256, sha256Hex } from './sha256.js';

export const DEFAULT_PREVIEW_LIMIT_BYTES = 64 * 1024; // 64 KiB

export type MoonwaterModuleInput = ArrayBuffer | Uint8Array | WebAssembly.Module;

export type StreamInputSource = Uint8Array | Blob;

export type StreamProgressEvent = {
  port: string;
  bytesProcessed: number;
  totalBytes: number;
  chunkBytes: number;
};

export type StreamExecutionMeta = {
  maxDecompressedBytes?: number;
  [key: string]: unknown;
};

export type MoonwaterModuleInspection = {
  abiVersion: 1 | 2 | null;
  supportsStreaming: boolean;
  streamPortOrder: string[] | null;
  importCount: number;
  exports: string[];
  sha256?: string;
};

export type InspectModuleOptions = {
  /**
   * By default, Moonwater rejects any WASM module with host imports (`importCount > 0`).
   * Set `allowImports: true` only to inspect foreign module metadata without instantiating it.
   */
  allowImports?: boolean;
};

export type RunMoonwaterToolOptions = {
  module: MoonwaterModuleInput;
  tool?: { id: string; version: string };
  input?: StreamInputSource;
  inputs?: Record<string, StreamInputSource>;
  config?: Record<string, unknown>;
  meta?: StreamExecutionMeta;
  chunkBytes?: number;
  inlineOutputLimitBytes?: number;
  previewLimitBytes?: number;
  decompress?: ReceiptDecompressCodec;
  moonwaterVersion?: string;
  onProgress?: (event: StreamProgressEvent) => void;
};

export type RunMoonwaterToolResult = {
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputBlob: Blob;
  outputTextPreview?: string;
  outputDigest: ReceiptDigest;
  inputDigests: Record<string, ReceiptDigest>;
  streamed: boolean;
  chunkBytes?: number;
  portOrder?: string[];
  receiptJson?: string;
};

export type MoonwaterWasmErrorOptions = {
  kind: string;
  message: string;
  status?: number;
  line?: number;
  record?: number;
};

export class MoonwaterWasmError extends Error {
  readonly kind: string;
  readonly status: number | undefined;
  readonly line: number | undefined;
  readonly record: number | undefined;

  constructor(options: MoonwaterWasmErrorOptions) {
    super(options.message);
    this.name = 'MoonwaterWasmError';
    this.kind = options.kind;
    this.status = options.status;
    this.line = options.line;
    this.record = options.record;
  }
}

type MoonwaterAbiExports = {
  memory: WebAssembly.Memory;
  mw_abi_version: () => number;
  mw_alloc: (len: number) => number;
  mw_dealloc: (ptr: number, len: number) => void;
  mw_execute: (inputPtr: number, inputLen: number, configPtr: number, configLen: number) => number;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
};

type MoonwaterStreamV1Exports = MoonwaterAbiExports & {
  mw_stream_abi_version: () => number;
  mw_stream_port_order: () => number;
  mw_stream_begin: (configPtr: number, configLen: number, metaPtr: number, metaLen: number) => number;
  mw_stream_push: (portPtr: number, portLen: number, chunkPtr: number, chunkLen: number) => number;
  mw_stream_end_port: (portPtr: number, portLen: number) => number;
  mw_stream_finish: () => number;
};

function toOwnedBytes(input: ArrayBuffer | Uint8Array): Uint8Array<ArrayBuffer> {
  if (input instanceof Uint8Array) {
    const copy = new Uint8Array(input.byteLength);
    copy.set(input);
    return copy;
  }
  const copy = new Uint8Array(input.byteLength);
  copy.set(new Uint8Array(input));
  return copy;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function hasBaseAbiExports(exports: unknown): exports is MoonwaterAbiExports {
  if (!exports || typeof exports !== 'object') return false;
  const candidate = exports as Partial<MoonwaterAbiExports>;
  return Boolean(
    candidate.memory
    && typeof candidate.mw_abi_version === 'function'
    && typeof candidate.mw_alloc === 'function'
    && typeof candidate.mw_dealloc === 'function'
    && typeof candidate.mw_execute === 'function'
    && typeof candidate.mw_output_ptr === 'function'
    && typeof candidate.mw_output_len === 'function',
  );
}

function hasStreamingExports(exports: unknown): exports is MoonwaterStreamV1Exports {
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
    return candidate.mw_stream_abi_version() === 1;
  } catch {
    return false;
  }
}

function readOutputSlice(exports: {
  memory: WebAssembly.Memory;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
}): Uint8Array<ArrayBuffer> {
  const outLen = exports.mw_output_len();
  if (outLen <= 0) return new Uint8Array(0);
  const outPtr = exports.mw_output_ptr();
  return new Uint8Array(exports.memory.buffer, outPtr, outLen).slice();
}

function defaultKindForStatus(status: number): string {
  if (status === 2) return 'input';
  if (status === 3) return 'config';
  if (status === 4) return 'limit';
  return 'preparation';
}

function throwStatusError(status: number, rawText: string, context: string): never {
  try {
    const parsed: unknown = JSON.parse(rawText);
    if (isPlainObject(parsed) && typeof parsed.message === 'string') {
      const kind =
        typeof parsed.kind === 'string' && parsed.kind.length > 0
          ? parsed.kind
          : defaultKindForStatus(status);
      const line =
        typeof parsed.line === 'number' && Number.isSafeInteger(parsed.line)
          ? parsed.line
          : undefined;
      const record =
        typeof parsed.record === 'number' && Number.isSafeInteger(parsed.record)
          ? parsed.record
          : undefined;
      throw new MoonwaterWasmError({
        kind,
        status,
        message: parsed.message,
        line,
        record,
      });
    }
  } catch (error) {
    if (error instanceof MoonwaterWasmError) throw error;
    // Fall through to raw message.
  }

  const trimmed = rawText.trim();
  throw new MoonwaterWasmError({
    kind: defaultKindForStatus(status),
    status,
    message: trimmed.length > 0 ? trimmed : `Module returned status ${status} during ${context}.`,
  });
}

function readStreamPortOrder(exports: MoonwaterStreamV1Exports): string[] {
  let status: number;
  try {
    status = exports.mw_stream_port_order();
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new MoonwaterWasmError({
      kind: 'trap',
      message: `WASM trap during mw_stream_port_order: ${detail}`,
    });
  }
  const output = readOutputSlice(exports);
  const text = new TextDecoder().decode(output);
  if (status !== 0) {
    throwStatusError(status, text, 'mw_stream_port_order');
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: 'Module returned invalid JSON from mw_stream_port_order.',
    });
  }
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: 'Module returned an empty or non-array stream port order.',
    });
  }
  const seen = new Set<string>();
  const ports: string[] = [];
  for (const item of parsed) {
    if (typeof item !== 'string' || item.length === 0) {
      throw new MoonwaterWasmError({
        kind: 'preparation',
        message: 'Module stream port order contains an invalid port name.',
      });
    }
    if (seen.has(item)) {
      throw new MoonwaterWasmError({
        kind: 'preparation',
        message: `Module stream port order contains duplicate port "${item}".`,
      });
    }
    seen.add(item);
    ports.push(item);
  }
  return ports;
}

function compareUtf8Bytes(left: Uint8Array, right: Uint8Array): number {
  const len = Math.min(left.byteLength, right.byteLength);
  for (let i = 0; i < len; i += 1) {
    if (left[i] !== right[i]) return left[i] - right[i];
  }
  return left.byteLength - right.byteLength;
}

/**
 * Encode named input ports into canonical ascending UTF-8 byte order
 * `moonwater-abi-v2` binary framing.
 */
export function encodeMultiInputs(
  ports: Record<string, Uint8Array | ArrayBuffer>,
): Uint8Array<ArrayBuffer> {
  const encoder = new TextEncoder();
  const entries = Object.entries(ports).map(([name, raw]) => {
    if (name.length === 0) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: 'Input port name must not be empty.',
      });
    }
    const nameBytes = encoder.encode(name);
    const dataBytes = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
    return { name, nameBytes, dataBytes };
  });
  entries.sort((left, right) => compareUtf8Bytes(left.nameBytes, right.nameBytes));

  let totalBytes = 4;
  for (let i = 0; i < entries.length; i += 1) {
    if (i > 0 && entries[i - 1].name === entries[i].name) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: `Duplicate input port "${entries[i].name}".`,
      });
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

async function compileMoonwaterModule(
  moduleInput: MoonwaterModuleInput,
): Promise<{ compiled: WebAssembly.Module; sha256?: string }> {
  if (moduleInput instanceof WebAssembly.Module) {
    return { compiled: moduleInput };
  }
  const owned = toOwnedBytes(moduleInput);
  const sha256 = sha256Hex(owned);
  try {
    const compiled = await WebAssembly.compile(owned);
    return { compiled, sha256 };
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: `Failed to compile WebAssembly module: ${detail}`,
    });
  }
}

function assertZeroImports(compiled: WebAssembly.Module): void {
  const imports = WebAssembly.Module.imports(compiled);
  if (imports.length > 0) {
    const preview = imports
      .slice(0, 4)
      .map((entry) => `${entry.module}.${entry.name}`)
      .join(', ');
    const suffix = imports.length > 4 ? `, … (${imports.length} total)` : '';
    throw new MoonwaterWasmError({
      kind: 'host_imports_forbidden',
      message: `Moonwater WASM modules must declare zero host imports; found ${imports.length}: ${preview}${suffix}.`,
    });
  }
}

async function instantiateZeroImportModule(compiled: WebAssembly.Module): Promise<WebAssembly.Instance> {
  assertZeroImports(compiled);
  try {
    return await WebAssembly.instantiate(compiled, {});
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: `Failed to instantiate WebAssembly module: ${detail}`,
    });
  }
}

/**
 * Compile and inspect a Moonwater WASM module's ABI capabilities and host imports.
 * Strictly rejects modules with `importCount > 0` unless `options.allowImports` is true.
 */
export async function inspectMoonwaterModule(
  moduleInput: MoonwaterModuleInput,
  options: InspectModuleOptions = {},
): Promise<MoonwaterModuleInspection> {
  const { compiled, sha256 } = await compileMoonwaterModule(moduleInput);
  const imports = WebAssembly.Module.imports(compiled);
  const importCount = imports.length;
  const exportNames = WebAssembly.Module.exports(compiled)
    .map((entry) => entry.name)
    .sort();

  if (importCount > 0) {
    if (!options.allowImports) {
      assertZeroImports(compiled);
    }
    return {
      abiVersion: null,
      supportsStreaming: false,
      streamPortOrder: null,
      importCount,
      exports: exportNames,
      ...(sha256 !== undefined ? { sha256 } : {}),
    };
  }

  const instance = await instantiateZeroImportModule(compiled);
  const exports = instance.exports;

  let abiVersion: 1 | 2 | null = null;
  if (hasBaseAbiExports(exports)) {
    try {
      const version = exports.mw_abi_version();
      if (version === 1 || version === 2) {
        abiVersion = version;
      }
    } catch {
      abiVersion = null;
    }
  }

  const streaming = hasStreamingExports(exports);
  const streamPortOrder = streaming ? readStreamPortOrder(exports) : null;

  return {
    abiVersion,
    supportsStreaming: streaming,
    streamPortOrder,
    importCount,
    exports: exportNames,
    ...(sha256 !== undefined ? { sha256 } : {}),
  };
}

function concatChunks(chunks: Uint8Array<ArrayBuffer>[], totalBytes: number): Uint8Array<ArrayBuffer> {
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

async function materializeSource(source: StreamInputSource): Promise<Uint8Array<ArrayBuffer>> {
  if (source instanceof Uint8Array) {
    return toOwnedBytes(source);
  }
  return new Uint8Array(await source.arrayBuffer());
}

function decodeTextPreview(bytes: Uint8Array): string {
  return new TextDecoder('utf-8', { fatal: false }).decode(bytes);
}

/**
 * Execute a Moonwater WASM microtool in browser or Node 22+.
 *
 * Automatically uses `moonwater-stream-v1` when exported (streaming `Blob.slice()` /
 * `Uint8Array.subarray()` with O(1) RAM incremental SHA-256), or falls back cleanly
 * to `moonwater-abi-v1` / `moonwater-abi-v2` for non-streaming modules.
 */
export async function runMoonwaterTool(
  options: RunMoonwaterToolOptions,
): Promise<RunMoonwaterToolResult> {
  if (options.input !== undefined && options.inputs !== undefined) {
    throw new MoonwaterWasmError({
      kind: 'config',
      status: 3,
      message: 'Pass either `input` or `inputs`, not both.',
    });
  }
  if (options.input === undefined && options.inputs === undefined) {
    throw new MoonwaterWasmError({
      kind: 'config',
      status: 3,
      message: 'Either `input` or `inputs` must be provided.',
    });
  }

  const config = options.config ?? {};
  if (!isPlainObject(config)) {
    throw new MoonwaterWasmError({
      kind: 'config',
      status: 3,
      message: 'Tool `config` must be a plain JSON object.',
    });
  }

  const inlineOutputLimitBytes =
    options.inlineOutputLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.inlineOutputLimitBytes))
      : STREAM_INLINE_OUTPUT_LIMIT_BYTES;
  const previewLimitBytes =
    options.previewLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.previewLimitBytes))
      : DEFAULT_PREVIEW_LIMIT_BYTES;

  const { compiled } = await compileMoonwaterModule(options.module);
  const instance = await instantiateZeroImportModule(compiled);
  const exports = instance.exports;

  // 1. Streaming path (`moonwater-stream-v1`)
  if (hasStreamingExports(exports)) {
    const profile = resolveBrowserExecutionProfile();
    let chunkBytes: number;
    if (options.chunkBytes !== undefined) {
      if (!Number.isSafeInteger(options.chunkBytes) || options.chunkBytes <= 0) {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: 'Streaming `chunkBytes` must be a positive safe integer.',
        });
      }
      if (options.chunkBytes > MAX_STREAM_CHUNK_BYTES) {
        throw new MoonwaterWasmError({
          kind: 'limit',
          status: 4,
          message: `Streaming chunkBytes (${options.chunkBytes}) exceeds the ${MAX_STREAM_CHUNK_BYTES}-byte safe ceiling.`,
        });
      }
      chunkBytes = options.chunkBytes;
    } else {
      chunkBytes = profile.chunkBytes;
    }

    const portOrder = readStreamPortOrder(exports);
    const streamInputs: Record<string, StreamInputSource> = {};
    if (options.input !== undefined) {
      if (portOrder.length !== 1) {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: `Multi-port module requires named \`inputs\` for ports [${portOrder.join(', ')}].`,
        });
      }
      streamInputs[portOrder[0]] = options.input;
    } else {
      const supplied = options.inputs!;
      const expected = new Set(portOrder);
      for (const port of portOrder) {
        if (!Object.prototype.hasOwnProperty.call(supplied, port)) {
          throw new MoonwaterWasmError({
            kind: 'config',
            status: 3,
            message: `Missing required streaming input port "${port}".`,
          });
        }
        streamInputs[port] = supplied[port];
      }
      for (const suppliedPort of Object.keys(supplied)) {
        if (!expected.has(suppliedPort)) {
          throw new MoonwaterWasmError({
            kind: 'config',
            status: 3,
            message: `Unexpected streaming input port "${suppliedPort}".`,
          });
        }
      }
    }

    const encoder = new TextEncoder();
    const configBytes = encoder.encode(canonicalJson(config));
    const resolvedMeta: StreamExecutionMeta = {
      maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
      ...options.meta,
    };
    const metaBytes = encoder.encode(canonicalJson(resolvedMeta));

    const outputHasher = new IncrementalSha256();
    const outputChunks: Uint8Array<ArrayBuffer>[] = [];
    let outputTotalBytes = 0;

    const previewChunks: Uint8Array<ArrayBuffer>[] = [];
    let previewCollectedBytes = 0;

    const collectOutputChunk = () => {
      const chunk = readOutputSlice(exports);
      if (chunk.byteLength === 0) return;
      outputHasher.update(chunk);
      outputChunks.push(chunk);
      outputTotalBytes += chunk.byteLength;
      if (previewCollectedBytes < previewLimitBytes) {
        const remaining = previewLimitBytes - previewCollectedBytes;
        const take = chunk.byteLength <= remaining ? chunk : chunk.slice(0, remaining);
        previewChunks.push(take);
        previewCollectedBytes += take.byteLength;
      }
    };

    // mw_stream_begin
    const configPtr = configBytes.byteLength > 0 ? exports.mw_alloc(configBytes.byteLength) : 0;
    if (configBytes.byteLength > 0 && configPtr === 0) {
      throw new MoonwaterWasmError({
        kind: 'limit',
        status: 4,
        message: 'Module refused to allocate config buffer.',
      });
    }
    let metaPtr = 0;
    try {
      metaPtr = metaBytes.byteLength > 0 ? exports.mw_alloc(metaBytes.byteLength) : 0;
      if (metaBytes.byteLength > 0 && metaPtr === 0) {
        throw new MoonwaterWasmError({
          kind: 'limit',
          status: 4,
          message: 'Module refused to allocate stream metadata buffer.',
        });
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
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        throw new MoonwaterWasmError({
          kind: 'trap',
          message: `WASM trap during mw_stream_begin: ${detail}`,
        });
      }
      if (beginStatus !== 0) {
        const errText = new TextDecoder().decode(readOutputSlice(exports));
        throwStatusError(beginStatus, errText, 'mw_stream_begin');
      }
      collectOutputChunk();
    } finally {
      if (metaPtr !== 0 && metaBytes.byteLength > 0) exports.mw_dealloc(metaPtr, metaBytes.byteLength);
      if (configPtr !== 0 && configBytes.byteLength > 0) exports.mw_dealloc(configPtr, configBytes.byteLength);
    }

    // Stream ordered ports chunk-by-chunk
    const inputDigests: Record<string, ReceiptDigest> = {};
    for (const port of portOrder) {
      const source = streamInputs[port];
      const isBlob = !(source instanceof Uint8Array);
      const totalBytes = isBlob ? source.size : source.byteLength;
      const portNameBytes = encoder.encode(port);
      const portHasher = new IncrementalSha256();

      const portPtr = exports.mw_alloc(portNameBytes.byteLength);
      if (portNameBytes.byteLength > 0 && portPtr === 0) {
        throw new MoonwaterWasmError({
          kind: 'limit',
          status: 4,
          message: `Module refused to allocate port name buffer for "${port}".`,
        });
      }
      const chunkBufLen = totalBytes > 0 ? Math.min(chunkBytes, totalBytes) : 0;
      let chunkPtr = 0;
      try {
        if (chunkBufLen > 0) {
          chunkPtr = exports.mw_alloc(chunkBufLen);
          if (chunkPtr === 0) {
            throw new MoonwaterWasmError({
              kind: 'limit',
              status: 4,
              message: `Module refused to allocate ${chunkBufLen}-byte stream chunk buffer.`,
            });
          }
        }

        // Write port name after both allocations so linear memory growth cannot invalidate the view.
        new Uint8Array(exports.memory.buffer, portPtr, portNameBytes.byteLength).set(portNameBytes);

        if (totalBytes === 0) {
          options.onProgress?.({ port, bytesProcessed: 0, totalBytes: 0, chunkBytes });
        } else {
          for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
            const end = Math.min(totalBytes, offset + chunkBytes);
            const chunk = isBlob
              ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
              : source.subarray(offset, end);

            if (chunk.byteLength > chunkBufLen) {
              throw new MoonwaterWasmError({
                kind: 'limit',
                status: 4,
                message: `Stream chunk (${chunk.byteLength} bytes) exceeded allocated buffer (${chunkBufLen} bytes).`,
              });
            }
            portHasher.update(chunk);

            if (chunk.byteLength > 0) {
              new Uint8Array(exports.memory.buffer, chunkPtr, chunk.byteLength).set(chunk);
            }

            let pushStatus: number;
            try {
              pushStatus = exports.mw_stream_push(portPtr, portNameBytes.byteLength, chunkPtr, chunk.byteLength);
            } catch (error) {
              const detail = error instanceof Error ? error.message : String(error);
              throw new MoonwaterWasmError({
                kind: 'trap',
                message: `WASM trap during mw_stream_push on port "${port}": ${detail}`,
              });
            }
            if (pushStatus !== 0) {
              const errText = new TextDecoder().decode(readOutputSlice(exports));
              throwStatusError(pushStatus, errText, 'mw_stream_push');
            }
            collectOutputChunk();
            options.onProgress?.({ port, bytesProcessed: end, totalBytes, chunkBytes });
          }
        }

        let endStatus: number;
        try {
          endStatus = exports.mw_stream_end_port(portPtr, portNameBytes.byteLength);
        } catch (error) {
          const detail = error instanceof Error ? error.message : String(error);
          throw new MoonwaterWasmError({
            kind: 'trap',
            message: `WASM trap during mw_stream_end_port on port "${port}": ${detail}`,
          });
        }
        if (endStatus !== 0) {
          const errText = new TextDecoder().decode(readOutputSlice(exports));
          throwStatusError(endStatus, errText, 'mw_stream_end_port');
        }
        collectOutputChunk();
      } finally {
        if (chunkPtr !== 0 && chunkBufLen > 0) exports.mw_dealloc(chunkPtr, chunkBufLen);
        if (portPtr !== 0 && portNameBytes.byteLength > 0) exports.mw_dealloc(portPtr, portNameBytes.byteLength);
      }

      inputDigests[port] = {
        bytes: portHasher.totalBytes(),
        sha256: portHasher.digestHex(),
      };
    }

    // mw_stream_finish
    let finishStatus: number;
    try {
      finishStatus = exports.mw_stream_finish();
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      throw new MoonwaterWasmError({
        kind: 'trap',
        message: `WASM trap during mw_stream_finish: ${detail}`,
      });
    }
    if (finishStatus !== 0) {
      const errText = new TextDecoder().decode(readOutputSlice(exports));
      throwStatusError(finishStatus, errText, 'mw_stream_finish');
    }
    collectOutputChunk();

    const outputBlob = new Blob(outputChunks, { type: 'application/octet-stream' });
    const outputBytes =
      outputTotalBytes <= inlineOutputLimitBytes
        ? concatChunks(outputChunks, outputTotalBytes)
        : undefined;
    const outputTextPreview = decodeTextPreview(concatChunks(previewChunks, previewCollectedBytes));
    const outputDigest: ReceiptDigest = {
      bytes: outputHasher.totalBytes(),
      sha256: outputHasher.digestHex(),
    };

    const receiptJson = options.tool
      ? buildToolReceipt({
          tool: options.tool,
          config,
          decompress: options.decompress ?? null,
          inputs: inputDigests,
          output: outputDigest,
          moonwaterVersion: options.moonwaterVersion,
        })
      : undefined;

    return {
      outputBytes,
      outputBlob,
      outputTextPreview,
      outputDigest,
      inputDigests,
      streamed: true,
      chunkBytes,
      portOrder,
      ...(receiptJson !== undefined ? { receiptJson } : {}),
    };
  }

  // 2. Non-streaming fallback (`moonwater-abi-v1` or `moonwater-abi-v2`)
  if (!hasBaseAbiExports(exports)) {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: 'Module is missing required moonwater-abi-v1 / moonwater-abi-v2 exports.',
    });
  }
  const abiVersion = exports.mw_abi_version();
  if (abiVersion !== 1 && abiVersion !== 2) {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: `Unsupported Moonwater WASM ABI version: ${abiVersion}.`,
    });
  }

  let payloadBytes: Uint8Array<ArrayBuffer>;
  const inputDigests: Record<string, ReceiptDigest> = {};

  if (abiVersion === 1) {
    let portName: string;
    let source: StreamInputSource;
    if (options.input !== undefined) {
      portName = 'input';
      source = options.input;
    } else {
      const entries = Object.entries(options.inputs!);
      if (entries.length !== 1) {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: `Single-input moonwater-abi-v1 module expects exactly 1 input port; received ${entries.length}.`,
        });
      }
      [portName, source] = entries[0];
    }
    payloadBytes = await materializeSource(source);
    inputDigests[portName] = {
      bytes: payloadBytes.byteLength,
      sha256: sha256Hex(payloadBytes),
    };
  } else {
    if (options.inputs === undefined) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: 'Multi-input moonwater-abi-v2 module requires named `inputs`.',
      });
    }
    const portNames = Object.keys(options.inputs).sort();
    if (portNames.length === 0) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: 'Multi-input moonwater-abi-v2 module requires at least one named input port.',
      });
    }
    const materialized: Record<string, Uint8Array<ArrayBuffer>> = {};
    for (const portName of portNames) {
      const bytes = await materializeSource(options.inputs[portName]);
      materialized[portName] = bytes;
      inputDigests[portName] = {
        bytes: bytes.byteLength,
        sha256: sha256Hex(bytes),
      };
    }
    payloadBytes = encodeMultiInputs(materialized);
  }

  const configBytes = new TextEncoder().encode(canonicalJson(config));
  const payloadPtr = payloadBytes.byteLength > 0 ? exports.mw_alloc(payloadBytes.byteLength) : 0;
  if (payloadBytes.byteLength > 0 && payloadPtr === 0) {
    throw new MoonwaterWasmError({
      kind: 'limit',
      status: 4,
      message: 'Module refused to allocate input buffer.',
    });
  }
  let configPtr = 0;
  let outputSlice: Uint8Array<ArrayBuffer>;
  try {
    configPtr = configBytes.byteLength > 0 ? exports.mw_alloc(configBytes.byteLength) : 0;
    if (configBytes.byteLength > 0 && configPtr === 0) {
      throw new MoonwaterWasmError({
        kind: 'limit',
        status: 4,
        message: 'Module refused to allocate config buffer.',
      });
    }

    if (payloadBytes.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, payloadPtr, payloadBytes.byteLength).set(payloadBytes);
    }
    if (configBytes.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, configPtr, configBytes.byteLength).set(configBytes);
    }

    let status: number;
    try {
      status = exports.mw_execute(payloadPtr, payloadBytes.byteLength, configPtr, configBytes.byteLength);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      throw new MoonwaterWasmError({
        kind: 'trap',
        message: `WASM trap during mw_execute: ${detail}`,
      });
    }

    outputSlice = readOutputSlice(exports);
    if (status !== 0) {
      throwStatusError(status, new TextDecoder().decode(outputSlice), 'mw_execute');
    }
  } finally {
    if (configPtr !== 0 && configBytes.byteLength > 0) exports.mw_dealloc(configPtr, configBytes.byteLength);
    if (payloadPtr !== 0 && payloadBytes.byteLength > 0) exports.mw_dealloc(payloadPtr, payloadBytes.byteLength);
  }

  const outputDigest: ReceiptDigest = {
    bytes: outputSlice.byteLength,
    sha256: sha256Hex(outputSlice),
  };
  const outputBlob = new Blob([outputSlice], { type: 'application/octet-stream' });
  const outputBytes = outputSlice.byteLength <= inlineOutputLimitBytes ? outputSlice : undefined;
  const previewSlice =
    outputSlice.byteLength <= previewLimitBytes ? outputSlice : outputSlice.subarray(0, previewLimitBytes);
  const outputTextPreview = decodeTextPreview(previewSlice);

  const receiptJson = options.tool
    ? buildToolReceipt({
        tool: options.tool,
        config,
        decompress: options.decompress ?? null,
        inputs: inputDigests,
        output: outputDigest,
        moonwaterVersion: options.moonwaterVersion,
      })
    : undefined;

  return {
    outputBytes,
    outputBlob,
    outputTextPreview,
    outputDigest,
    inputDigests,
    streamed: false,
    ...(receiptJson !== undefined ? { receiptJson } : {}),
  };
}

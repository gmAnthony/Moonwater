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
import type { StreamOutputSink } from './sink.js';

export const DEFAULT_PREVIEW_LIMIT_BYTES = 64 * 1024; // 64 KiB

export type MoonwaterModuleInput = ArrayBuffer | Uint8Array | WebAssembly.Module;

export type SliceableInputSource = {
  readonly size: number;
  slice(start?: number, end?: number): { arrayBuffer(): Promise<ArrayBuffer> };
  arrayBuffer?(): Promise<ArrayBuffer>;
};

export type StreamInputSource = Uint8Array | Blob | SliceableInputSource;

export type StreamPortSpec = {
  name: string;
  variadic: boolean;
  minItems: number;
};

export type StreamPortInput = StreamInputSource | readonly StreamInputSource[];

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

export type MoonwaterModuleInspection = {
  abiVersion: 1 | 2 | null;
  supportsStreaming: boolean;
  streamAbiVersion?: 1 | 2 | null;
  streamPortOrder: string[] | null;
  streamPortSpecs?: StreamPortSpec[] | null;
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
  input?: StreamPortInput;
  inputs?: Record<string, StreamPortInput>;
  config?: Record<string, unknown>;
  meta?: StreamExecutionMeta;
  chunkBytes?: number;
  inlineOutputLimitBytes?: number;
  previewLimitBytes?: number;
  /**
   * Explicit opt-in decompression policy (`'gzip'` or `{ [portName]: 'gzip' }`).
   * When paired with `gzipDecompressModule`, performs O(1)-RAM lockstep streaming
   * decompression via `moonwater.gzip-decompress` per selected port while hashing
   * raw pre-decompression input bytes for ADR-0008 receipts.
   */
  decompress?: ReceiptDecompressCodec;
  /**
   * Verified `moonwater.gzip-decompress` WASM module (`0` host imports,
   * `moonwater-stream-v1`) used to stream-decompress ports declared in `decompress`.
   */
  gzipDecompressModule?: MoonwaterModuleInput;
  moonwaterVersion?: string;
  /**
   * Optional streaming output sink (`WritableStream`, OPFS file handle, etc.).
   * When provided, emitted output chunks are written directly to `outputSink`
   * without accumulating `outputChunks` in JS heap RAM, while preserving
   * identical `outputDigest`, `outputTextPreview`, and ADR-0008 `receiptJson`.
   */
  outputSink?: StreamOutputSink;
  onProgress?: (event: StreamProgressEvent) => void;
};

export type RunMoonwaterToolResult = {
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputBlob: Blob;
  outputTextPreview?: string;
  outputDigest: ReceiptDigest;
  inputDigests: Record<string, ReceiptDigest>;
  streamed: boolean;
  outputStreamedToSink?: boolean;
  chunkBytes?: number;
  portOrder?: string[];
  receiptJson?: string;
};

export type CreateStreamSessionOptions = {
  config?: Record<string, unknown>;
  meta?: StreamExecutionMeta;
  chunkCapacityBytes?: number;
};

export type MoonwaterStreamSession = {
  readonly streamAbiVersion: 1 | 2;
  readonly portOrder: readonly string[];
  readonly portSpecs: readonly StreamPortSpec[];
  readonly maxChunkBytes: number;
  push: (port: string, chunk: Uint8Array, onEmit?: (emittedView: Uint8Array) => void) => void;
  endItem?: (port: string, onEmit?: (emittedView: Uint8Array) => void) => void;
  endPort: (port: string, onEmit?: (emittedView: Uint8Array) => void) => void;
  finish: (onEmit?: (emittedView: Uint8Array) => void) => void;
  dispose: () => void;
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

type MoonwaterStreamExports = {
  memory: WebAssembly.Memory;
  mw_alloc: (len: number) => number;
  mw_dealloc: (ptr: number, len: number) => void;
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

function hasStreamingExports(exports: unknown): exports is MoonwaterStreamExports {
  if (!exports || typeof exports !== 'object') return false;
  const candidate = exports as Partial<MoonwaterStreamExports>;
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

function readStreamPortOrder(exports: MoonwaterStreamExports): string[] {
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

function readStreamPortSpecs(exports: MoonwaterStreamExports): StreamPortSpec[] {
  const version = exports.mw_stream_abi_version();
  if (version === 1 || typeof exports.mw_stream_port_specs !== 'function') {
    return readStreamPortOrder(exports).map((name) => ({
      name,
      variadic: false,
      minItems: 1,
    }));
  }
  let status: number;
  try {
    status = exports.mw_stream_port_specs();
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error);
    throw new MoonwaterWasmError({
      kind: 'trap',
      message: `WASM trap during mw_stream_port_specs: ${detail}`,
    });
  }
  const output = readOutputSlice(exports);
  const text = new TextDecoder().decode(output);
  if (status !== 0) {
    throwStatusError(status, text, 'mw_stream_port_specs');
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: 'Module returned invalid JSON from mw_stream_port_specs.',
    });
  }
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: 'Module returned an empty or non-array stream port specs list.',
    });
  }
  const seen = new Set<string>();
  const specs: StreamPortSpec[] = [];
  for (const entry of parsed) {
    if (
      !isPlainObject(entry)
      || typeof entry.name !== 'string'
      || entry.name.length === 0
      || typeof entry.variadic !== 'boolean'
      || typeof entry.minItems !== 'number'
      || !Number.isSafeInteger(entry.minItems)
      || entry.minItems < 0
    ) {
      throw new MoonwaterWasmError({
        kind: 'preparation',
        message: 'Module stream port specs contains an invalid descriptor.',
      });
    }
    if (seen.has(entry.name)) {
      throw new MoonwaterWasmError({
        kind: 'preparation',
        message: `Module stream port specs contains duplicate port "${entry.name}".`,
      });
    }
    seen.add(entry.name);
    specs.push({
      name: entry.name,
      variadic: entry.variadic,
      minItems: entry.minItems,
    });
  }
  return specs;
}

function variadicPortDigest(itemDigests: readonly ReceiptDigest[]): ReceiptDigest {
  let totalBytes = 0;
  const canonicalItems = itemDigests.map((d) => {
    totalBytes += d.bytes;
    return { bytes: d.bytes, sha256: d.sha256 };
  });
  return {
    bytes: totalBytes,
    sha256: sha256Hex(new TextEncoder().encode(canonicalJson(canonicalItems))),
  };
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
  const streamAbiVersion: 1 | 2 | null = streaming
    ? (exports.mw_stream_abi_version() === 2 ? 2 : 1)
    : null;
  const streamPortSpecs = streaming ? readStreamPortSpecs(exports) : null;
  const streamPortOrder = streamPortSpecs ? streamPortSpecs.map((spec) => spec.name) : null;

  return {
    abiVersion,
    supportsStreaming: streaming,
    streamAbiVersion,
    streamPortOrder,
    streamPortSpecs,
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
  if (typeof source.arrayBuffer === 'function') {
    return new Uint8Array(await source.arrayBuffer());
  }
  return new Uint8Array(await source.slice(0, source.size).arrayBuffer());
}

function decodeTextPreview(bytes: Uint8Array): string {
  return new TextDecoder('utf-8', { fatal: false }).decode(bytes);
}

function initStreamSession(
  exports: MoonwaterStreamExports,
  config: Record<string, unknown>,
  meta: StreamExecutionMeta,
  chunkCapacityBytes?: number,
  precomputedPortOrder?: string[],
  precomputedPortSpecs?: StreamPortSpec[],
): MoonwaterStreamSession {
  const streamAbiVersion: 1 | 2 = exports.mw_stream_abi_version() === 2 ? 2 : 1;
  const portSpecs =
    precomputedPortSpecs
    ?? (precomputedPortOrder
      ? precomputedPortOrder.map((name) => ({ name, variadic: false, minItems: 1 }))
      : readStreamPortSpecs(exports));
  const portOrder = precomputedPortOrder ?? portSpecs.map((spec) => spec.name);
  const encoder = new TextEncoder();
  const configBytes = encoder.encode(canonicalJson(config));
  const metaBytes = encoder.encode(canonicalJson(meta));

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
  } finally {
    if (metaPtr !== 0 && metaBytes.byteLength > 0) exports.mw_dealloc(metaPtr, metaBytes.byteLength);
    if (configPtr !== 0 && configBytes.byteLength > 0) exports.mw_dealloc(configPtr, configBytes.byteLength);
  }

  // Pre-allocate reusable port-name buffers once per port.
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
    const portEncoded: Array<{ port: string; bytes: Uint8Array; ptr: number }> = [];
    for (const port of portOrder) {
      const bytes = encoder.encode(port);
      const ptr = bytes.byteLength > 0 ? exports.mw_alloc(bytes.byteLength) : 0;
      if (bytes.byteLength > 0 && ptr === 0) {
        throw new MoonwaterWasmError({
          kind: 'limit',
          status: 4,
          message: `Module refused to allocate port name buffer for "${port}".`,
        });
      }
      portBuffers.set(port, { ptr, len: bytes.byteLength });
      portEncoded.push({ port, bytes, ptr });
    }

    const requestedCap =
      chunkCapacityBytes !== undefined && chunkCapacityBytes > 0
        ? Math.min(MAX_STREAM_CHUNK_BYTES, Math.floor(chunkCapacityBytes))
        : 0;
    if (requestedCap > 0) {
      chunkPtr = exports.mw_alloc(requestedCap);
      if (chunkPtr === 0) {
        throw new MoonwaterWasmError({
          kind: 'limit',
          status: 4,
          message: `Module refused to allocate ${requestedCap}-byte stream chunk buffer.`,
        });
      }
      chunkCap = requestedCap;
    }

    // Write port names after all initial allocations so memory growth cannot invalidate views.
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
      throw new MoonwaterWasmError({
        kind: 'preparation',
        message: 'Streaming session has been disposed.',
      });
    }
  };

  const resolvePortBuf = (port: string) => {
    const existing = portBuffers.get(port);
    if (existing) return existing;
    // Allow diagnostic error tests with unknown ports by passing UTF-8 bytes directly.
    const bytes = encoder.encode(port);
    const ptr = bytes.byteLength > 0 ? exports.mw_alloc(bytes.byteLength) : 0;
    if (bytes.byteLength > 0 && ptr === 0) {
      throw new MoonwaterWasmError({
        kind: 'limit',
        status: 4,
        message: `Module refused to allocate port name buffer for "${port}".`,
      });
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
      throw new MoonwaterWasmError({
        kind: 'limit',
        status: 4,
        message: `Module refused to allocate ${allocLen}-byte stream chunk buffer.`,
      });
    }
    chunkPtr = nextPtr;
    chunkCap = allocLen;
  };

  return {
    streamAbiVersion,
    portOrder,
    portSpecs,
    maxChunkBytes: MAX_STREAM_CHUNK_BYTES,
    push(port, chunk, onEmit) {
      ensureOpen();
      const portEntry = resolvePortBuf(port);
      if (chunk.byteLength === 0) {
        let status: number;
        try {
          status = exports.mw_stream_push(portEntry.ptr, portEntry.len, 0, 0);
        } catch (error) {
          const detail = error instanceof Error ? error.message : String(error);
          throw new MoonwaterWasmError({
            kind: 'trap',
            message: `WASM trap during mw_stream_push on port "${port}": ${detail}`,
          });
        }
        if (status !== 0) {
          const errText = new TextDecoder().decode(readOutputSlice(exports));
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
        } catch (error) {
          const detail = error instanceof Error ? error.message : String(error);
          throw new MoonwaterWasmError({
            kind: 'trap',
            message: `WASM trap during mw_stream_push on port "${port}": ${detail}`,
          });
        }
        if (status !== 0) {
          const errText = new TextDecoder().decode(readOutputSlice(exports));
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
            } catch (error) {
              const detail = error instanceof Error ? error.message : String(error);
              throw new MoonwaterWasmError({
                kind: 'trap',
                message: `WASM trap during mw_stream_end_item on port "${port}": ${detail}`,
              });
            }
            if (status !== 0) {
              const errText = new TextDecoder().decode(readOutputSlice(exports));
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
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        throw new MoonwaterWasmError({
          kind: 'trap',
          message: `WASM trap during mw_stream_end_port on port "${port}": ${detail}`,
        });
      }
      if (status !== 0) {
        const errText = new TextDecoder().decode(readOutputSlice(exports));
        throwStatusError(status, errText, 'mw_stream_end_port');
      }
      emitView(onEmit);
    },
    finish(onEmit) {
      ensureOpen();
      let status: number;
      try {
        status = exports.mw_stream_finish();
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        throw new MoonwaterWasmError({
          kind: 'trap',
          message: `WASM trap during mw_stream_finish: ${detail}`,
        });
      }
      if (status !== 0) {
        const errText = new TextDecoder().decode(readOutputSlice(exports));
        throwStatusError(status, errText, 'mw_stream_finish');
      }
      emitView(onEmit);
    },
    dispose,
  };
}

/**
 * Instantiate a `moonwater-stream-v1` WASM session with pre-allocated reusable
 * linear-memory scratch buffers, or return `null` if the module only exports
 * batch `moonwater-abi-v1` / `moonwater-abi-v2`.
 */
export async function tryCreateMoonwaterStreamSession(
  moduleInput: MoonwaterModuleInput,
  options: CreateStreamSessionOptions = {},
): Promise<MoonwaterStreamSession | null> {
  const config = options.config ?? {};
  if (!isPlainObject(config)) {
    throw new MoonwaterWasmError({
      kind: 'config',
      status: 3,
      message: 'Tool `config` must be a plain JSON object.',
    });
  }
  const { compiled } = await compileMoonwaterModule(moduleInput);
  const instance = await instantiateZeroImportModule(compiled);
  const exports = instance.exports;
  if (!hasStreamingExports(exports)) {
    return null;
  }
  const profile = resolveBrowserExecutionProfile();
  const resolvedMeta: StreamExecutionMeta = {
    maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
    ...options.meta,
  };
  return initStreamSession(
    exports,
    config,
    resolvedMeta,
    options.chunkCapacityBytes ?? profile.chunkBytes,
  );
}

/**
 * Instantiate a `moonwater-stream-v1` WASM session with reusable scratch buffers.
 * Throws `MoonwaterWasmError` (`kind: 'preparation'`) if the module does not export
 * `moonwater-stream-v1`.
 */
export async function createMoonwaterStreamSession(
  moduleInput: MoonwaterModuleInput,
  options: CreateStreamSessionOptions = {},
): Promise<MoonwaterStreamSession> {
  const session = await tryCreateMoonwaterStreamSession(moduleInput, options);
  if (!session) {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: 'Module does not export moonwater-stream-v1 streaming entry points.',
    });
  }
  return session;
}

function resolveDecompressPortSet(
  decompress: ReceiptDecompressCodec | undefined,
  portNames: string[],
): { ports: Set<string>; normalized: ReceiptDecompressCodec } {
  if (decompress === undefined || decompress === null) {
    return { ports: new Set(), normalized: null };
  }
  if (decompress === 'gzip') {
    return { ports: new Set(portNames), normalized: 'gzip' };
  }
  if (isPlainObject(decompress)) {
    const keys = Object.keys(decompress).sort();
    if (keys.length === 0) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: 'Option `decompress` port map must be non-empty (pass `null` or omit when no ports are decompressed).',
      });
    }
    const allowed = new Set(portNames);
    const ports = new Set<string>();
    const normalized: Record<string, 'gzip'> = {};
    for (const port of keys) {
      if (!allowed.has(port)) {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: `Option \`decompress\` references unknown input port "${port}" (expected one of [${portNames.join(', ')}]).`,
        });
      }
      const codec = decompress[port];
      if (codec !== 'gzip') {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: `Unsupported decompress codec "${String(codec)}" for port "${port}" (expected "gzip").`,
        });
      }
      ports.add(port);
      normalized[port] = 'gzip';
    }
    return { ports, normalized };
  }
  throw new MoonwaterWasmError({
    kind: 'config',
    status: 3,
    message: 'Option `decompress` must be `"gzip"`, a port-to-`"gzip"` map, or `null`.',
  });
}

export async function compileStreamingGzipModule(
  moduleInput: MoonwaterModuleInput,
): Promise<WebAssembly.Module> {
  const { compiled } = await compileMoonwaterModule(moduleInput);
  const probe = await instantiateZeroImportModule(compiled);
  if (!hasStreamingExports(probe.exports)) {
    throw new MoonwaterWasmError({
      kind: 'preparation',
      message: 'Option `gzipDecompressModule` must export moonwater-stream-v1 (use moonwater.gzip-decompress).',
    });
  }
  return compiled;
}

async function decompressSourceToBytes(
  gzCompiled: WebAssembly.Module,
  source: StreamInputSource,
  meta: StreamExecutionMeta,
  chunkBytes: number,
): Promise<{ decompressed: Uint8Array<ArrayBuffer>; rawDigest: ReceiptDigest }> {
  const gzInstance = await instantiateZeroImportModule(gzCompiled);
  const gzExports = gzInstance.exports as MoonwaterStreamExports;
  const isBlob = !(source instanceof Uint8Array);
  const totalBytes = isBlob ? source.size : source.byteLength;
  const initialChunkCap = totalBytes > 0 ? Math.min(chunkBytes, totalBytes) : 0;
  const gzSession = initStreamSession(gzExports, {}, meta, initialChunkCap, ['compressed']);
  const rawHasher = new IncrementalSha256();
  const outChunks: Uint8Array<ArrayBuffer>[] = [];
  let outTotal = 0;

  const collect = (view: Uint8Array) => {
    if (view.byteLength === 0) return;
    const owned = new Uint8Array(view);
    outChunks.push(owned);
    outTotal += owned.byteLength;
  };

  try {
    for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
      const end = Math.min(totalBytes, offset + chunkBytes);
      const chunk = isBlob
        ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
        : source.subarray(offset, end);
      rawHasher.update(chunk);
      gzSession.push('compressed', chunk, collect);
    }
    gzSession.endPort('compressed', collect);
    gzSession.finish(collect);
  } finally {
    gzSession.dispose();
  }

  return {
    decompressed: concatChunks(outChunks, outTotal),
    rawDigest: {
      bytes: rawHasher.totalBytes(),
      sha256: rawHasher.digestHex(),
    },
  };
}

function isSourceArray(value: StreamPortInput): value is readonly StreamInputSource[] {
  return Array.isArray(value);
}

function assertSingleSource(port: string, value: StreamPortInput): StreamInputSource {
  if (isSourceArray(value)) {
    throw new MoonwaterWasmError({
      kind: 'config',
      status: 3,
      message: `Non-variadic input port "${port}" expects a single input source, not an array.`,
    });
  }
  return value;
}

/**
 * Execute a Moonwater WASM microtool in browser or Node 22+.
 *
 * Automatically uses `moonwater-stream-v1` or `moonwater-stream-v2` (variadic)
 * when exported (streaming `Blob.slice()` / `Uint8Array.subarray()` with O(1) RAM
 * incremental SHA-256), or falls back cleanly to `moonwater-abi-v1` / `moonwater-abi-v2`
 * for non-streaming modules.
 *
 * When `gzipDecompressModule` and `decompress` are provided, selected ports are
 * decompressed in lockstep O(1) RAM via `moonwater.gzip-decompress` while hashing
 * the raw pre-decompression input bytes for ADR-0008 receipts.
 */
export async function runMoonwaterTool(
  options: RunMoonwaterToolOptions,
): Promise<RunMoonwaterToolResult> {
  const outputSink = options.outputSink;
  let sinkFinalized = false;
  const abortSinkSafely = async (reason: unknown) => {
    if (!outputSink || sinkFinalized) return;
    sinkFinalized = true;
    try {
      await outputSink.abort?.(reason);
    } catch {
      // Preserve the original failure reason.
    }
  };

  try {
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

    // 1. Streaming path (`moonwater-stream-v1` or `moonwater-stream-v2`)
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

      const portSpecs = readStreamPortSpecs(exports);
      const portOrder = portSpecs.map((spec) => spec.name);
      const streamInputs: Record<string, StreamPortInput> = {};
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

      const { ports: decompressPortSet, normalized: normalizedDecompress } =
        resolveDecompressPortSet(options.decompress, portOrder);
      const gzCompiled =
        options.gzipDecompressModule !== undefined && decompressPortSet.size > 0
          ? await compileStreamingGzipModule(options.gzipDecompressModule)
          : null;

      const resolvedMeta: StreamExecutionMeta = {
        maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
        ...options.meta,
      };

      const outputHasher = new IncrementalSha256();
      const outputChunks: Uint8Array<ArrayBuffer>[] = [];
      const pendingSinkChunks: Uint8Array<ArrayBuffer>[] = [];
      let outputTotalBytes = 0;

      const previewChunks: Uint8Array<ArrayBuffer>[] = [];
      let previewCollectedBytes = 0;

      const onEmit = (view: Uint8Array) => {
        if (view.byteLength === 0) return;
        outputHasher.update(view);
        const owned = new Uint8Array(view);
        if (outputSink) {
          pendingSinkChunks.push(owned);
        } else {
          outputChunks.push(owned);
        }
        outputTotalBytes += owned.byteLength;
        if (previewCollectedBytes < previewLimitBytes) {
          const remaining = previewLimitBytes - previewCollectedBytes;
          const take = owned.byteLength <= remaining ? owned : owned.slice(0, remaining);
          previewChunks.push(take);
          previewCollectedBytes += take.byteLength;
        }
      };

      const flushPendingToSink = async () => {
        if (!outputSink || pendingSinkChunks.length === 0) return;
        const batch = pendingSinkChunks.splice(0, pendingSinkChunks.length);
        for (const chunk of batch) {
          await outputSink.write(chunk);
        }
      };

      let maxInputSize = 0;
      for (const spec of portSpecs) {
        const raw = streamInputs[spec.name];
        const items = isSourceArray(raw) ? raw : [raw];
        for (const source of items) {
          const len = source instanceof Uint8Array ? source.byteLength : source.size;
          if (len > maxInputSize) maxInputSize = len;
        }
      }
      const initialChunkCap = maxInputSize > 0 ? Math.min(chunkBytes, maxInputSize) : 0;

      const session = initStreamSession(
        exports,
        config,
        resolvedMeta,
        initialChunkCap,
        portOrder,
        portSpecs,
      );

      const streamSingleItem = async (
        port: string,
        source: StreamInputSource,
        shouldDecompress: boolean,
        itemIndex?: number,
        itemCount?: number,
      ): Promise<ReceiptDigest> => {
        const isBlob = !(source instanceof Uint8Array);
        const totalBytes = isBlob ? source.size : source.byteLength;
        const itemHasher = new IncrementalSha256();
        const progressExtra =
          itemIndex !== undefined && itemCount !== undefined ? { itemIndex, itemCount } : {};

        if (shouldDecompress && gzCompiled !== null) {
          const gzInstance = await instantiateZeroImportModule(gzCompiled);
          const gzExports = gzInstance.exports as MoonwaterStreamExports;
          const gzChunkCap = totalBytes > 0 ? Math.min(chunkBytes, totalBytes) : 0;
          const gzSession = initStreamSession(gzExports, {}, resolvedMeta, gzChunkCap, ['compressed']);
          const forwardDecompressed = (decompressedView: Uint8Array) => {
            if (decompressedView.byteLength === 0) return;
            session.push(port, decompressedView, onEmit);
          };
          try {
            if (totalBytes === 0) {
              options.onProgress?.({ port, bytesProcessed: 0, totalBytes: 0, chunkBytes, ...progressExtra });
            } else {
              for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
                const end = Math.min(totalBytes, offset + chunkBytes);
                const chunk = isBlob
                  ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
                  : source.subarray(offset, end);
                itemHasher.update(chunk);
                gzSession.push('compressed', chunk, forwardDecompressed);
                await flushPendingToSink();
                options.onProgress?.({ port, bytesProcessed: end, totalBytes, chunkBytes, ...progressExtra });
              }
            }
            gzSession.endPort('compressed', forwardDecompressed);
            await flushPendingToSink();
            gzSession.finish(forwardDecompressed);
            await flushPendingToSink();
          } finally {
            gzSession.dispose();
          }
        } else if (totalBytes === 0) {
          options.onProgress?.({ port, bytesProcessed: 0, totalBytes: 0, chunkBytes, ...progressExtra });
        } else {
          for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
            const end = Math.min(totalBytes, offset + chunkBytes);
            const chunk = isBlob
              ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
              : source.subarray(offset, end);
            itemHasher.update(chunk);
            session.push(port, chunk, onEmit);
            await flushPendingToSink();
            options.onProgress?.({ port, bytesProcessed: end, totalBytes, chunkBytes, ...progressExtra });
          }
        }

        return {
          bytes: itemHasher.totalBytes(),
          sha256: itemHasher.digestHex(),
        };
      };

      const inputDigests: Record<string, ReceiptDigest> = {};
      try {
        for (const spec of portSpecs) {
          const port = spec.name;
          const raw = streamInputs[port];
          const shouldDecompress = gzCompiled !== null && decompressPortSet.has(port);

          if (spec.variadic) {
            if (!session.endItem) {
              throw new MoonwaterWasmError({
                kind: 'preparation',
                message: `Variadic port "${port}" requires moonwater-stream-v2 mw_stream_end_item export.`,
              });
            }
            const items = isSourceArray(raw) ? raw : [raw];
            const itemDigests: ReceiptDigest[] = [];
            for (let idx = 0; idx < items.length; idx += 1) {
              const digest = await streamSingleItem(port, items[idx], shouldDecompress, idx, items.length);
              session.endItem(port, onEmit);
              await flushPendingToSink();
              itemDigests.push(digest);
            }
            session.endPort(port, onEmit);
            await flushPendingToSink();
            inputDigests[port] = variadicPortDigest(itemDigests);
          } else {
            const source = assertSingleSource(port, raw);
            const digest = await streamSingleItem(port, source, shouldDecompress);
            session.endPort(port, onEmit);
            await flushPendingToSink();
            inputDigests[port] = digest;
          }
        }

        session.finish(onEmit);
        await flushPendingToSink();
      } finally {
        session.dispose();
      }

      if (outputSink) {
        sinkFinalized = true;
        await outputSink.finish?.();
      }

      const outputBlob = outputSink
        ? new Blob([], { type: 'application/octet-stream' })
        : new Blob(outputChunks, { type: 'application/octet-stream' });
      const outputBytes = outputSink
        ? undefined
        : outputTotalBytes <= inlineOutputLimitBytes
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
            decompress: normalizedDecompress,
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
        ...(outputSink !== undefined ? { outputStreamedToSink: true } : {}),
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

    const profile = resolveBrowserExecutionProfile();
    const fallbackChunkBytes = options.chunkBytes ?? profile.chunkBytes;
    const fallbackMeta: StreamExecutionMeta = {
      maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
      ...options.meta,
    };

    let payloadBytes: Uint8Array<ArrayBuffer>;
    const inputDigests: Record<string, ReceiptDigest> = {};
    let normalizedDecompress: ReceiptDecompressCodec = null;

    if (abiVersion === 1) {
      let portName: string;
      let source: StreamInputSource;
      if (options.input !== undefined) {
        portName = 'input';
        source = assertSingleSource(portName, options.input);
      } else {
        const entries = Object.entries(options.inputs!);
        if (entries.length !== 1) {
          throw new MoonwaterWasmError({
            kind: 'config',
            status: 3,
            message: `Single-input moonwater-abi-v1 module expects exactly 1 input port; received ${entries.length}.`,
          });
        }
        portName = entries[0][0];
        source = assertSingleSource(portName, entries[0][1]);
      }
      const resolved = resolveDecompressPortSet(options.decompress, [portName]);
      normalizedDecompress = resolved.normalized;
      if (options.gzipDecompressModule !== undefined && resolved.ports.has(portName)) {
        const gzCompiled = await compileStreamingGzipModule(options.gzipDecompressModule);
        const { decompressed, rawDigest } = await decompressSourceToBytes(
          gzCompiled,
          source,
          fallbackMeta,
          fallbackChunkBytes,
        );
        payloadBytes = decompressed;
        inputDigests[portName] = rawDigest;
      } else {
        payloadBytes = await materializeSource(source);
        inputDigests[portName] = {
          bytes: payloadBytes.byteLength,
          sha256: sha256Hex(payloadBytes),
        };
      }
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
      const resolved = resolveDecompressPortSet(options.decompress, portNames);
      normalizedDecompress = resolved.normalized;
      const gzCompiled =
        options.gzipDecompressModule !== undefined && resolved.ports.size > 0
          ? await compileStreamingGzipModule(options.gzipDecompressModule)
          : null;
      const materialized: Record<string, Uint8Array<ArrayBuffer>> = {};
      for (const portName of portNames) {
        const source = assertSingleSource(portName, options.inputs[portName]);
        if (gzCompiled !== null && resolved.ports.has(portName)) {
          const { decompressed, rawDigest } = await decompressSourceToBytes(
            gzCompiled,
            source,
            fallbackMeta,
            fallbackChunkBytes,
          );
          materialized[portName] = decompressed;
          inputDigests[portName] = rawDigest;
        } else {
          const bytes = await materializeSource(source);
          materialized[portName] = bytes;
          inputDigests[portName] = {
            bytes: bytes.byteLength,
            sha256: sha256Hex(bytes),
          };
        }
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
    const previewSlice =
      outputSlice.byteLength <= previewLimitBytes ? outputSlice : outputSlice.subarray(0, previewLimitBytes);
    const outputTextPreview = decodeTextPreview(previewSlice);

    if (outputSink) {
      if (outputSlice.byteLength > 0) {
        await outputSink.write(outputSlice);
      }
      sinkFinalized = true;
      await outputSink.finish?.();
    }

    const outputBlob = outputSink
      ? new Blob([], { type: 'application/octet-stream' })
      : new Blob([outputSlice], { type: 'application/octet-stream' });
    const outputBytes = outputSink
      ? undefined
      : outputSlice.byteLength <= inlineOutputLimitBytes
        ? outputSlice
        : undefined;

    const receiptJson = options.tool
      ? buildToolReceipt({
          tool: options.tool,
          config,
          decompress: normalizedDecompress,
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
      ...(outputSink !== undefined ? { outputStreamedToSink: true } : {}),
      ...(receiptJson !== undefined ? { receiptJson } : {}),
    };
  } catch (error) {
    await abortSinkSafely(error);
    throw error;
  }
}

/**
 * Zero-dependency `.fai`-indexed GRCh38 runner for `moonwater.vcf-normalize`
 * and `moonwater.bed-nuc` in browsers and Node 22+.
 *
 * Uses `Blob.slice()` via `sliceFastaBlob` together with `moonwater-stream-v1`
 * WASM sessions (zero host imports) so multi-gigabyte FASTA references such as
 * GRCh38 (~3.1 GiB) execute in `O(single contig)` / `O(window)` RAM while
 * producing 100% byte-for-byte identical output and fail-closed guardrails to
 * whole-reference `runMoonwaterTool`.
 *
 * License: MIT OR Apache-2.0
 */

import {
  DEFAULT_PREVIEW_LIMIT_BYTES,
  MoonwaterWasmError,
  createMoonwaterStreamSession,
  type MoonwaterModuleInput,
  type MoonwaterStreamSession,
  type StreamExecutionMeta,
} from './abi.js';
import {
  MAX_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
  resolveBrowserExecutionProfile,
} from './environment.js';
import {
  parseFaiIndex,
  sliceFastaBlob,
  type FaiEntry,
  type FaiIndex,
} from './indexing.js';
import type { ReceiptDigest } from './receipt.js';
import { IncrementalSha256 } from './sha256.js';

/** Default upper bound for a single sliced FASTA contig (512 MiB; GRCh38 chr1 is ~249 MiB). */
export const DEFAULT_MAX_CONTIG_BYTES = 512 * 1024 * 1024;
const DEFAULT_MAX_LINE_BYTES = 1024 * 1024;
const MAGIC_PREFIX_LEN = 6;

const TEXT_ENCODER = new TextEncoder();
const ASCII_DECODER = new TextDecoder('utf-8', { fatal: false });

export type IndexedRefInputSource = Blob | Uint8Array;

/**
 * Structurally compatible streaming output sink interface so callers can pipe
 * normalized VCF or BED-nuc output directly to disk / OPFS / `WritableStream`
 * without accumulating output chunks in RAM.
 */
export interface IndexedRefOutputSink {
  write(chunk: Uint8Array): void | Promise<void>;
  finish?(): void | Promise<void>;
  abort?(reason?: unknown): void | Promise<void>;
}

export type IndexedRefProgressEvent = {
  port: 'reference' | 'variants' | 'intervals';
  chrom?: string;
  bytesProcessed: number;
  totalBytes: number;
  contigsProcessed: number;
  bytesReadFromReference: number;
};

export type RunIndexedVcfNormalizeOptions = {
  module: MoonwaterModuleInput;
  referenceFasta: IndexedRefInputSource;
  referenceFai: string | Uint8Array | FaiIndex;
  variants: IndexedRefInputSource;
  config?: Record<string, unknown>;
  meta?: StreamExecutionMeta;
  chunkBytes?: number;
  maxContigBytes?: number;
  inlineOutputLimitBytes?: number;
  previewLimitBytes?: number;
  outputSink?: IndexedRefOutputSink;
  onProgress?: (event: IndexedRefProgressEvent) => void;
};

export type RunIndexedVcfNormalizeResult = {
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputBlob?: Blob;
  outputTextPreview: string;
  outputDigest: ReceiptDigest;
  variantsDigest: ReceiptDigest;
  contigsProcessed: number;
  bytesReadFromReference: number;
  streamedToSink: boolean;
};

export type RunIndexedBedNucOptions = {
  module: MoonwaterModuleInput;
  referenceFasta: IndexedRefInputSource;
  referenceFai: string | Uint8Array | FaiIndex;
  intervals: IndexedRefInputSource;
  config?: Record<string, unknown>;
  meta?: StreamExecutionMeta;
  chunkBytes?: number;
  maxContigBytes?: number;
  inlineOutputLimitBytes?: number;
  previewLimitBytes?: number;
  outputSink?: IndexedRefOutputSink;
  onProgress?: (event: IndexedRefProgressEvent) => void;
};

export type RunIndexedBedNucResult = {
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputBlob?: Blob;
  outputTextPreview: string;
  outputDigest: ReceiptDigest;
  intervalsDigest: ReceiptDigest;
  contigsProcessed: number;
  bytesReadFromReference: number;
  streamedToSink: boolean;
};

/**
 * Deterministic canonical contig normalization matching Moonwater's Rust
 * `normalize_chrom` rule (`chr1` -> `1`, `chrX` -> `x`, `chrM`/`MT`/`M` -> `m`).
 */
export function normalizeChrom(chrom: string): string {
  let lower = '';
  for (let i = 0; i < chrom.length; i += 1) {
    const code = chrom.charCodeAt(i);
    lower += code >= 65 && code <= 90 ? String.fromCharCode(code + 32) : chrom[i];
  }
  const stripped = lower.length > 3 && lower.startsWith('chr') ? lower.slice(3) : lower;
  return stripped === 'mt' ? 'm' : stripped;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function looksCompressed(prefix: Uint8Array): boolean {
  if (prefix.byteLength >= 2 && prefix[0] === 0x1f && prefix[1] === 0x8b) return true; // gzip
  if (prefix.byteLength >= 3 && prefix[0] === 0x42 && prefix[1] === 0x5a && prefix[2] === 0x68) return true; // bzip2
  if (
    prefix.byteLength >= 4
    && prefix[0] === 0x28
    && prefix[1] === 0xb5
    && prefix[2] === 0x2f
    && prefix[3] === 0xfd
  ) {
    return true; // zstd
  }
  if (
    prefix.byteLength >= 6
    && prefix[0] === 0xfd
    && prefix[1] === 0x37
    && prefix[2] === 0x7a
    && prefix[3] === 0x58
    && prefix[4] === 0x5a
    && prefix[5] === 0x00
  ) {
    return true; // xz
  }
  return false;
}

function toBlob(source: IndexedRefInputSource): Blob {
  if (source instanceof Uint8Array) {
    const owned = new Uint8Array(source.byteLength);
    owned.set(source);
    return new Blob([owned]);
  }
  return source;
}

function resolveFai(input: string | Uint8Array | FaiIndex): FaiIndex {
  if (typeof input === 'string' || input instanceof Uint8Array) {
    return parseFaiIndex(input);
  }
  return input;
}

function buildRefNormToMinChrom(fai: FaiIndex): Map<string, string> {
  const map = new Map<string, string>();
  for (const entry of fai.entries) {
    const norm = normalizeChrom(entry.name);
    const existing = map.get(norm);
    if (existing === undefined || entry.name < existing) {
      map.set(norm, entry.name);
    }
  }
  return map;
}

function resolveChunkBytes(requested?: number): number {
  if (requested === undefined) {
    return resolveBrowserExecutionProfile().chunkBytes;
  }
  if (!Number.isSafeInteger(requested) || requested <= 0) {
    throw new MoonwaterWasmError({
      kind: 'config',
      status: 3,
      message: 'Streaming `chunkBytes` must be a positive safe integer.',
    });
  }
  if (requested > MAX_STREAM_CHUNK_BYTES) {
    throw new MoonwaterWasmError({
      kind: 'limit',
      status: 4,
      message: `Streaming chunkBytes (${requested}) exceeds the ${MAX_STREAM_CHUNK_BYTES}-byte safe ceiling.`,
    });
  }
  return requested;
}

function resolveMaxContigBytes(requested?: number): number {
  if (requested === undefined) return DEFAULT_MAX_CONTIG_BYTES;
  if (!Number.isSafeInteger(requested) || requested <= 0) {
    throw new MoonwaterWasmError({
      kind: 'config',
      status: 3,
      message: 'Option `maxContigBytes` must be a positive safe integer.',
    });
  }
  return requested;
}

function resolveMaxLineBytes(meta?: StreamExecutionMeta): number {
  const raw = meta?.maxLineBytes;
  if (typeof raw === 'number' && Number.isSafeInteger(raw) && raw > 0) {
    return raw;
  }
  return DEFAULT_MAX_LINE_BYTES;
}

async function compileZeroImportModule(moduleInput: MoonwaterModuleInput): Promise<WebAssembly.Module> {
  let compiled: WebAssembly.Module;
  if (moduleInput instanceof WebAssembly.Module) {
    compiled = moduleInput;
  } else {
    const owned = new Uint8Array(moduleInput instanceof Uint8Array ? moduleInput.byteLength : moduleInput.byteLength);
    owned.set(moduleInput instanceof Uint8Array ? moduleInput : new Uint8Array(moduleInput));
    try {
      compiled = await WebAssembly.compile(owned);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      throw new MoonwaterWasmError({
        kind: 'preparation',
        message: `Failed to compile WebAssembly module: ${detail}`,
      });
    }
  }
  const imports = WebAssembly.Module.imports(compiled);
  if (imports.length > 0) {
    throw new MoonwaterWasmError({
      kind: 'host_imports_forbidden',
      message: `Moonwater WASM modules must declare zero host imports; found ${imports.length}.`,
    });
  }
  return compiled;
}

function concatUint8Arrays(chunks: Uint8Array[], totalBytes: number): Uint8Array<ArrayBuffer> {
  if (totalBytes === 0 || chunks.length === 0) return new Uint8Array(0);
  const out = new Uint8Array(totalBytes);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

function stripTrailingCr(line: Uint8Array): Uint8Array {
  if (line.byteLength > 0 && line[line.byteLength - 1] === 0x0d) {
    return line.subarray(0, line.byteLength - 1);
  }
  return line;
}

function appendNewline(line: Uint8Array): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(line.byteLength + 1);
  out.set(line, 0);
  out[line.byteLength] = 0x0a;
  return out;
}

async function readSourceChunk(
  source: IndexedRefInputSource,
  offset: number,
  end: number,
): Promise<Uint8Array> {
  if (source instanceof Uint8Array) {
    return source.subarray(offset, end);
  }
  return new Uint8Array(await source.slice(offset, end).arrayBuffer());
}

function sourceByteLength(source: IndexedRefInputSource): number {
  return source instanceof Uint8Array ? source.byteLength : source.size;
}

async function sliceContigSpan(
  fastaBlob: Blob,
  fai: FaiIndex,
  entry: FaiEntry,
  end0: number,
  maxContigBytes: number,
): Promise<{ sequence: Uint8Array; bytesReadFromBlob: number }> {
  if (end0 > maxContigBytes) {
    throw new MoonwaterWasmError({
      kind: 'limit_exceeded',
      status: 4,
      message: `Contig \`${entry.name}\` slice (${end0} bytes) exceeds maxContigBytes (${maxContigBytes}).`,
    });
  }
  if (end0 === 0) {
    return { sequence: new Uint8Array(0), bytesReadFromBlob: 0 };
  }
  // Explicit 1-based inclusive range `1-end0` avoids ambiguity if `entry.name` contains `:`.
  const sliced = await sliceFastaBlob(fastaBlob, fai, `${entry.name}:1-${end0}`);
  return { sequence: sliced.sequence, bytesReadFromBlob: sliced.bytesReadFromBlob };
}

class OutputAccumulator {
  private readonly sink: IndexedRefOutputSink | undefined;
  private readonly inlineOutputLimitBytes: number;
  private readonly previewLimitBytes: number;
  private readonly hasher = new IncrementalSha256();
  private readonly chunks: Uint8Array<ArrayBuffer>[] = [];
  private readonly previewChunks: Uint8Array<ArrayBuffer>[] = [];
  private totalBytes = 0;
  private previewCollectedBytes = 0;
  private finished = false;
  private aborted = false;

  constructor(
    sink: IndexedRefOutputSink | undefined,
    inlineOutputLimitBytes: number,
    previewLimitBytes: number,
  ) {
    this.sink = sink;
    this.inlineOutputLimitBytes = inlineOutputLimitBytes;
    this.previewLimitBytes = previewLimitBytes;
  }

  async write(chunk: Uint8Array): Promise<void> {
    if (chunk.byteLength === 0) return;
    this.hasher.update(chunk);
    this.totalBytes += chunk.byteLength;

    if (this.previewCollectedBytes < this.previewLimitBytes) {
      const remaining = this.previewLimitBytes - this.previewCollectedBytes;
      const takeLen = Math.min(remaining, chunk.byteLength);
      const previewCopy = new Uint8Array(takeLen);
      previewCopy.set(chunk.subarray(0, takeLen));
      this.previewChunks.push(previewCopy);
      this.previewCollectedBytes += takeLen;
    }

    if (this.sink) {
      await this.sink.write(chunk);
    } else {
      const owned = new Uint8Array(chunk.byteLength);
      owned.set(chunk);
      this.chunks.push(owned);
    }
  }

  async finish(): Promise<{
    outputBytes?: Uint8Array<ArrayBuffer>;
    outputBlob?: Blob;
    outputTextPreview: string;
    outputDigest: ReceiptDigest;
    streamedToSink: boolean;
  }> {
    if (!this.finished && !this.aborted && this.sink?.finish) {
      await this.sink.finish();
    }
    this.finished = true;

    const outputDigest: ReceiptDigest = {
      bytes: this.hasher.totalBytes(),
      sha256: this.hasher.digestHex(),
    };
    const outputTextPreview = ASCII_DECODER.decode(
      concatUint8Arrays(this.previewChunks, this.previewCollectedBytes),
    );

    if (this.sink) {
      return {
        outputTextPreview,
        outputDigest,
        streamedToSink: true,
      };
    }

    const outputBlob = new Blob(this.chunks, { type: 'application/octet-stream' });
    const outputBytes =
      this.totalBytes <= this.inlineOutputLimitBytes
        ? concatUint8Arrays(this.chunks, this.totalBytes)
        : undefined;
    return {
      outputBytes,
      outputBlob,
      outputTextPreview,
      outputDigest,
      streamedToSink: false,
    };
  }

  async abort(reason: unknown): Promise<void> {
    if (this.finished || this.aborted) return;
    this.aborted = true;
    if (this.sink?.abort) {
      try {
        await this.sink.abort(reason);
      } catch {
        // Preserve the original failure.
      }
    }
  }
}

function validateVcfNormalizeConfig(
  rawConfig: Record<string, unknown> | undefined,
): { config: Record<string, unknown>; chromMismatchPolicy: 'reject' | 'ignore' } {
  const config: Record<string, unknown> =
    rawConfig === undefined
      ? { refMismatchPolicy: 'reject', chromMismatchPolicy: 'reject' }
      : rawConfig;
  if (!isPlainObject(config)) {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      status: 3,
      message: 'Tool `config` must be a plain JSON object.',
    });
  }
  for (const key of Object.keys(config)) {
    if (key !== 'refMismatchPolicy' && key !== 'chromMismatchPolicy') {
      throw new MoonwaterWasmError({
        kind: 'invalid_config',
        status: 3,
        message: `invalid config: unknown config key \`${key}\``,
      });
    }
  }
  const refPolicy = config.refMismatchPolicy;
  if (refPolicy !== 'reject' && refPolicy !== 'skip') {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      status: 3,
      message:
        refPolicy === undefined
          ? 'invalid config: missing required key `refMismatchPolicy`'
          : `invalid config: invalid refMismatchPolicy \`${String(refPolicy)}\` (expected \`reject\` or \`skip\`)`,
    });
  }
  const chromPolicy = config.chromMismatchPolicy;
  if (chromPolicy !== 'reject' && chromPolicy !== 'ignore') {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      status: 3,
      message:
        chromPolicy === undefined
          ? 'invalid config: missing required key `chromMismatchPolicy`'
          : `invalid config: invalid chromMismatchPolicy \`${String(chromPolicy)}\` (expected \`reject\` or \`ignore\`)`,
    });
  }
  return { config, chromMismatchPolicy: chromPolicy };
}

function validateBedNucConfig(
  rawConfig: Record<string, unknown> | undefined,
): { config: Record<string, unknown>; chromMismatchPolicy: 'reject' | 'ignore' } {
  const config: Record<string, unknown> = rawConfig === undefined ? {} : rawConfig;
  if (!isPlainObject(config)) {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      status: 3,
      message: 'Tool `config` must be a plain JSON object.',
    });
  }
  for (const key of Object.keys(config)) {
    if (key !== 'gcDenominator' && key !== 'chromMismatchPolicy') {
      throw new MoonwaterWasmError({
        kind: 'invalid_config',
        status: 3,
        message: `invalid config: unknown config key \`${key}\``,
      });
    }
  }
  if (
    config.gcDenominator !== undefined
    && config.gcDenominator !== 'total'
    && config.gcDenominator !== 'acgt'
  ) {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      status: 3,
      message: `invalid config: invalid gcDenominator \`${String(config.gcDenominator)}\` (expected \`total\` or \`acgt\`)`,
    });
  }
  if (
    config.chromMismatchPolicy !== undefined
    && config.chromMismatchPolicy !== 'reject'
    && config.chromMismatchPolicy !== 'ignore'
  ) {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      status: 3,
      message: `invalid config: invalid chromMismatchPolicy \`${String(config.chromMismatchPolicy)}\` (expected \`reject\` or \`ignore\`)`,
    });
  }
  const chromMismatchPolicy = config.chromMismatchPolicy === 'ignore' ? 'ignore' : 'reject';
  return { config, chromMismatchPolicy };
}

function adjustWasmErrorOffsets(
  error: unknown,
  lineOffset: number,
  recordOffset: number,
): unknown {
  if (!(error instanceof MoonwaterWasmError)) return error;
  if (lineOffset === 0 && recordOffset === 0) return error;
  const adjustedLine = error.line !== undefined ? error.line + lineOffset : undefined;
  const adjustedRecord = error.record !== undefined ? error.record + recordOffset : undefined;
  return new MoonwaterWasmError({
    kind: error.kind,
    status: error.status,
    message: error.message,
    line: adjustedLine,
    record: adjustedRecord,
  });
}

async function pushSingleContigReference(
  session: MoonwaterStreamSession,
  chrom: string,
  sequence: Uint8Array,
  chunkBytes: number,
): Promise<void> {
  session.push('reference', TEXT_ENCODER.encode(`>${chrom}\n`));
  for (let off = 0; off < sequence.byteLength; off += chunkBytes) {
    const end = Math.min(sequence.byteLength, off + chunkBytes);
    session.push('reference', sequence.subarray(off, end));
  }
  session.push('reference', new Uint8Array([0x0a]));
  session.endPort('reference');
}

async function runHeaderCheckVcfSession(
  compiled: WebAssembly.Module,
  sentinelChrom: string,
  headerBytes: Uint8Array,
  config: Record<string, unknown>,
  meta: StreamExecutionMeta | undefined,
  chunkBytes: number,
): Promise<Uint8Array<ArrayBuffer>> {
  const session = await createMoonwaterStreamSession(compiled, {
    config,
    meta,
    chunkCapacityBytes: Math.min(chunkBytes, Math.max(64, headerBytes.byteLength)),
  });
  const outChunks: Uint8Array[] = [];
  let totalOut = 0;
  const collect = (view: Uint8Array) => {
    if (view.byteLength === 0) return;
    const owned = new Uint8Array(view.byteLength);
    owned.set(view);
    outChunks.push(owned);
    totalOut += owned.byteLength;
  };
  try {
    session.push('reference', TEXT_ENCODER.encode(`>${sentinelChrom}\nA\n`));
    session.endPort('reference');
    for (let off = 0; off < headerBytes.byteLength; off += chunkBytes) {
      const end = Math.min(headerBytes.byteLength, off + chunkBytes);
      session.push('variants', headerBytes.subarray(off, end), collect);
    }
    session.endPort('variants', collect);
    session.finish(collect);
  } finally {
    session.dispose();
  }
  return concatUint8Arrays(outChunks, totalOut);
}

/**
 * Run `moonwater.vcf-normalize` (`moonwater-stream-v1`) against a `.fai`-indexed
 * FASTA reference (`File`/`Blob` or `Uint8Array`) in `O(single contig)` RAM.
 *
 * Groups contiguous VCF records by `CHROM`, slices ONLY that contig from
 * `referenceFasta` via `Blob.slice()`, streams the contig and its variants
 * through a zero-import WASM session, emits the VCF header once and normalized
 * records incrementally to `outputSink` (or collects `outputBlob`), and drops
 * each contig slice before moving to the next contig.
 */
export async function runIndexedVcfNormalize(
  options: RunIndexedVcfNormalizeOptions,
): Promise<RunIndexedVcfNormalizeResult> {
  const { config, chromMismatchPolicy } = validateVcfNormalizeConfig(options.config);
  const chunkBytes = resolveChunkBytes(options.chunkBytes);
  const maxContigBytes = resolveMaxContigBytes(options.maxContigBytes);
  const maxLineBytes = resolveMaxLineBytes(options.meta);
  const inlineOutputLimitBytes =
    options.inlineOutputLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.inlineOutputLimitBytes))
      : STREAM_INLINE_OUTPUT_LIMIT_BYTES;
  const previewLimitBytes =
    options.previewLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.previewLimitBytes))
      : DEFAULT_PREVIEW_LIMIT_BYTES;

  const fai = resolveFai(options.referenceFai);
  if (fai.entries.length === 0) {
    throw new MoonwaterWasmError({
      kind: 'empty_reference',
      status: 2,
      message: 'port `reference`: FASTA reference contains no contigs',
    });
  }
  const refNormToMinChrom =
    chromMismatchPolicy === 'reject' ? buildRefNormToMinChrom(fai) : null;
  const fastaBlob = toBlob(options.referenceFasta);
  const compiled = await compileZeroImportModule(options.module);

  const output = new OutputAccumulator(
    options.outputSink,
    inlineOutputLimitBytes,
    previewLimitBytes,
  );
  const variantsHasher = new IncrementalSha256();
  const variantsTotalBytes = sourceByteLength(options.variants);

  let contigsProcessed = 0;
  let bytesReadFromReference = 0;

  let headerValidated = false;
  let seenFileFormat = false;
  const rawHeaderChunks: Uint8Array[] = [];
  let rawHeaderBytesTotal = 0;
  let validatedHeaderBytes: Uint8Array<ArrayBuffer> = new Uint8Array(0);
  let headerEmitted = false;
  let headerLineCount = 0;

  let matchedExact = false;
  let totalDataLinesRead = 0;
  let totalRecordsRead = 0;

  let activeChrom: string | null = null;
  let activeSession: MoonwaterStreamSession | null = null;
  let activeHeaderStripRemaining = 0;
  let activeSessionStartDataLines = 0;
  let activeSessionStartRecords = 0;
  let pendingBatchChunks: Uint8Array[] = [];
  let pendingBatchBytes = 0;

  const emittedQueue: Uint8Array<ArrayBuffer>[] = [];
  const captureEmit = (view: Uint8Array) => {
    if (view.byteLength === 0) return;
    const owned = new Uint8Array(view.byteLength);
    owned.set(view);
    emittedQueue.push(owned);
  };

  const ensureHeaderWritten = async (): Promise<void> => {
    if (!headerEmitted && validatedHeaderBytes.byteLength > 0) {
      headerEmitted = true;
      await output.write(validatedHeaderBytes);
    }
  };

  const drainEmittedQueue = async (): Promise<void> => {
    while (emittedQueue.length > 0) {
      const chunk = emittedQueue.shift()!;
      let payload: Uint8Array = chunk;
      if (activeHeaderStripRemaining > 0) {
        const skip = Math.min(activeHeaderStripRemaining, payload.byteLength);
        activeHeaderStripRemaining -= skip;
        payload = payload.subarray(skip);
      }
      if (payload.byteLength > 0) {
        await ensureHeaderWritten();
        await output.write(payload);
      }
    }
  };

  const flushPendingBatch = async (): Promise<void> => {
    if (pendingBatchBytes === 0 || activeSession === null) return;
    const batch = concatUint8Arrays(pendingBatchChunks, pendingBatchBytes);
    pendingBatchChunks = [];
    pendingBatchBytes = 0;
    try {
      activeSession.push('variants', batch, captureEmit);
    } catch (error) {
      throw adjustWasmErrorOffsets(
        error,
        activeSessionStartDataLines,
        activeSessionStartRecords,
      );
    }
    await drainEmittedQueue();
  };

  const closeActiveSession = async (): Promise<void> => {
    if (activeSession === null) return;
    const session = activeSession;
    try {
      await flushPendingBatch();
      try {
        session.endPort('variants', captureEmit);
      } catch (error) {
        throw adjustWasmErrorOffsets(
          error,
          activeSessionStartDataLines,
          activeSessionStartRecords,
        );
      }
      await drainEmittedQueue();
      try {
        session.finish(captureEmit);
      } catch (error) {
        throw adjustWasmErrorOffsets(
          error,
          activeSessionStartDataLines,
          activeSessionStartRecords,
        );
      }
      await drainEmittedQueue();
    } finally {
      session.dispose();
      activeSession = null;
      activeChrom = null;
      activeHeaderStripRemaining = 0;
      pendingBatchChunks = [];
      pendingBatchBytes = 0;
    }
  };

  const openContigSession = async (chrom: string, entry: FaiEntry): Promise<void> => {
    const sliced = await sliceContigSpan(fastaBlob, fai, entry, entry.length, maxContigBytes);
    bytesReadFromReference += sliced.bytesReadFromBlob;
    contigsProcessed += 1;

    const sessionMeta: StreamExecutionMeta = {
      ...options.meta,
      maxRecordBytes: Math.max(
        typeof options.meta?.maxRecordBytes === 'number' ? options.meta.maxRecordBytes : 1024 * 1024 * 1024,
        entry.length + entry.name.length + 16,
      ),
    };
    const session = await createMoonwaterStreamSession(compiled, {
      config,
      meta: sessionMeta,
      chunkCapacityBytes: chunkBytes,
    });
    try {
      await pushSingleContigReference(session, entry.name, sliced.sequence, chunkBytes);
      // Push canonical LF header into this contig's session; strip its echoed copy on emit.
      activeHeaderStripRemaining = validatedHeaderBytes.byteLength;
      for (let off = 0; off < validatedHeaderBytes.byteLength; off += chunkBytes) {
        const end = Math.min(validatedHeaderBytes.byteLength, off + chunkBytes);
        session.push('variants', validatedHeaderBytes.subarray(off, end), captureEmit);
      }
      await drainEmittedQueue();
    } catch (error) {
      session.dispose();
      throw error;
    }
    activeChrom = chrom;
    activeSession = session;
    activeSessionStartDataLines = totalDataLinesRead;
    activeSessionStartRecords = totalRecordsRead;
  };

  const handleDataLine = async (rawLineNoNl: Uint8Array): Promise<void> => {
    const trimmed = stripTrailingCr(rawLineNoNl);
    const lineWithNl = appendNewline(rawLineNoNl);
    const tabIdx = trimmed.indexOf(0x09);

    // Malformed lines (empty, `#` in body, or missing tab) go straight through WASM for exact diagnostics.
    if (trimmed.byteLength === 0 || trimmed[0] === 0x23 || tabIdx <= 0) {
      if (activeSession !== null) {
        pendingBatchChunks.push(lineWithNl);
        pendingBatchBytes += lineWithNl.byteLength;
        await flushPendingBatch();
      } else {
        const probeInput = concatUint8Arrays(
          [validatedHeaderBytes, lineWithNl],
          validatedHeaderBytes.byteLength + lineWithNl.byteLength,
        );
        try {
          await runHeaderCheckVcfSession(
            compiled,
            fai.entries[0].name,
            probeInput,
            config,
            options.meta,
            chunkBytes,
          );
        } catch (error) {
          throw adjustWasmErrorOffsets(error, totalDataLinesRead, totalRecordsRead);
        }
      }
      totalDataLinesRead += 1;
      return;
    }

    const chrom = ASCII_DECODER.decode(trimmed.subarray(0, tabIdx));
    const entry = fai.byName.get(chrom);

    if (!entry) {
      await closeActiveSession();

      // Verify VCF record syntax before reporting unknown_chrom / chrom_naming_mismatch.
      const sentinel = '__moonwater_indexed_sentinel__';
      const probeInput = concatUint8Arrays(
        [validatedHeaderBytes, lineWithNl],
        validatedHeaderBytes.byteLength + lineWithNl.byteLength,
      );
      try {
        await runHeaderCheckVcfSession(
          compiled,
          sentinel,
          probeInput,
          { refMismatchPolicy: config.refMismatchPolicy, chromMismatchPolicy: 'ignore' },
          options.meta,
          chunkBytes,
        );
      } catch (error) {
        if (error instanceof MoonwaterWasmError && error.kind === 'unknown_chrom') {
          // Syntax was valid; now apply exact full-.fai chromMismatchPolicy check.
          if (!matchedExact && refNormToMinChrom !== null) {
            const refChrom = refNormToMinChrom.get(normalizeChrom(chrom));
            if (refChrom !== undefined) {
              throw new MoonwaterWasmError({
                kind: 'chrom_naming_mismatch',
                status: 2,
                message:
                  `chromosome naming mismatch: VCF and reference share 0 exact chromosomes, `
                  + `but VCF \`${chrom}\` and reference \`${refChrom}\` match after canonical normalization `
                  + `(harmonize contig names or set chromMismatchPolicy to \`ignore\`)`,
              });
            }
          }
          const lineNum = headerLineCount + totalDataLinesRead + 1;
          throw new MoonwaterWasmError({
            kind: 'unknown_chrom',
            status: 2,
            line: lineNum,
            record: totalRecordsRead,
            message: `port \`variants\`: chromosome \`${chrom}\` not found in reference FASTA (line ${lineNum}) (record ${totalRecordsRead})`,
          });
        }
        throw adjustWasmErrorOffsets(error, totalDataLinesRead, totalRecordsRead);
      }
      return;
    }

    matchedExact = true;
    if (activeChrom !== chrom) {
      await closeActiveSession();
      await openContigSession(chrom, entry);
    }

    pendingBatchChunks.push(lineWithNl);
    pendingBatchBytes += lineWithNl.byteLength;
    totalDataLinesRead += 1;
    totalRecordsRead += 1;

    if (pendingBatchBytes >= chunkBytes) {
      await flushPendingBatch();
    }
  };

  const handleHeaderLine = async (rawLineNoNl: Uint8Array): Promise<void> => {
    const lineWithNl = appendNewline(rawLineNoNl);
    rawHeaderChunks.push(lineWithNl);
    rawHeaderBytesTotal += lineWithNl.byteLength;
    headerLineCount += 1;

    const trimmed = stripTrailingCr(rawLineNoNl);

    if (!seenFileFormat) {
      if (trimmed.byteLength === 0) return;
      const lineStr = ASCII_DECODER.decode(trimmed);
      if (!lineStr.startsWith('##fileformat=VCFv') || lineStr.length <= '##fileformat=VCFv'.length) {
        const hdr = concatUint8Arrays(rawHeaderChunks, rawHeaderBytesTotal);
        await runHeaderCheckVcfSession(compiled, fai.entries[0].name, hdr, config, options.meta, chunkBytes);
      }
      seenFileFormat = true;
      return;
    }

    if (trimmed.byteLength === 0) {
      const hdr = concatUint8Arrays(rawHeaderChunks, rawHeaderBytesTotal);
      await runHeaderCheckVcfSession(compiled, fai.entries[0].name, hdr, config, options.meta, chunkBytes);
      return;
    }

    if (trimmed.byteLength >= 2 && trimmed[0] === 0x23 && trimmed[1] === 0x23) {
      return;
    }

    // Either `#CHROM...` column header or invalid line before `#CHROM`: validate through WASM.
    const hdr = concatUint8Arrays(rawHeaderChunks, rawHeaderBytesTotal);
    validatedHeaderBytes = await runHeaderCheckVcfSession(
      compiled,
      fai.entries[0].name,
      hdr,
      config,
      options.meta,
      chunkBytes,
    );
    headerValidated = true;
  };

  const disposeActiveSession = (): void => {
    if (activeSession !== null) {
      activeSession.dispose();
      activeSession = null;
    }
  };

  try {
    const prefix = new Uint8Array(MAGIC_PREFIX_LEN);
    let prefixLen = 0;
    let magicChecked = false;
    let pendingLine: Uint8Array<ArrayBuffer> = new Uint8Array(0);

    const feedBytes = async (bytes: Uint8Array): Promise<void> => {
      let start = 0;
      while (start < bytes.byteLength) {
        const nlIdx = bytes.indexOf(0x0a, start);
        if (nlIdx === -1) {
          const tail = bytes.subarray(start);
          if (pendingLine.byteLength + tail.byteLength > maxLineBytes) {
            const lineNum = headerLineCount + totalDataLinesRead + 1;
            throw new MoonwaterWasmError({
              kind: 'line_too_long',
              status: 4,
              line: lineNum,
              message: `port \`variants\`: line exceeds the ${maxLineBytes}-byte limit (line ${lineNum})`,
            });
          }
          pendingLine = concatUint8Arrays([pendingLine, tail], pendingLine.byteLength + tail.byteLength);
          return;
        }
        const segment = bytes.subarray(start, nlIdx);
        const lineLen = pendingLine.byteLength + segment.byteLength;
        if (lineLen > maxLineBytes) {
          const lineNum = headerLineCount + totalDataLinesRead + 1;
          throw new MoonwaterWasmError({
            kind: 'line_too_long',
            status: 4,
            line: lineNum,
            message: `port \`variants\`: line exceeds the ${maxLineBytes}-byte limit (line ${lineNum})`,
          });
        }
        const fullLine =
          pendingLine.byteLength === 0
            ? segment
            : concatUint8Arrays([pendingLine, segment], lineLen);
        pendingLine = new Uint8Array(0);
        start = nlIdx + 1;

        if (!headerValidated) {
          await handleHeaderLine(fullLine);
        } else {
          await handleDataLine(fullLine);
        }
      }
    };

    for (let offset = 0; offset < variantsTotalBytes; offset += chunkBytes) {
      const end = Math.min(variantsTotalBytes, offset + chunkBytes);
      const chunk = await readSourceChunk(options.variants, offset, end);
      variantsHasher.update(chunk);

      let slice = chunk;
      if (!magicChecked) {
        const need = MAGIC_PREFIX_LEN - prefixLen;
        const take = Math.min(need, slice.byteLength);
        prefix.set(slice.subarray(0, take), prefixLen);
        prefixLen += take;
        slice = slice.subarray(take);
        if (prefixLen === MAGIC_PREFIX_LEN) {
          if (looksCompressed(prefix)) {
            throw new MoonwaterWasmError({
              kind: 'compressed_input',
              status: 2,
              line: 1,
              message:
                'port `variants`: input is compressed (gzip, bzip2, xz, or zstd signature); decompress it first (line 1)',
            });
          }
          magicChecked = true;
          await feedBytes(prefix);
        }
      }

      if (slice.byteLength > 0) {
        await feedBytes(slice);
      }

      options.onProgress?.({
        port: 'variants',
        chrom: activeChrom ?? undefined,
        bytesProcessed: end,
        totalBytes: variantsTotalBytes,
        contigsProcessed,
        bytesReadFromReference,
      });
    }

    if (!magicChecked) {
      const tiny = prefix.subarray(0, prefixLen);
      if (looksCompressed(tiny)) {
        throw new MoonwaterWasmError({
          kind: 'compressed_input',
          status: 2,
          line: 1,
          message:
            'port `variants`: input is compressed (gzip, bzip2, xz, or zstd signature); decompress it first (line 1)',
        });
      }
      await runHeaderCheckVcfSession(compiled, fai.entries[0].name, tiny, config, options.meta, chunkBytes);
    } else if (pendingLine.byteLength > 0) {
      if (!headerValidated) {
        await handleHeaderLine(pendingLine);
      } else {
        await handleDataLine(pendingLine);
      }
      pendingLine = new Uint8Array(0);
    }

    if (!headerValidated) {
      const hdr = concatUint8Arrays(rawHeaderChunks, rawHeaderBytesTotal);
      validatedHeaderBytes = await runHeaderCheckVcfSession(
        compiled,
        fai.entries[0].name,
        hdr,
        config,
        options.meta,
        chunkBytes,
      );
      headerValidated = true;
    }

    await closeActiveSession();
    await ensureHeaderWritten();

    const finalized = await output.finish();
    return {
      ...finalized,
      variantsDigest: {
        bytes: variantsHasher.totalBytes(),
        sha256: variantsHasher.digestHex(),
      },
      contigsProcessed,
      bytesReadFromReference,
    };
  } catch (error) {
    disposeActiveSession();
    await output.abort(error);
    throw error;
  }
}

function isBedCommentOrUcscHeader(trimmed: Uint8Array): boolean {
  if (trimmed.byteLength === 0) return false;
  if (trimmed[0] === 0x23) return true; // #
  if (
    trimmed.byteLength >= 6
    && trimmed[0] === 0x74 // t
    && trimmed[1] === 0x72 // r
    && trimmed[2] === 0x61 // a
    && trimmed[3] === 0x63 // c
    && trimmed[4] === 0x6b // k
    && (trimmed[5] === 0x20 || trimmed[5] === 0x09)
  ) {
    return true;
  }
  if (
    trimmed.byteLength >= 8
    && trimmed[0] === 0x62 // b
    && trimmed[1] === 0x72 // r
    && trimmed[2] === 0x6f // o
    && trimmed[3] === 0x77 // w
    && trimmed[4] === 0x73 // s
    && trimmed[5] === 0x65 // e
    && trimmed[6] === 0x72 // r
    && (trimmed[7] === 0x20 || trimmed[7] === 0x09)
  ) {
    return true;
  }
  return false;
}

function isValidPrintableAscii(bytes: Uint8Array): boolean {
  if (bytes.byteLength === 0) return false;
  for (let i = 0; i < bytes.byteLength; i += 1) {
    const b = bytes[i];
    if (b < 0x21 || b > 0x7e) return false;
  }
  return true;
}

function parseStrictNonNegSafeInt(bytes: Uint8Array): number | null {
  if (bytes.byteLength === 0) return null;
  let val = 0;
  for (let i = 0; i < bytes.byteLength; i += 1) {
    const b = bytes[i];
    if (b < 0x30 || b > 0x39) return null;
    val = val * 10 + (b - 0x30);
    if (!Number.isSafeInteger(val)) return null;
  }
  return val;
}

type ParsedBed3 = {
  chrom: string;
  start: number;
  end: number;
};

function parseBed3OrThrow(trimmed: Uint8Array, lineNo: number, recIdx: number): ParsedBed3 {
  const tab1 = trimmed.indexOf(0x09);
  if (tab1 === -1) {
    throw new MoonwaterWasmError({
      kind: 'too_few_fields',
      status: 2,
      line: lineNo,
      record: recIdx,
      message: `port \`intervals\`: expected at least 3 tab-separated BED fields, found 1 (line ${lineNo}) (record ${recIdx})`,
    });
  }
  const tab2 = trimmed.indexOf(0x09, tab1 + 1);
  if (tab2 === -1) {
    throw new MoonwaterWasmError({
      kind: 'too_few_fields',
      status: 2,
      line: lineNo,
      record: recIdx,
      message: `port \`intervals\`: expected at least 3 tab-separated BED fields, found 2 (line ${lineNo}) (record ${recIdx})`,
    });
  }
  const tab3 = trimmed.indexOf(0x09, tab2 + 1);

  const chromBytes = trimmed.subarray(0, tab1);
  const startBytes = trimmed.subarray(tab1 + 1, tab2);
  const endBytes = tab3 === -1 ? trimmed.subarray(tab2 + 1) : trimmed.subarray(tab2 + 1, tab3);

  if (!isValidPrintableAscii(chromBytes)) {
    throw new MoonwaterWasmError({
      kind: 'invalid_chrom',
      status: 2,
      line: lineNo,
      record: recIdx,
      message: `port \`intervals\`: chromosome name must be non-empty printable ASCII (line ${lineNo}) (record ${recIdx})`,
    });
  }
  const start = parseStrictNonNegSafeInt(startBytes);
  if (start === null) {
    throw new MoonwaterWasmError({
      kind: 'invalid_start',
      status: 2,
      line: lineNo,
      record: recIdx,
      message: `port \`intervals\`: invalid BED start coordinate (line ${lineNo}) (record ${recIdx})`,
    });
  }
  const end = parseStrictNonNegSafeInt(endBytes);
  if (end === null) {
    throw new MoonwaterWasmError({
      kind: 'invalid_end',
      status: 2,
      line: lineNo,
      record: recIdx,
      message: `port \`intervals\`: invalid BED end coordinate (line ${lineNo}) (record ${recIdx})`,
    });
  }
  if (start >= end) {
    throw new MoonwaterWasmError({
      kind: 'empty_or_inverted_interval',
      status: 2,
      line: lineNo,
      record: recIdx,
      message: `port \`intervals\`: interval start (${start}) must be strictly less than end (${end}) (line ${lineNo}) (record ${recIdx})`,
    });
  }

  return {
    chrom: ASCII_DECODER.decode(chromBytes),
    start,
    end,
  };
}

/**
 * Run `moonwater.bed-nuc` (`moonwater-stream-v1`) against a `.fai`-indexed
 * FASTA reference (`File`/`Blob` or `Uint8Array`) in `O(contig)` / `O(maxEnd)` RAM.
 *
 * Enforces `chromMismatchPolicy` against the full `.fai` contig table (emitting
 * 0 output bytes on `chrom_naming_mismatch`), groups contiguous intervals by
 * `CHROM`, slices ONLY the needed contig prefix `[0, maxEnd)` (or the single
 * contig once when a single contig spans multiple batches), runs the zero-import
 * `moonwater-bed-nuc-wasm` module with exact 0-based coordinates, and streams
 * output directly to `outputSink` with exact `IncrementalSha256` digests.
 */
export async function runIndexedBedNuc(
  options: RunIndexedBedNucOptions,
): Promise<RunIndexedBedNucResult> {
  const { config, chromMismatchPolicy } = validateBedNucConfig(options.config);
  const chunkBytes = resolveChunkBytes(options.chunkBytes);
  const maxContigBytes = resolveMaxContigBytes(options.maxContigBytes);
  const maxLineBytes = resolveMaxLineBytes(options.meta);
  const inlineOutputLimitBytes =
    options.inlineOutputLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.inlineOutputLimitBytes))
      : STREAM_INLINE_OUTPUT_LIMIT_BYTES;
  const previewLimitBytes =
    options.previewLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.previewLimitBytes))
      : DEFAULT_PREVIEW_LIMIT_BYTES;

  const fai = resolveFai(options.referenceFai);
  const refNormToMinChrom =
    chromMismatchPolicy === 'reject' && fai.entries.length > 0
      ? buildRefNormToMinChrom(fai)
      : null;
  const fastaBlob = toBlob(options.referenceFasta);
  const compiled = await compileZeroImportModule(options.module);

  const output = new OutputAccumulator(
    options.outputSink,
    inlineOutputLimitBytes,
    previewLimitBytes,
  );
  const intervalsHasher = new IncrementalSha256();
  const intervalsTotalBytes = sourceByteLength(options.intervals);

  let contigsProcessed = 0;
  let bytesReadFromReference = 0;

  let lineNo = 0;
  let recordIdx = 0;
  const mismatchState: {
    matchedExact: boolean;
    firstUnknown: { chrom: string; line: number; record: number } | null;
    minMismatch: [string, string] | null;
  } = {
    matchedExact: false,
    firstUnknown: null,
    minMismatch: null,
  };

  let batchChrom: string | null = null;
  let batchEntry: FaiEntry | null = null;
  let batchLines: Uint8Array[] = [];
  let batchBytes = 0;
  let batchMaxEnd = 0;
  let cachedContigChrom: string | null = null;
  let cachedContigSeq: Uint8Array | null = null;

  const bedBatchMaxBytes = Math.max(chunkBytes, 1024 * 1024);

  const flushContigBatch = async (cacheFullContig: boolean): Promise<void> => {
    if (batchChrom === null || batchEntry === null || batchBytes === 0) return;

    const chrom = batchChrom;
    const entry = batchEntry;
    const bedPayload = concatUint8Arrays(batchLines, batchBytes);
    const neededEnd = cacheFullContig ? entry.length : batchMaxEnd;
    batchLines = [];
    batchBytes = 0;
    batchMaxEnd = 0;

    let seq: Uint8Array;
    if (cachedContigChrom === chrom && cachedContigSeq !== null) {
      seq = cachedContigSeq;
    } else {
      const sliced = await sliceContigSpan(fastaBlob, fai, entry, neededEnd, maxContigBytes);
      bytesReadFromReference += sliced.bytesReadFromBlob;
      contigsProcessed += 1;
      seq = sliced.sequence;
      if (cacheFullContig) {
        cachedContigChrom = chrom;
        cachedContigSeq = seq;
      }
    }

    const sessionMeta: StreamExecutionMeta = {
      ...options.meta,
      maxRecordBytes: Math.max(
        typeof options.meta?.maxRecordBytes === 'number' ? options.meta.maxRecordBytes : 1024 * 1024 * 1024,
        seq.byteLength + entry.name.length + 16,
      ),
    };
    const session = await createMoonwaterStreamSession(compiled, {
      config,
      meta: sessionMeta,
      chunkCapacityBytes: chunkBytes,
    });

    const emitted: Uint8Array<ArrayBuffer>[] = [];
    const collect = (view: Uint8Array) => {
      if (view.byteLength === 0) return;
      const owned = new Uint8Array(view.byteLength);
      owned.set(view);
      emitted.push(owned);
    };

    try {
      await pushSingleContigReference(session, entry.name, seq, chunkBytes);
      for (let off = 0; off < bedPayload.byteLength; off += chunkBytes) {
        const end = Math.min(bedPayload.byteLength, off + chunkBytes);
        session.push('intervals', bedPayload.subarray(off, end), collect);
      }
      session.endPort('intervals', collect);
      session.finish(collect);
    } finally {
      session.dispose();
    }

    for (const chunk of emitted) {
      await output.write(chunk);
    }
  };

  const handleIntervalLine = async (rawLineNoNl: Uint8Array): Promise<void> => {
    lineNo += 1;
    const trimmed = stripTrailingCr(rawLineNoNl);
    if (trimmed.byteLength === 0 || isBedCommentOrUcscHeader(trimmed)) {
      return;
    }

    const recIdx = recordIdx;
    const parsed = parseBed3OrThrow(trimmed, lineNo, recIdx);
    recordIdx += 1;

    if (fai.entries.length === 0) {
      throw new MoonwaterWasmError({
        kind: 'empty_reference',
        status: 2,
        message: 'port `reference`: FASTA reference contains no contigs',
      });
    }

    const entry = fai.byName.get(parsed.chrom);
    if (!entry) {
      if (chromMismatchPolicy !== 'reject' || mismatchState.matchedExact) {
        throw new MoonwaterWasmError({
          kind: 'unknown_chrom',
          status: 2,
          line: lineNo,
          record: recIdx,
          message: `port \`intervals\`: chromosome \`${parsed.chrom}\` not found in reference FASTA (line ${lineNo}) (record ${recIdx})`,
        });
      }
      if (mismatchState.firstUnknown === null) {
        mismatchState.firstUnknown = { chrom: parsed.chrom, line: lineNo, record: recIdx };
      }
      if (refNormToMinChrom !== null) {
        const refChrom = refNormToMinChrom.get(normalizeChrom(parsed.chrom));
        if (refChrom !== undefined) {
          if (
            mismatchState.minMismatch === null
            || parsed.chrom < mismatchState.minMismatch[0]
            || (parsed.chrom === mismatchState.minMismatch[0] && refChrom < mismatchState.minMismatch[1])
          ) {
            mismatchState.minMismatch = [parsed.chrom, refChrom];
          }
        }
      }
      return;
    }

    if (mismatchState.firstUnknown !== null) {
      const unk = mismatchState.firstUnknown;
      throw new MoonwaterWasmError({
        kind: 'unknown_chrom',
        status: 2,
        line: unk.line,
        record: unk.record,
        message: `port \`intervals\`: chromosome \`${unk.chrom}\` not found in reference FASTA (line ${unk.line}) (record ${unk.record})`,
      });
    }
    mismatchState.matchedExact = true;

    if (parsed.end > entry.length) {
      throw new MoonwaterWasmError({
        kind: 'out_of_bounds',
        status: 2,
        line: lineNo,
        record: recIdx,
        message: `port \`intervals\`: interval \`${parsed.chrom}:${parsed.start}-${parsed.end}\` exceeds reference contig length ${entry.length} (line ${lineNo}) (record ${recIdx})`,
      });
    }

    if (batchChrom !== null && batchChrom !== parsed.chrom) {
      await flushContigBatch(false);
      cachedContigChrom = null;
      cachedContigSeq = null;
    }

    const lineWithNl = appendNewline(trimmed);
    batchChrom = parsed.chrom;
    batchEntry = entry;
    batchLines.push(lineWithNl);
    batchBytes += lineWithNl.byteLength;
    if (parsed.end > batchMaxEnd) {
      batchMaxEnd = parsed.end;
    }

    if (batchBytes >= bedBatchMaxBytes) {
      await flushContigBatch(true);
    }
  };

  try {
    const prefix = new Uint8Array(MAGIC_PREFIX_LEN);
    let prefixLen = 0;
    let magicChecked = false;
    let pendingLine: Uint8Array<ArrayBuffer> = new Uint8Array(0);

    const feedBytes = async (bytes: Uint8Array): Promise<void> => {
      let start = 0;
      while (start < bytes.byteLength) {
        const nlIdx = bytes.indexOf(0x0a, start);
        if (nlIdx === -1) {
          const tail = bytes.subarray(start);
          if (pendingLine.byteLength + tail.byteLength > maxLineBytes) {
            const nextLine = lineNo + 1;
            throw new MoonwaterWasmError({
              kind: 'line_too_long',
              status: 4,
              line: nextLine,
              message: `port \`intervals\`: line exceeds the ${maxLineBytes}-byte limit (line ${nextLine})`,
            });
          }
          pendingLine = concatUint8Arrays([pendingLine, tail], pendingLine.byteLength + tail.byteLength);
          return;
        }
        const segment = bytes.subarray(start, nlIdx);
        const lineLen = pendingLine.byteLength + segment.byteLength;
        if (lineLen > maxLineBytes) {
          const nextLine = lineNo + 1;
          throw new MoonwaterWasmError({
            kind: 'line_too_long',
            status: 4,
            line: nextLine,
            message: `port \`intervals\`: line exceeds the ${maxLineBytes}-byte limit (line ${nextLine})`,
          });
        }
        const fullLine =
          pendingLine.byteLength === 0
            ? segment
            : concatUint8Arrays([pendingLine, segment], lineLen);
        pendingLine = new Uint8Array(0);
        start = nlIdx + 1;
        await handleIntervalLine(fullLine);
      }
    };

    for (let offset = 0; offset < intervalsTotalBytes; offset += chunkBytes) {
      const end = Math.min(intervalsTotalBytes, offset + chunkBytes);
      const chunk = await readSourceChunk(options.intervals, offset, end);
      intervalsHasher.update(chunk);

      let slice = chunk;
      if (!magicChecked) {
        const need = MAGIC_PREFIX_LEN - prefixLen;
        const take = Math.min(need, slice.byteLength);
        prefix.set(slice.subarray(0, take), prefixLen);
        prefixLen += take;
        slice = slice.subarray(take);
        if (prefixLen === MAGIC_PREFIX_LEN) {
          if (looksCompressed(prefix)) {
            throw new MoonwaterWasmError({
              kind: 'compressed_input',
              status: 2,
              line: 1,
              message:
                'port `intervals`: input is compressed (gzip, bzip2, xz, or zstd signature); decompress it first (line 1)',
            });
          }
          magicChecked = true;
          await feedBytes(prefix);
        }
      }

      if (slice.byteLength > 0) {
        await feedBytes(slice);
      }

      options.onProgress?.({
        port: 'intervals',
        chrom: batchChrom ?? undefined,
        bytesProcessed: end,
        totalBytes: intervalsTotalBytes,
        contigsProcessed,
        bytesReadFromReference,
      });
    }

    if (!magicChecked) {
      const tiny = prefix.subarray(0, prefixLen);
      if (looksCompressed(tiny)) {
        throw new MoonwaterWasmError({
          kind: 'compressed_input',
          status: 2,
          line: 1,
          message:
            'port `intervals`: input is compressed (gzip, bzip2, xz, or zstd signature); decompress it first (line 1)',
        });
      }
      if (tiny.byteLength > 0) {
        await feedBytes(tiny);
      }
    }

    if (pendingLine.byteLength > 0) {
      await handleIntervalLine(pendingLine);
      pendingLine = new Uint8Array(0);
    }

    if (mismatchState.firstUnknown !== null) {
      if (mismatchState.minMismatch !== null) {
        const [ivChrom, refChrom] = mismatchState.minMismatch;
        throw new MoonwaterWasmError({
          kind: 'chrom_naming_mismatch',
          status: 2,
          message:
            `chromosome naming mismatch: intervals and reference share 0 exact chromosomes, `
            + `but intervals \`${ivChrom}\` and reference \`${refChrom}\` match after canonical normalization `
            + `(harmonize contig names or set chromMismatchPolicy to \`ignore\`)`,
        });
      }
      const unk = mismatchState.firstUnknown;
      throw new MoonwaterWasmError({
        kind: 'unknown_chrom',
        status: 2,
        line: unk.line,
        record: unk.record,
        message: `port \`intervals\`: chromosome \`${unk.chrom}\` not found in reference FASTA (line ${unk.line}) (record ${unk.record})`,
      });
    }

    await flushContigBatch(false);
    cachedContigChrom = null;
    cachedContigSeq = null;

    const finalized = await output.finish();
    return {
      ...finalized,
      intervalsDigest: {
        bytes: intervalsHasher.totalBytes(),
        sha256: intervalsHasher.digestHex(),
      },
      contigsProcessed,
      bytesReadFromReference,
    };
  } catch (error) {
    cachedContigChrom = null;
    cachedContigSeq = null;
    await output.abort(error);
    throw error;
  }
}

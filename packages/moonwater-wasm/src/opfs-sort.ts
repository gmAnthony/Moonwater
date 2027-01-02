/**
 * Zero-host-import browser/OPFS external BAM sort & demand-paged k-way merge
 * driver for `@moonwater/wasm` (ADR-0038 §3.3).
 *
 * Orchestrates `moonwater.bam-sort` (`mw_sort_*`) and `moonwater.bam-merge`
 * (`mw_merge_*`) over arbitrary `Blob`/`File`/`SliceableInputSource` inputs
 * using an ephemeral `StageCutStore` (e.g. `createOpfsStageStore` in browsers
 * or `createMemoryStageStore` in tests) while preserving 0 WASM host imports
 * and exact byte-for-byte SHA-256 identity with the native `moonwater` CLI.
 *
 * License: MIT OR Apache-2.0
 */

import {
  MoonwaterWasmError,
  type MoonwaterModuleInput,
  type SliceableInputSource,
  type StreamExecutionMeta,
  type StreamInputSource,
} from './abi.js';
import { canonicalJson } from './canonical.js';
import type { ReceiptDigest } from './receipt.js';
import { IncrementalSha256 } from './sha256.js';
import {
  createMemoryStageStore,
  type StageCutEntry,
  type StageCutStore,
  type StreamOutputSink,
} from './sink.js';

const STATUS_OK = 0;
const STATUS_SPILL_RUN_READY = 10;
const STATUS_NEED_SHARD = 11;
const STATUS_OUTPUT_CHUNK = 12;
const STATUS_FINAL_SPILL_RUN = 13;

const DEFAULT_OPFS_CHUNK_BYTES = 64 * 1024;
const DEFAULT_BROWSER_MAX_MEMORY_BYTES = 32 * 1024 * 1024;
const DEFAULT_MAX_MERGE_FAN_IN = 64;

const encoder = new TextEncoder();
const decoder = new TextDecoder();

type DemandMergeExports = WebAssembly.Exports & {
  memory: WebAssembly.Memory;
  mw_alloc: (len: number) => number;
  mw_dealloc: (ptr: number, len: number) => void;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
  mw_merge_begin: (
    shardCount: number,
    configPtr: number,
    configLen: number,
    metaPtr: number,
    metaLen: number,
  ) => number;
  mw_merge_step: () => number;
  mw_merge_push_shard: (shardIndex: number, chunkPtr: number, chunkLen: number) => number;
  mw_merge_end_shard: (shardIndex: number) => number;
  mw_merge_abort: () => number;
};

type SpillSortExports = WebAssembly.Exports & {
  memory: WebAssembly.Memory;
  mw_alloc: (len: number) => number;
  mw_dealloc: (ptr: number, len: number) => void;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
  mw_sort_begin: (
    maxMemoryLo: number,
    maxMemoryHi: number,
    configPtr: number,
    configLen: number,
    metaPtr: number,
    metaLen: number,
  ) => number;
  mw_sort_push: (chunkPtr: number, chunkLen: number) => number;
  mw_sort_ack_spill: () => number;
  mw_sort_finish: () => number;
  mw_sort_abort: () => number;
};

export interface RunOpfsBamMergeOptions {
  /** Compiled or raw `moonwater_bam_merge_wasm.wasm` module (`0` host imports). */
  mergeModule: MoonwaterModuleInput;
  /** Ordered BAM shards (`0..K-1`). */
  shards: readonly StreamInputSource[];
  /** Scientific config (`schema.moonwater.bam-merge.v1`). */
  config?: Record<string, unknown>;
  /** Execution limits passed to WASM `StreamMeta`. */
  meta?: StreamExecutionMeta;
  /** Maximum simultaneous shards merged per pass (default: `64`, min: `2`). */
  maxMergeFanIn?: number;
  /** Ephemeral spill store for multi-pass merges (`K > maxMergeFanIn`). */
  spillStore?: StageCutStore;
  /** Demand-paged read slice size in bytes (default: `65536`). */
  chunkBytes?: number;
  /** Optional output sink; if omitted, output bytes are collected in memory. */
  outputSink?: StreamOutputSink;
}

export interface RunOpfsBamMergeResult {
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputDigest: ReceiptDigest;
  mergePasses: number;
  spilledIntermediateRuns: number;
}

export interface RunOpfsBamSortOptions {
  /** Compiled or raw `moonwater_bam_sort_wasm.wasm` module (`0` host imports). */
  sortModule: MoonwaterModuleInput;
  /** Compiled or raw `moonwater_bam_merge_wasm.wasm` module (`0` host imports). */
  mergeModule: MoonwaterModuleInput;
  /** Input BAM source (`Uint8Array`, `Blob`/`File`, or `SliceableInputSource`). */
  input: StreamInputSource;
  /** Scientific config (`schema.moonwater.bam-sort.v1`). */
  config?: Record<string, unknown>;
  /** Execution limits passed to WASM `StreamMeta`. */
  meta?: StreamExecutionMeta;
  /** In-memory run buffer cap before spilling a sorted run (default: `32 MiB`, min: `64 KiB`). */
  maxMemoryBytes?: number;
  /** Maximum simultaneous spilled runs merged per pass (default: `64`, min: `2`). */
  maxMergeFanIn?: number;
  /** Ephemeral OPFS or in-memory store holding spilled sorted runs during sorting. */
  spillStore?: StageCutStore;
  /** Input read slice size in bytes (default: `65536`). */
  chunkBytes?: number;
  /** Optional output sink; if omitted, output bytes are collected in memory. */
  outputSink?: StreamOutputSink;
}

export interface RunOpfsBamSortResult {
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputDigest: ReceiptDigest;
  spilledRuns: number;
  mergePasses: number;
}

async function compileZeroImportModule(input: MoonwaterModuleInput): Promise<WebAssembly.Module> {
  const mod = input instanceof WebAssembly.Module
    ? input
    : await WebAssembly.compile(
      input instanceof Uint8Array
        ? (input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength) as ArrayBuffer)
        : input,
    );
  const imports = WebAssembly.Module.imports(mod);
  if (imports.length > 0) {
    throw new MoonwaterWasmError({
      kind: 'wasm_host_imports_forbidden',
      message: `Moonwater OPFS sort/merge requires 0 WASM host imports (found ${imports.length})`,
      status: 3,
    });
  }
  return mod;
}

function readOutputBytes(exports: {
  memory: WebAssembly.Memory;
  mw_output_ptr: () => number;
  mw_output_len: () => number;
}): Uint8Array<ArrayBuffer> {
  const len = exports.mw_output_len() >>> 0;
  if (len === 0) return new Uint8Array(new ArrayBuffer(0));
  const ptr = exports.mw_output_ptr() >>> 0;
  const view = new Uint8Array(exports.memory.buffer, ptr, len);
  const copy = new Uint8Array(new ArrayBuffer(len));
  copy.set(view);
  return copy;
}

function throwWasmStatusError(
  status: number,
  exports: {
    memory: WebAssembly.Memory;
    mw_output_ptr: () => number;
    mw_output_len: () => number;
  },
): never {
  const raw = readOutputBytes(exports);
  const text = decoder.decode(raw);
  try {
    const parsed = JSON.parse(text) as {
      kind?: string;
      message?: string;
      line?: number;
      record?: number;
    };
    throw new MoonwaterWasmError({
      kind: typeof parsed.kind === 'string' ? parsed.kind : 'wasm_error',
      message: typeof parsed.message === 'string' ? parsed.message : `WASM failed with status ${status}`,
      status,
      line: typeof parsed.line === 'number' ? parsed.line : undefined,
      record: typeof parsed.record === 'number' ? parsed.record : undefined,
    });
  } catch (err) {
    if (err instanceof MoonwaterWasmError) throw err;
    throw new MoonwaterWasmError({
      kind: 'wasm_error',
      message: text || `WASM failed with status ${status}`,
      status,
    });
  }
}

function allocCopy(
  exports: {
    memory: WebAssembly.Memory;
    mw_alloc: (len: number) => number;
  },
  bytes: Uint8Array,
): { ptr: number; len: number } {
  const len = bytes.byteLength;
  const ptr = exports.mw_alloc(len) >>> 0;
  if (ptr === 0 && len > 0) {
    throw new MoonwaterWasmError({
      kind: 'wasm_alloc_failed',
      message: `mw_alloc(${len}) returned 0`,
      status: 4,
    });
  }
  if (len > 0) {
    new Uint8Array(exports.memory.buffer, ptr, len).set(bytes);
  }
  return { ptr, len };
}

function sourceLength(source: StreamInputSource): number {
  if (source instanceof Uint8Array) return source.byteLength;
  return (source as SliceableInputSource).size;
}

async function readSourceSlice(
  source: StreamInputSource,
  start: number,
  end: number,
): Promise<Uint8Array> {
  if (source instanceof Uint8Array) {
    return source.subarray(start, end);
  }
  const ab = await (source as SliceableInputSource).slice(start, end).arrayBuffer();
  return new Uint8Array(ab);
}

async function runSingleDemandMergePass(
  compiledMerge: WebAssembly.Module,
  shards: readonly StreamInputSource[],
  config: Record<string, unknown>,
  meta: StreamExecutionMeta,
  chunkBytes: number,
  onOutputChunk: (chunk: Uint8Array) => Promise<void> | void,
): Promise<void> {
  const instance = await WebAssembly.instantiate(compiledMerge, {});
  const exports = instance.exports as DemandMergeExports;
  if (typeof exports.mw_merge_begin !== 'function' || typeof exports.mw_merge_step !== 'function') {
    throw new MoonwaterWasmError({
      kind: 'unsupported_abi',
      message: 'WASM module does not export ADR-0038 mw_merge_* demand-paged merge functions',
      status: 3,
    });
  }

  const cfgBytes = encoder.encode(canonicalJson(config));
  const metaBytes = encoder.encode(canonicalJson(meta));
  const cfgBuf = allocCopy(exports, cfgBytes);
  const metaBuf = allocCopy(exports, metaBytes);
  let beginStatus: number;
  try {
    beginStatus = exports.mw_merge_begin(
      shards.length >>> 0,
      cfgBuf.ptr,
      cfgBuf.len,
      metaBuf.ptr,
      metaBuf.len,
    );
  } finally {
    if (metaBuf.len > 0) exports.mw_dealloc(metaBuf.ptr, metaBuf.len);
    if (cfgBuf.len > 0) exports.mw_dealloc(cfgBuf.ptr, cfgBuf.len);
  }
  if (beginStatus !== STATUS_OK) {
    throwWasmStatusError(beginStatus, exports);
  }

  const offsets = new Array<number>(shards.length).fill(0);
  const totals = shards.map((s) => sourceLength(s));
  const ended = new Array<boolean>(shards.length).fill(false);

  try {
    while (true) {
      const stepStatus = exports.mw_merge_step();
      if (stepStatus === STATUS_OUTPUT_CHUNK) {
        const chunk = readOutputBytes(exports);
        if (chunk.byteLength > 0) {
          await onOutputChunk(chunk);
        }
        continue;
      }
      if (stepStatus === STATUS_NEED_SHARD) {
        const payload = JSON.parse(decoder.decode(readOutputBytes(exports))) as {
          shardIndex: number;
        };
        const idx = payload.shardIndex;
        if (!Number.isInteger(idx) || idx < 0 || idx >= shards.length) {
          throw new MoonwaterWasmError({
            kind: 'invalid_shard_request',
            message: `bam-merge-wasm requested out-of-range shard index ${idx}`,
            status: 3,
          });
        }
        const pos = offsets[idx]!;
        const total = totals[idx]!;
        if (pos < total) {
          const nextEnd = Math.min(pos + chunkBytes, total);
          const slice = await readSourceSlice(shards[idx]!, pos, nextEnd);
          offsets[idx] = nextEnd;
          const buf = allocCopy(exports, slice);
          let pushStatus: number;
          try {
            pushStatus = exports.mw_merge_push_shard(idx >>> 0, buf.ptr, buf.len);
          } finally {
            if (buf.len > 0) exports.mw_dealloc(buf.ptr, buf.len);
          }
          if (pushStatus !== STATUS_OK) {
            throwWasmStatusError(pushStatus, exports);
          }
        } else if (!ended[idx]) {
          ended[idx] = true;
          const endStatus = exports.mw_merge_end_shard(idx >>> 0);
          if (endStatus !== STATUS_OK) {
            throwWasmStatusError(endStatus, exports);
          }
        } else {
          throw new MoonwaterWasmError({
            kind: 'unexpected_eof_shard_request',
            message: `bam-merge-wasm requested shard ${idx} after EOF`,
            status: 3,
          });
        }
        continue;
      }
      if (stepStatus === STATUS_OK) {
        const finalChunk = readOutputBytes(exports);
        if (finalChunk.byteLength > 0) {
          await onOutputChunk(finalChunk);
        }
        return;
      }
      throwWasmStatusError(stepStatus, exports);
    }
  } catch (err) {
    try {
      exports.mw_merge_abort();
    } catch {
      // Ignore abort errors when propagating the primary error.
    }
    throw err;
  }
}

/**
 * Deterministically merge `K >= 1` sorted BAM shards via `bam-merge-wasm`'s
 * zero-host-import demand-paged state machine, using contiguous-group multi-pass
 * spilling into `spillStore` whenever `K > maxMergeFanIn`.
 */
export async function runOpfsBamMerge(
  options: RunOpfsBamMergeOptions,
): Promise<RunOpfsBamMergeResult> {
  if (options.shards.length === 0) {
    throw new MoonwaterWasmError({
      kind: 'too_few_input_items',
      message: 'runOpfsBamMerge requires at least 1 BAM shard',
      status: 3,
    });
  }
  const fanIn = options.maxMergeFanIn ?? DEFAULT_MAX_MERGE_FAN_IN;
  if (!Number.isInteger(fanIn) || fanIn < 2) {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      message: `maxMergeFanIn must be an integer >= 2 (got ${fanIn})`,
      status: 3,
    });
  }
  const chunkBytes = Math.max(1024, options.chunkBytes ?? DEFAULT_OPFS_CHUNK_BYTES);
  const config = options.config ?? {};
  const meta = options.meta ?? {};
  const compiledMerge = await compileZeroImportModule(options.mergeModule);

  const ownSpillStore = options.spillStore === undefined;
  const spillStore = options.spillStore ?? createMemoryStageStore();
  const createdKeys: string[] = [];
  let spilledIntermediateRuns = 0;
  let mergePasses = 0;

  let currentShards: StreamInputSource[] = [...options.shards];

  try {
    let passIdx = 0;
    while (currentShards.length > fanIn) {
      passIdx += 1;
      mergePasses += 1;
      const nextLevel: StreamInputSource[] = [];
      const intermediateConfig = { ...config, compressionLevel: 1 };
      for (let start = 0; start < currentShards.length; start += fanIn) {
        const group = currentShards.slice(start, start + fanIn);
        if (group.length === 1) {
          nextLevel.push(group[0]!);
          continue;
        }
        spilledIntermediateRuns += 1;
        const key = `mw-merge-p${passIdx}-g${spilledIntermediateRuns}`;
        const writer = await spillStore.openWriter(key);
        const hasher = new IncrementalSha256();
        let bytes = 0;
        try {
          await runSingleDemandMergePass(
            compiledMerge,
            group,
            intermediateConfig,
            meta,
            chunkBytes,
            async (chunk) => {
              hasher.update(chunk);
              bytes += chunk.byteLength;
              await writer.sink.write(chunk);
            },
          );
          const entry: StageCutEntry = await writer.commit({
            bytes,
            sha256: hasher.digestHex(),
          });
          createdKeys.push(key);
          nextLevel.push(entry.source);
        } catch (err) {
          await writer.discard();
          throw err;
        }
      }
      currentShards = nextLevel;
    }

    mergePasses += 1;
    const outHasher = new IncrementalSha256();
    let outBytes = 0;
    const collectedChunks: Uint8Array[] = [];
    const sink = options.outputSink;

    try {
      await runSingleDemandMergePass(
        compiledMerge,
        currentShards,
        config,
        meta,
        chunkBytes,
        async (chunk) => {
          outHasher.update(chunk);
          outBytes += chunk.byteLength;
          if (sink) {
            await sink.write(chunk);
          } else {
            collectedChunks.push(chunk);
          }
        },
      );
      if (sink?.finish) {
        await sink.finish();
      }
    } catch (err) {
      if (sink?.abort) {
        await sink.abort(err);
      }
      throw err;
    }

    let outputBytes: Uint8Array<ArrayBuffer> | undefined;
    if (!sink) {
      const merged = new Uint8Array(new ArrayBuffer(outBytes));
      let off = 0;
      for (const c of collectedChunks) {
        merged.set(c, off);
        off += c.byteLength;
      }
      outputBytes = merged;
    }

    return {
      ...(outputBytes !== undefined ? { outputBytes } : {}),
      outputDigest: { bytes: outBytes, sha256: outHasher.digestHex() },
      mergePasses,
      spilledIntermediateRuns,
    };
  } finally {
    for (const key of createdKeys) {
      await spillStore.release(key);
    }
    if (ownSpillStore) {
      await spillStore.clear();
    }
  }
}

/**
 * Deterministically external-sort an arbitrarily large BAM via `bam-sort-wasm`
 * (`mw_sort_*`) spilling sorted runs into OPFS (`spillStore`) and merging them
 * via `bam-merge-wasm` (`mw_merge_*`) with zero WASM host imports.
 */
export async function runOpfsBamSort(
  options: RunOpfsBamSortOptions,
): Promise<RunOpfsBamSortResult> {
  const maxMemoryBytes = options.maxMemoryBytes ?? DEFAULT_BROWSER_MAX_MEMORY_BYTES;
  if (!Number.isSafeInteger(maxMemoryBytes) || maxMemoryBytes < 65_536) {
    throw new MoonwaterWasmError({
      kind: 'invalid_config',
      message: `maxMemoryBytes must be an integer >= 65536 (got ${maxMemoryBytes})`,
      status: 3,
    });
  }
  const fanIn = options.maxMergeFanIn ?? DEFAULT_MAX_MERGE_FAN_IN;
  const chunkBytes = Math.max(1024, options.chunkBytes ?? DEFAULT_OPFS_CHUNK_BYTES);
  const config = options.config ?? {};
  const meta = options.meta ?? {};

  const compiledSort = await compileZeroImportModule(options.sortModule);
  const instance = await WebAssembly.instantiate(compiledSort, {});
  const exports = instance.exports as SpillSortExports;
  if (typeof exports.mw_sort_begin !== 'function' || typeof exports.mw_sort_push !== 'function') {
    throw new MoonwaterWasmError({
      kind: 'unsupported_abi',
      message: 'WASM module does not export ADR-0038 mw_sort_* OPFS spill-sort functions',
      status: 3,
    });
  }

  const ownSpillStore = options.spillStore === undefined;
  const spillStore = options.spillStore ?? createMemoryStageStore();
  const spilledEntries: StageCutEntry[] = [];
  const createdKeys: string[] = [];

  const persistRun = async (runBytes: Uint8Array): Promise<void> => {
    const runNum = spilledEntries.length + 1;
    const key = `mw-sort-run-${String(runNum).padStart(6, '0')}`;
    const writer = await spillStore.openWriter(key);
    const hasher = new IncrementalSha256();
    try {
      hasher.update(runBytes);
      await writer.sink.write(runBytes);
      const entry = await writer.commit({
        bytes: runBytes.byteLength,
        sha256: hasher.digestHex(),
      });
      createdKeys.push(key);
      spilledEntries.push(entry);
    } catch (err) {
      await writer.discard();
      throw err;
    }
  };

  const maxMemLo = maxMemoryBytes >>> 0;
  const maxMemHi = Math.floor(maxMemoryBytes / 0x1_0000_0000) >>> 0;
  const cfgBytes = encoder.encode(canonicalJson(config));
  const metaBytes = encoder.encode(canonicalJson(meta));
  const cfgBuf = allocCopy(exports, cfgBytes);
  const metaBuf = allocCopy(exports, metaBytes);
  let beginStatus: number;
  try {
    beginStatus = exports.mw_sort_begin(
      maxMemLo,
      maxMemHi,
      cfgBuf.ptr,
      cfgBuf.len,
      metaBuf.ptr,
      metaBuf.len,
    );
  } finally {
    if (metaBuf.len > 0) exports.mw_dealloc(metaBuf.ptr, metaBuf.len);
    if (cfgBuf.len > 0) exports.mw_dealloc(cfgBuf.ptr, cfgBuf.len);
  }
  if (beginStatus !== STATUS_OK) {
    throwWasmStatusError(beginStatus, exports);
  }

  try {
    const total = sourceLength(options.input);
    for (let pos = 0; pos < total; pos += chunkBytes) {
      const end = Math.min(pos + chunkBytes, total);
      const slice = await readSourceSlice(options.input, pos, end);
      const buf = allocCopy(exports, slice);
      let pushStatus: number;
      try {
        pushStatus = exports.mw_sort_push(buf.ptr, buf.len);
      } finally {
        if (buf.len > 0) exports.mw_dealloc(buf.ptr, buf.len);
      }
      if (pushStatus === STATUS_SPILL_RUN_READY) {
        let status = pushStatus;
        while (status === STATUS_SPILL_RUN_READY) {
          const runBytes = readOutputBytes(exports);
          await persistRun(runBytes);
          const ackStatus = exports.mw_sort_ack_spill();
          if (ackStatus !== STATUS_OK) {
            throwWasmStatusError(ackStatus, exports);
          }
          // Drain any additional runs queued during this chunk (empty push).
          status = exports.mw_sort_push(1, 0);
        }
        if (status !== STATUS_OK) {
          throwWasmStatusError(status, exports);
        }
      } else if (pushStatus !== STATUS_OK) {
        throwWasmStatusError(pushStatus, exports);
      }
    }

    const finStatus = exports.mw_sort_finish();
    if (finStatus === STATUS_OK) {
      // Zero-spill fast path: output is already the final sorted BGZF BAM!
      const finalBytes = readOutputBytes(exports);
      const hasher = new IncrementalSha256();
      hasher.update(finalBytes);
      const digest: ReceiptDigest = {
        bytes: finalBytes.byteLength,
        sha256: hasher.digestHex(),
      };
      if (options.outputSink) {
        try {
          await options.outputSink.write(finalBytes);
          if (options.outputSink.finish) {
            await options.outputSink.finish();
          }
        } catch (err) {
          if (options.outputSink.abort) {
            await options.outputSink.abort(err);
          }
          throw err;
        }
        return {
          outputDigest: digest,
          spilledRuns: 0,
          mergePasses: 0,
        };
      }
      return {
        outputBytes: finalBytes,
        outputDigest: digest,
        spilledRuns: 0,
        mergePasses: 0,
      };
    }

    if (finStatus === STATUS_FINAL_SPILL_RUN) {
      const tailRun = readOutputBytes(exports);
      if (tailRun.byteLength > 0) {
        await persistRun(tailRun);
      }
      const mergeConfig: Record<string, unknown> = {
        ...(config.sortOrder !== undefined ? { sortOrder: config.sortOrder } : {}),
        ...(config.querynameOrder !== undefined ? { querynameOrder: config.querynameOrder } : {}),
        ...(config.compressionLevel !== undefined
          ? { compressionLevel: config.compressionLevel }
          : {}),
        requireBgzfEof: false,
      };
      const merged = await runOpfsBamMerge({
        mergeModule: options.mergeModule,
        shards: spilledEntries.map((e) => e.source),
        config: mergeConfig,
        meta,
        maxMergeFanIn: fanIn,
        spillStore,
        chunkBytes,
        outputSink: options.outputSink,
      });
      return {
        ...(merged.outputBytes !== undefined ? { outputBytes: merged.outputBytes } : {}),
        outputDigest: merged.outputDigest,
        spilledRuns: spilledEntries.length,
        mergePasses: merged.mergePasses,
      };
    }

    return throwWasmStatusError(finStatus, exports);
  } catch (err) {
    try {
      exports.mw_sort_abort();
    } catch {
      // Ignore abort errors when propagating the primary error.
    }
    throw err;
  } finally {
    for (const key of createdKeys) {
      await spillStore.release(key);
    }
    if (ownSpillStore) {
      await spillStore.clear();
    }
  }
}

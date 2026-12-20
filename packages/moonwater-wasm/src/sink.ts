/**
 * Zero-dependency streaming output sinks (`WritableStream`, OPFS
 * `FileSystemSyncAccessHandle` / `FileSystemWritableFileStream`) and opt-in
 * OPFS / in-memory `StageCut` checkpoint stores for `@moonwater/wasm`.
 *
 * Works in browsers, Web Workers, and Node 22+ without requiring Worker-only
 * DOM ambient type definitions.
 *
 * License: MIT OR Apache-2.0
 */

import type { SliceableInputSource, StreamInputSource } from './abi.js';
import { canonicalJson, isDigest } from './canonical.js';
import { MAX_STREAM_CHUNK_BYTES } from './environment.js';
import type { ReceiptDigest } from './receipt.js';
import { IncrementalSha256, sha256Hex } from './sha256.js';

const DEFAULT_STAGE_NAMESPACE = 'moonwater-stage';
const DEFAULT_VERIFY_CHUNK_BYTES = 1024 * 1024; // 1 MiB
const MAX_META_FILE_BYTES = 64 * 1024; // 64 KiB

/**
 * Streaming destination for Moonwater tool or recipe output bytes.
 *
 * Implementations may apply async backpressure by returning a `Promise<void>`
 * from `write(chunk)`.
 */
export interface StreamOutputSink {
  write(chunk: Uint8Array): void | Promise<void>;
  finish?(): void | Promise<void>;
  abort?(reason?: unknown): void | Promise<void>;
}

/**
 * Duck-typed structural interface compatible with the Web Worker OPFS
 * `FileSystemSyncAccessHandle` API as well as Node test doubles.
 */
export interface OpfsSyncAccessHandleLike {
  write(buffer: Uint8Array, options?: { at?: number }): number | Promise<number>;
  read?(buffer: Uint8Array, options?: { at?: number }): number | Promise<number>;
  truncate(newSize: number): void | Promise<void>;
  getSize?(): number | Promise<number>;
  flush(): void | Promise<void>;
  close(): void | Promise<void>;
}

/**
 * Duck-typed structural interface compatible with the File System Access API
 * `FileSystemWritableFileStream` as well as Node test doubles.
 */
export interface OpfsWritableFileStreamLike {
  write(data: Uint8Array): void | Promise<void>;
  close(): void | Promise<void>;
  abort?(reason?: unknown): void | Promise<void>;
  truncate?(size: number): void | Promise<void>;
}

/**
 * Duck-typed structural interface compatible with `FileSystemFileHandle`.
 */
export interface OpfsFileHandleLike {
  readonly name?: string;
  getFile?(): Promise<Blob>;
  createWritable?(options?: { keepExistingData?: boolean }): Promise<OpfsWritableFileStreamLike>;
  createSyncAccessHandle?(): Promise<OpfsSyncAccessHandleLike>;
}

/**
 * Duck-typed structural interface compatible with `FileSystemDirectoryHandle`.
 */
export interface OpfsDirectoryHandleLike {
  readonly name?: string;
  getFileHandle(name: string, options?: { create?: boolean }): Promise<OpfsFileHandleLike>;
  removeEntry(name: string, options?: { recursive?: boolean }): Promise<void>;
  getDirectoryHandle?(
    name: string,
    options?: { create?: boolean },
  ): Promise<OpfsDirectoryHandleLike>;
  keys?(): AsyncIterable<string>;
}

export interface OpfsFileSinkOptions {
  /** Flush `SyncAccessHandle` before closing on `finish()`. Default: `true`. */
  flushOnFinish?: boolean;
  /** Close the underlying handle on `finish()` and `abort()`. Default: `true`. */
  closeOnFinish?: boolean;
}

export interface StageCutEntry {
  key: string;
  source: StreamInputSource;
  digest: ReceiptDigest;
}

export interface StageCutWriter {
  sink: StreamOutputSink;
  commit(digest: ReceiptDigest): Promise<StageCutEntry>;
  discard(): Promise<void>;
}

export interface StageCutStore {
  /** Open a writable sink for a StageCut artifact under deterministic `key`. */
  openWriter(key: string): Promise<StageCutWriter>;
  /** Look up a previously committed StageCut entry for checkpoint resume. */
  getCommitted?(key: string): Promise<StageCutEntry | null>;
  /** Release/delete a single StageCut entry once remaining consumers reach 0 (or keep if checkpointing). */
  release(key: string): Promise<void>;
  /** Remove all managed files/entries created in this store. */
  clear(): Promise<void>;
}

export interface OpfsStageStoreOptions {
  /** Filename prefix for managed StageCut files. Default: `"moonwater-stage"`. */
  namespace?: string;
  /**
   * When `false` (default), `release(key)` immediately deletes the `.bin` and
   * `.meta.json` files once downstream consumers finish (zero-leftover privacy).
   * Set `true` to keep committed checkpoints on disk for crash/power-loss resume.
   */
  keepCheckpoints?: boolean;
  /**
   * When `true` (default), `getCommitted(key)` streams the persisted `.bin`
   * file through `IncrementalSha256` and returns `null` (fail-closed) if its
   * byte length or SHA-256 does not match the sidecar metadata.
   */
  verifyDigestOnResume?: boolean;
  /** Prefer `createSyncAccessHandle()` over `createWritable()` when both exist. Default: `true`. */
  preferSyncAccessHandle?: boolean;
  /** Chunk size used while streaming SHA-256 verification on resume. Default: 1 MiB. */
  verifyChunkBytes?: number;
}

export interface MemoryStageStoreOptions {
  /** Keep committed entries across `release(key)` for resume testing. Default: `false`. */
  keepCheckpoints?: boolean;
  /** Verify digest on `getCommitted(key)`. Default: `true`. */
  verifyDigestOnResume?: boolean;
}

function isWritableStream(
  target: WritableStream<Uint8Array> | WritableStreamDefaultWriter<Uint8Array>,
): target is WritableStream<Uint8Array> {
  return typeof (target as WritableStream<Uint8Array>).getWriter === 'function';
}

function isSyncAccessHandle(
  handle: OpfsSyncAccessHandleLike | OpfsWritableFileStreamLike,
): handle is OpfsSyncAccessHandleLike {
  return typeof (handle as OpfsSyncAccessHandleLike).flush === 'function';
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function validateDigest(digest: ReceiptDigest): ReceiptDigest {
  if (
    !digest
    || typeof digest.bytes !== 'number'
    || !Number.isSafeInteger(digest.bytes)
    || digest.bytes < 0
    || typeof digest.sha256 !== 'string'
    || !isDigest(digest.sha256)
  ) {
    throw new Error('StageCut commit requires a valid ReceiptDigest (`bytes` >= 0 and 64-hex `sha256`).');
  }
  return { bytes: digest.bytes, sha256: digest.sha256 };
}

function sanitizeSegment(raw: string, fallback: string): string {
  const cleaned = raw.replace(/[^A-Za-z0-9_-]/g, '_').replace(/^_+/, '').slice(0, 64);
  return cleaned.length > 0 ? cleaned : fallback;
}

function sanitizeKeyForFilename(key: string): string {
  if (/^[A-Za-z0-9_-]{1,96}$/.test(key)) {
    return key;
  }
  const prefix = sanitizeSegment(key, 'key').slice(0, 32);
  const hash = sha256Hex(new TextEncoder().encode(key)).slice(0, 24);
  return `${prefix}-${hash}`;
}

/**
 * Wrap a standard Web `WritableStream<Uint8Array>` or `WritableStreamDefaultWriter<Uint8Array>`
 * as a `StreamOutputSink` with clean backpressure, close/abort handling, and lock release.
 */
export function createWritableStreamSink(
  target: WritableStream<Uint8Array> | WritableStreamDefaultWriter<Uint8Array>,
): StreamOutputSink {
  let writer: WritableStreamDefaultWriter<Uint8Array> | null = isWritableStream(target)
    ? null
    : target;
  let settled = false;

  const ensureWriter = (): WritableStreamDefaultWriter<Uint8Array> => {
    if (!writer) {
      writer = (target as WritableStream<Uint8Array>).getWriter();
    }
    return writer;
  };

  const releaseSafely = (w: WritableStreamDefaultWriter<Uint8Array>) => {
    try {
      w.releaseLock();
    } catch {
      // Ignore releaseLock errors if stream is already detached.
    }
  };

  return {
    async write(chunk: Uint8Array): Promise<void> {
      if (settled) {
        throw new Error('Cannot write to a closed or aborted WritableStream sink.');
      }
      if (chunk.byteLength === 0) return;
      const w = ensureWriter();
      await w.ready;
      await w.write(chunk);
    },
    async finish(): Promise<void> {
      if (settled) return;
      settled = true;
      const w = ensureWriter();
      try {
        await w.close();
      } finally {
        releaseSafely(w);
      }
    },
    async abort(reason?: unknown): Promise<void> {
      if (settled) return;
      settled = true;
      const w = ensureWriter();
      try {
        await w.abort(reason);
      } finally {
        releaseSafely(w);
      }
    },
  };
}

/**
 * Wrap an OPFS `FileSystemSyncAccessHandle` (Web Worker) or
 * `FileSystemWritableFileStream` (main thread / worker) as a `StreamOutputSink`.
 *
 * For `SyncAccessHandle`, truncates to 0 on start, tracks sequential write
 * offsets explicitly (handling partial writes), and flushes/closes cleanly.
 */
export function createOpfsFileSink(
  handle: OpfsSyncAccessHandleLike | OpfsWritableFileStreamLike,
  options: OpfsFileSinkOptions = {},
): StreamOutputSink {
  const flushOnFinish = options.flushOnFinish ?? true;
  const closeOnFinish = options.closeOnFinish ?? true;

  if (isSyncAccessHandle(handle)) {
    let offset = 0;
    let initialized = false;
    let settled = false;

    const ensureTruncated = async () => {
      if (!initialized) {
        await handle.truncate(0);
        initialized = true;
      }
    };

    return {
      async write(chunk: Uint8Array): Promise<void> {
        if (settled) {
          throw new Error('Cannot write to a closed or aborted OPFS SyncAccessHandle sink.');
        }
        await ensureTruncated();
        if (chunk.byteLength === 0) return;
        let writtenTotal = 0;
        while (writtenTotal < chunk.byteLength) {
          const slice = writtenTotal === 0 ? chunk : chunk.subarray(writtenTotal);
          const n = await handle.write(slice, { at: offset });
          if (typeof n !== 'number' || !Number.isFinite(n) || n <= 0) {
            throw new Error(`OPFS SyncAccessHandle wrote ${String(n)} bytes at offset ${offset}.`);
          }
          offset += n;
          writtenTotal += n;
        }
      },
      async finish(): Promise<void> {
        if (settled) return;
        settled = true;
        try {
          await ensureTruncated();
          if (flushOnFinish) {
            await handle.flush();
          }
        } finally {
          if (closeOnFinish) {
            await handle.close();
          }
        }
      },
      async abort(): Promise<void> {
        if (settled) return;
        settled = true;
        try {
          await handle.truncate(0);
        } catch {
          // Ignore truncation errors during abort cleanup.
        } finally {
          if (closeOnFinish) {
            try {
              await handle.close();
            } catch {
              // Ignore secondary close errors during abort cleanup.
            }
          }
        }
      },
    };
  }

  let settled = false;
  return {
    async write(chunk: Uint8Array): Promise<void> {
      if (settled) {
        throw new Error('Cannot write to a closed or aborted OPFS writable file sink.');
      }
      if (chunk.byteLength === 0) return;
      await handle.write(chunk);
    },
    async finish(): Promise<void> {
      if (settled) return;
      settled = true;
      if (closeOnFinish) {
        await handle.close();
      }
    },
    async abort(reason?: unknown): Promise<void> {
      if (settled) return;
      settled = true;
      if (typeof handle.abort === 'function') {
        await handle.abort(reason);
      } else if (closeOnFinish) {
        await handle.close();
      }
    },
  };
}

function clampSliceBounds(size: number, start?: number, end?: number): [number, number] {
  const s = start === undefined
    ? 0
    : start < 0
      ? Math.max(size + Math.trunc(start), 0)
      : Math.min(Math.trunc(start), size);
  const e = end === undefined
    ? size
    : end < 0
      ? Math.max(size + Math.trunc(end), 0)
      : Math.min(Math.trunc(end), size);
  return [s, Math.max(s, e)];
}

/**
 * Wrap an open `OpfsSyncAccessHandleLike` as a `SliceableInputSource` so callers
 * can stream-read OPFS files in O(1) RAM without materializing the entire file.
 */
export function createSyncAccessSource(
  handle: OpfsSyncAccessHandleLike,
  size: number,
): SliceableInputSource {
  if (typeof handle.read !== 'function') {
    throw new Error('OpfsSyncAccessHandleLike must implement `read()` to act as a readable source.');
  }
  const readFn = handle.read.bind(handle);
  const readRange = async (start: number, end: number): Promise<ArrayBuffer> => {
    const len = Math.max(0, end - start);
    const out = new Uint8Array(len);
    let readTotal = 0;
    while (readTotal < len) {
      const target = readTotal === 0 ? out : out.subarray(readTotal);
      const n = await readFn(target, { at: start + readTotal });
      if (typeof n !== 'number' || !Number.isFinite(n) || n <= 0) {
        break;
      }
      readTotal += n;
    }
    return readTotal === len ? out.buffer : out.slice(0, readTotal).buffer;
  };

  return {
    size,
    slice(start?: number, end?: number) {
      const [clampedStart, clampedEnd] = clampSliceBounds(size, start, end);
      return {
        arrayBuffer: () => readRange(clampedStart, clampedEnd),
      };
    },
    arrayBuffer: () => readRange(0, size),
  };
}

async function openFileHandleSink(
  fileHandle: OpfsFileHandleLike,
  preferSyncAccessHandle: boolean,
): Promise<StreamOutputSink> {
  if (preferSyncAccessHandle && typeof fileHandle.createSyncAccessHandle === 'function') {
    const syncHandle = await fileHandle.createSyncAccessHandle();
    return createOpfsFileSink(syncHandle, { flushOnFinish: true, closeOnFinish: true });
  }
  if (typeof fileHandle.createWritable === 'function') {
    const writable = await fileHandle.createWritable({ keepExistingData: false });
    return createOpfsFileSink(writable, { flushOnFinish: true, closeOnFinish: true });
  }
  if (typeof fileHandle.createSyncAccessHandle === 'function') {
    const syncHandle = await fileHandle.createSyncAccessHandle();
    return createOpfsFileSink(syncHandle, { flushOnFinish: true, closeOnFinish: true });
  }
  throw new Error(
    'OPFS file handle supports neither `createSyncAccessHandle()` nor `createWritable()`.',
  );
}

async function openFileHandleSource(fileHandle: OpfsFileHandleLike): Promise<StreamInputSource> {
  if (typeof fileHandle.getFile === 'function') {
    return await fileHandle.getFile();
  }
  if (typeof fileHandle.createSyncAccessHandle === 'function') {
    const probe = await fileHandle.createSyncAccessHandle();
    let size: number;
    try {
      if (typeof probe.getSize !== 'function' || typeof probe.read !== 'function') {
        throw new Error('OPFS SyncAccessHandle must implement `getSize()` and `read()` when `getFile()` is unavailable.');
      }
      size = await probe.getSize();
    } finally {
      await probe.close();
    }

    const readRange = async (start: number, end: number): Promise<ArrayBuffer> => {
      const len = Math.max(0, end - start);
      if (len === 0) return new ArrayBuffer(0);
      const handle = await fileHandle.createSyncAccessHandle!();
      try {
        const out = new Uint8Array(len);
        let readTotal = 0;
        while (readTotal < len) {
          const target = readTotal === 0 ? out : out.subarray(readTotal);
          const n = await handle.read!(target, { at: start + readTotal });
          if (typeof n !== 'number' || !Number.isFinite(n) || n <= 0) {
            break;
          }
          readTotal += n;
        }
        return readTotal === len ? out.buffer : out.slice(0, readTotal).buffer;
      } finally {
        await handle.close();
      }
    };

    const source: SliceableInputSource = {
      size,
      slice(start?: number, end?: number) {
        const [clampedStart, clampedEnd] = clampSliceBounds(size, start, end);
        return {
          arrayBuffer: () => readRange(clampedStart, clampedEnd),
        };
      },
      arrayBuffer: () => readRange(0, size),
    };
    return source;
  }
  throw new Error('OPFS file handle supports neither `getFile()` nor `createSyncAccessHandle()`.');
}

async function removeEntryQuietly(
  directory: OpfsDirectoryHandleLike,
  filename: string,
): Promise<void> {
  try {
    await directory.removeEntry(filename);
  } catch {
    // Ignore NotFoundError or already-removed entries.
  }
}

async function writeWholeOpfsFile(
  directory: OpfsDirectoryHandleLike,
  filename: string,
  bytes: Uint8Array,
  preferSyncAccessHandle: boolean,
): Promise<void> {
  const fileHandle = await directory.getFileHandle(filename, { create: true });
  const sink = await openFileHandleSink(fileHandle, preferSyncAccessHandle);
  try {
    if (bytes.byteLength > 0) {
      await sink.write(bytes);
    }
    await sink.finish?.();
  } catch (error) {
    try {
      await sink.abort?.(error);
    } catch {
      // Preserve write failure.
    }
    throw error;
  }
}

async function verifySourceDigest(
  source: StreamInputSource,
  expectedBytes: number,
  expectedSha256: string,
  chunkBytes: number,
): Promise<boolean> {
  try {
    if (source instanceof Uint8Array) {
      if (source.byteLength !== expectedBytes) return false;
      return sha256Hex(source) === expectedSha256;
    }
    if (source.size !== expectedBytes) return false;
    const hasher = new IncrementalSha256();
    const step = Math.max(1, Math.min(chunkBytes, MAX_STREAM_CHUNK_BYTES));
    for (let offset = 0; offset < source.size; offset += step) {
      const end = Math.min(source.size, offset + step);
      const chunk = new Uint8Array(await source.slice(offset, end).arrayBuffer());
      if (chunk.byteLength !== end - offset) return false;
      hasher.update(chunk);
    }
    return hasher.totalBytes() === expectedBytes && hasher.digestHex() === expectedSha256;
  } catch {
    return false;
  }
}

/**
 * Create a persistent OPFS-backed `StageCutStore` for multi-wave DAG recipes.
 *
 * Each `StageCut` artifact is streamed to `<namespace>-<key>.bin`, and its
 * sidecar `<namespace>-<key>.meta.json` (`{ bytes, key, sha256 }`) is written
 * atomically ONLY inside `commit(digest)` after the data sink finishes.
 *
 * On resume (`getCommitted(key)`), any missing, truncated, malformed, or
 * SHA-256-mismatched artifact fails closed (`null`) so the caller recomputes safely.
 */
export function createOpfsStageStore(
  directory: OpfsDirectoryHandleLike,
  options: OpfsStageStoreOptions = {},
): StageCutStore {
  const safeNamespace = sanitizeSegment(options.namespace ?? DEFAULT_STAGE_NAMESPACE, DEFAULT_STAGE_NAMESPACE);
  const keepCheckpoints = options.keepCheckpoints ?? false;
  const verifyDigestOnResume = options.verifyDigestOnResume ?? true;
  const preferSyncAccessHandle = options.preferSyncAccessHandle ?? true;
  const verifyChunkBytes = options.verifyChunkBytes ?? DEFAULT_VERIFY_CHUNK_BYTES;

  const trackedKeys = new Set<string>();
  const prefix = `${safeNamespace}-`;

  const filenamesForKey = (key: string) => {
    const safeKey = sanitizeKeyForFilename(key);
    return {
      dataFile: `${prefix}${safeKey}.bin`,
      metaFile: `${prefix}${safeKey}.meta.json`,
    };
  };

  return {
    async openWriter(key: string): Promise<StageCutWriter> {
      const { dataFile, metaFile } = filenamesForKey(key);
      trackedKeys.add(key);

      // Invalidate any stale sidecar before writing new data so power loss mid-write
      // can never expose a mismatched sidecar alongside partial data.
      await removeEntryQuietly(directory, metaFile);

      const dataHandle = await directory.getFileHandle(dataFile, { create: true });
      const innerSink = await openFileHandleSink(dataHandle, preferSyncAccessHandle);
      let sinkFinished = false;
      let committed = false;
      let discarded = false;

      const sink: StreamOutputSink = {
        async write(chunk: Uint8Array): Promise<void> {
          if (discarded || committed || sinkFinished) {
            throw new Error(`StageCut writer for "${key}" is no longer writable.`);
          }
          await innerSink.write(chunk);
        },
        async finish(): Promise<void> {
          if (sinkFinished || discarded) return;
          sinkFinished = true;
          await innerSink.finish?.();
        },
        async abort(reason?: unknown): Promise<void> {
          if (discarded || committed) return;
          discarded = true;
          if (!sinkFinished) {
            sinkFinished = true;
            try {
              await innerSink.abort?.(reason);
            } catch {
              // Ignore secondary abort errors during cleanup.
            }
          }
          await removeEntryQuietly(directory, metaFile);
          await removeEntryQuietly(directory, dataFile);
        },
      };

      return {
        sink,
        async commit(digest: ReceiptDigest): Promise<StageCutEntry> {
          if (discarded) {
            throw new Error(`Cannot commit discarded StageCut writer for "${key}".`);
          }
          if (committed) {
            throw new Error(`StageCut writer for "${key}" has already been committed.`);
          }
          const normalized = validateDigest(digest);

          if (!sinkFinished) {
            sinkFinished = true;
            await innerSink.finish?.();
          }

          // Re-acquire handle and open readable source after closing write lock.
          const committedHandle = await directory.getFileHandle(dataFile, { create: false });
          const source = await openFileHandleSource(committedHandle);
          const actualSize = source instanceof Uint8Array ? source.byteLength : source.size;
          if (actualSize !== normalized.bytes) {
            await removeEntryQuietly(directory, metaFile);
            await removeEntryQuietly(directory, dataFile);
            throw new Error(
              `StageCut "${key}" byte-count mismatch on commit: expected ${normalized.bytes}, found ${actualSize}.`,
            );
          }

          // Write sidecar ONLY after data file is fully flushed and verified in size.
          const metaPayload = new TextEncoder().encode(
            `${canonicalJson({ bytes: normalized.bytes, key, sha256: normalized.sha256 })}\n`,
          );
          await writeWholeOpfsFile(directory, metaFile, metaPayload, preferSyncAccessHandle);

          committed = true;
          return {
            key,
            source,
            digest: normalized,
          };
        },
        async discard(): Promise<void> {
          if (committed) return;
          if (!discarded) {
            discarded = true;
            if (!sinkFinished) {
              sinkFinished = true;
              try {
                await innerSink.abort?.('discarded');
              } catch {
                // Ignore secondary abort errors during discard.
              }
            }
            await removeEntryQuietly(directory, metaFile);
            await removeEntryQuietly(directory, dataFile);
            trackedKeys.delete(key);
          }
        },
      };
    },

    async getCommitted(key: string): Promise<StageCutEntry | null> {
      const { dataFile, metaFile } = filenamesForKey(key);

      let metaBytes: Uint8Array;
      try {
        const metaHandle = await directory.getFileHandle(metaFile, { create: false });
        const metaSource = await openFileHandleSource(metaHandle);
        const metaSize = metaSource instanceof Uint8Array ? metaSource.byteLength : metaSource.size;
        if (metaSize === 0 || metaSize > MAX_META_FILE_BYTES) {
          return null;
        }
        if (metaSource instanceof Uint8Array) {
          metaBytes = metaSource;
        } else if (typeof metaSource.arrayBuffer === 'function') {
          metaBytes = new Uint8Array(await metaSource.arrayBuffer());
        } else {
          metaBytes = new Uint8Array(await metaSource.slice(0, metaSize).arrayBuffer());
        }
      } catch {
        return null;
      }

      let parsed: unknown;
      try {
        parsed = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(metaBytes));
      } catch {
        return null;
      }

      if (
        !isPlainObject(parsed)
        || parsed.key !== key
        || typeof parsed.bytes !== 'number'
        || !Number.isSafeInteger(parsed.bytes)
        || parsed.bytes < 0
        || typeof parsed.sha256 !== 'string'
        || !isDigest(parsed.sha256)
      ) {
        return null;
      }

      let source: StreamInputSource;
      try {
        const dataHandle = await directory.getFileHandle(dataFile, { create: false });
        source = await openFileHandleSource(dataHandle);
      } catch {
        return null;
      }

      const actualSize = source instanceof Uint8Array ? source.byteLength : source.size;
      if (actualSize !== parsed.bytes) {
        return null;
      }

      if (verifyDigestOnResume) {
        const valid = await verifySourceDigest(source, parsed.bytes, parsed.sha256, verifyChunkBytes);
        if (!valid) {
          return null;
        }
      }

      trackedKeys.add(key);
      return {
        key,
        source,
        digest: {
          bytes: parsed.bytes,
          sha256: parsed.sha256,
        },
      };
    },

    async release(key: string): Promise<void> {
      if (keepCheckpoints) return;
      const { dataFile, metaFile } = filenamesForKey(key);
      await removeEntryQuietly(directory, metaFile);
      await removeEntryQuietly(directory, dataFile);
      trackedKeys.delete(key);
    },

    async clear(): Promise<void> {
      for (const key of trackedKeys) {
        const { dataFile, metaFile } = filenamesForKey(key);
        await removeEntryQuietly(directory, metaFile);
        await removeEntryQuietly(directory, dataFile);
      }
      trackedKeys.clear();

      if (typeof directory.keys === 'function') {
        const toRemove: string[] = [];
        try {
          for await (const name of directory.keys()) {
            if (name.startsWith(prefix) && (name.endsWith('.bin') || name.endsWith('.meta.json'))) {
              toRemove.push(name);
            }
          }
        } catch {
          // Ignore directory iteration errors.
        }
        for (const name of toRemove) {
          await removeEntryQuietly(directory, name);
        }
      }
    },
  };
}

/**
 * Create an in-memory reference `StageCutStore` (useful for testing and
 * lightweight environments without OPFS).
 */
export function createMemoryStageStore(options: MemoryStageStoreOptions = {}): StageCutStore {
  const keepCheckpoints = options.keepCheckpoints ?? false;
  const verifyDigestOnResume = options.verifyDigestOnResume ?? true;
  const entries = new Map<string, { blob: Blob; digest: ReceiptDigest }>();

  return {
    async openWriter(key: string): Promise<StageCutWriter> {
      entries.delete(key);
      const chunks: Uint8Array<ArrayBuffer>[] = [];
      let totalBytes = 0;
      let finished = false;
      let committed = false;
      let discarded = false;

      const sink: StreamOutputSink = {
        write(chunk: Uint8Array): void {
          if (discarded || committed || finished) {
            throw new Error(`Memory StageCut writer for "${key}" is no longer writable.`);
          }
          if (chunk.byteLength === 0) return;
          const owned = new Uint8Array(chunk.byteLength);
          owned.set(chunk);
          chunks.push(owned);
          totalBytes += owned.byteLength;
        },
        finish(): void {
          finished = true;
        },
        abort(): void {
          discarded = true;
          chunks.length = 0;
          totalBytes = 0;
        },
      };

      return {
        sink,
        async commit(digest: ReceiptDigest): Promise<StageCutEntry> {
          if (discarded) {
            throw new Error(`Cannot commit discarded StageCut writer for "${key}".`);
          }
          if (committed) {
            throw new Error(`StageCut writer for "${key}" has already been committed.`);
          }
          const normalized = validateDigest(digest);
          finished = true;
          if (totalBytes !== normalized.bytes) {
            chunks.length = 0;
            throw new Error(
              `StageCut "${key}" byte-count mismatch on commit: expected ${normalized.bytes}, found ${totalBytes}.`,
            );
          }
          const blob = new Blob(chunks, { type: 'application/octet-stream' });
          chunks.length = 0;
          committed = true;
          entries.set(key, { blob, digest: normalized });
          return {
            key,
            source: blob,
            digest: normalized,
          };
        },
        async discard(): Promise<void> {
          if (committed) return;
          discarded = true;
          chunks.length = 0;
          totalBytes = 0;
          entries.delete(key);
        },
      };
    },

    async getCommitted(key: string): Promise<StageCutEntry | null> {
      const stored = entries.get(key);
      if (!stored) return null;
      if (verifyDigestOnResume) {
        const ok = await verifySourceDigest(
          stored.blob,
          stored.digest.bytes,
          stored.digest.sha256,
          DEFAULT_VERIFY_CHUNK_BYTES,
        );
        if (!ok) return null;
      }
      return {
        key,
        source: stored.blob,
        digest: { ...stored.digest },
      };
    },

    async release(key: string): Promise<void> {
      if (keepCheckpoints) return;
      entries.delete(key);
    },

    async clear(): Promise<void> {
      entries.clear();
    },
  };
}

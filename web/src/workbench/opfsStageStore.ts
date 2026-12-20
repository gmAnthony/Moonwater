import { canonicalJson } from '../catalog/hash.ts';
import type { StreamDigest } from './receipt.ts';
import { IncrementalSha256 } from './sha256.ts';
import {
  createMemoryStageStore,
  createOpfsStageStore,
  type MemoryStageStoreOptions,
  type OpfsDirectoryHandleLike,
  type OpfsStageStoreOptions,
  type StageCutEntry,
  type StageCutStore,
  type StageCutWriter,
  type StreamOutputSink,
} from '../../../packages/moonwater-wasm/src/sink.ts';

export {
  createMemoryStageStore,
  createOpfsStageStore,
  type MemoryStageStoreOptions,
  type OpfsDirectoryHandleLike,
  type OpfsStageStoreOptions,
  type StageCutEntry,
  type StageCutStore,
  type StageCutWriter,
  type StreamOutputSink,
};

export const DEFAULT_OPFS_STAGE_NAMESPACE = 'moonwater-stage';

/**
 * Create an in-memory `StageCutStore` verifying byte length and SHA-256 on
 * resume (`getCommitted`), suitable for deterministic unit tests and fallback
 * environments without OPFS.
 */
export function createMemoryBrowserStageStore(
  options: MemoryStageStoreOptions = {},
): StageCutStore {
  return createMemoryStageStore({
    keepCheckpoints: options.keepCheckpoints ?? true,
    verifyDigestOnResume: options.verifyDigestOnResume ?? true,
  });
}

/**
 * Return `true` when the browser or Web Worker exposes the Origin Private File
 * System (`navigator.storage.getDirectory`).
 */
export function hasBrowserOpfsSupport(): boolean {
  return (
    typeof navigator !== 'undefined'
    && typeof navigator.storage?.getDirectory === 'function'
  );
}

/**
 * Open an OPFS-backed `StageCutStore` using `navigator.storage.getDirectory()`.
 * Returns `null` cleanly if OPFS is unavailable or blocked by browser privacy policy.
 */
export async function openBrowserOpfsStageStore(
  options: OpfsStageStoreOptions = {},
): Promise<StageCutStore | null> {
  if (!hasBrowserOpfsSupport()) return null;
  try {
    const dir = (await navigator.storage.getDirectory()) as unknown as OpfsDirectoryHandleLike;
    return createOpfsStageStore(dir, {
      namespace: options.namespace ?? DEFAULT_OPFS_STAGE_NAMESPACE,
      keepCheckpoints: options.keepCheckpoints ?? true,
      verifyDigestOnResume: options.verifyDigestOnResume ?? true,
      preferSyncAccessHandle: options.preferSyncAccessHandle ?? true,
      verifyChunkBytes: options.verifyChunkBytes,
    });
  } catch {
    return null;
  }
}

function safeNamespacePrefix(namespace = DEFAULT_OPFS_STAGE_NAMESPACE): string {
  const cleaned = namespace.replace(/[^A-Za-z0-9_-]/g, '_').replace(/^_+/, '').slice(0, 64);
  const safe = cleaned.length > 0 ? cleaned : DEFAULT_OPFS_STAGE_NAMESPACE;
  return `${safe}-`;
}

/**
 * Count persisted `.bin` / `.meta.json` checkpoint files stored in OPFS under
 * the given namespace.
 */
export async function countBrowserOpfsCheckpoints(
  namespace = DEFAULT_OPFS_STAGE_NAMESPACE,
): Promise<number> {
  if (!hasBrowserOpfsSupport()) return 0;
  try {
    const dir = (await navigator.storage.getDirectory()) as unknown as OpfsDirectoryHandleLike;
    if (typeof dir.keys !== 'function') return 0;
    const prefix = safeNamespacePrefix(namespace);
    let count = 0;
    for await (const name of dir.keys()) {
      if (name.startsWith(prefix) && (name.endsWith('.bin') || name.endsWith('.meta.json'))) {
        count += 1;
      }
    }
    return count;
  } catch {
    return 0;
  }
}

/**
 * Delete all Moonwater-managed OPFS `StageCut` checkpoint files (`.bin` and
 * `.meta.json`) under the given namespace. Returns the number of files removed
 * when directory iteration is supported.
 */
export async function clearBrowserOpfsCheckpoints(
  namespace = DEFAULT_OPFS_STAGE_NAMESPACE,
): Promise<number> {
  if (!hasBrowserOpfsSupport()) return 0;
  try {
    const dir = (await navigator.storage.getDirectory()) as unknown as OpfsDirectoryHandleLike;
    const prefix = safeNamespacePrefix(namespace);
    let removed = 0;
    if (typeof dir.keys === 'function') {
      const toRemove: string[] = [];
      for await (const name of dir.keys()) {
        if (name.startsWith(prefix) && (name.endsWith('.bin') || name.endsWith('.meta.json'))) {
          toRemove.push(name);
        }
      }
      for (const name of toRemove) {
        try {
          await dir.removeEntry(name);
          removed += 1;
        } catch {
          // Ignore NotFoundError or concurrent deletion.
        }
      }
      return removed;
    }
    const store = createOpfsStageStore(dir, { namespace, keepCheckpoints: false });
    await store.clear();
    return 0;
  } catch {
    return 0;
  }
}

export type BrowserStageCutKeyParams = {
  recipeId: string;
  recipeVersion: string;
  stepId: string;
  toolId: string;
  toolVersion: string;
  config: Record<string, unknown>;
  upstreamDigests: Record<string, StreamDigest>;
};

/**
 * Compute a staleness-proof SHA-256 checkpoint key binding recipe identity,
 * step/tool identity, canonical scientific config, and every incoming external
 * port or upstream `StageCut` digest.
 */
export function computeBrowserStageCutKey(params: BrowserStageCutKeyParams): string {
  const normalizedUpstreams: Record<string, StreamDigest> = {};
  for (const key of Object.keys(params.upstreamDigests).sort()) {
    const digest = params.upstreamDigests[key];
    normalizedUpstreams[key] = { bytes: digest.bytes, sha256: digest.sha256 };
  }
  const canonical = canonicalJson({
    schemaVersion: '1',
    recipeId: params.recipeId,
    recipeVersion: params.recipeVersion,
    stepId: params.stepId,
    toolId: params.toolId,
    toolVersion: params.toolVersion,
    config: params.config,
    upstreamDigests: normalizedUpstreams,
  });
  return new IncrementalSha256().update(new TextEncoder().encode(canonical)).digestHex();
}

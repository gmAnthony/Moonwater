/**
 * ADR-0013 Environment-Aware Browser Execution Profile Resolver.
 *
 * Strictly execution-only configuration (Constitution Article 5): chunk sizes
 * and decompression ceilings tune memory footprint and progress cadence
 * without ever altering scientific results or ADR-0008 SHA-256 receipts.
 *
 * License: MIT OR Apache-2.0
 */

export const MIN_STREAM_CHUNK_BYTES = 64 * 1024; // 64 KiB
export const MAX_STREAM_CHUNK_BYTES = 8 * 1024 * 1024; // 8 MiB (well below 16 MiB WASM MAX_ALLOC_BYTES)
export const DEFAULT_DEVICE_MEMORY_GIB = 4;
export const DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES = 4 * 1024 * 1024 * 1024; // 4 GiB
export const STREAM_INLINE_OUTPUT_LIMIT_BYTES = 32 * 1024 * 1024; // 32 MiB

export const EXECUTION_ONLY_PROFILE_NOTE =
  'Execution setting only (Constitution Article 5): chunk sizing tunes memory footprint and progress cadence, never scientific results or SHA-256 receipts.';

export type ExecutionMemoryTier = 'constrained' | 'balanced' | 'high-memory';
export type ExecutionTier = ExecutionMemoryTier;
export type DeviceMemorySource = 'explicit' | 'navigator' | 'fallback';

export type BrowserExecutionProfileOptions = {
  /** Override detected device memory in GiB (e.g. for deterministic tests). */
  deviceMemoryGiB?: number;
  /** Explicit execution-only chunk size in bytes; safely clamped to [64 KiB, 8 MiB]. */
  chunkBytesOverride?: number;
  /** Explicit execution-only maximum decompressed bytes limit for streaming (default 4 GiB). */
  maxDecompressedBytes?: number;
  /** Optional navigator-like object for deterministic testing without mutating globalThis.navigator. */
  navigatorLike?: { deviceMemory?: unknown } | null;
};

export type BrowserExecutionProfile = {
  readonly tier: ExecutionMemoryTier;
  readonly deviceMemoryGiB: number;
  readonly deviceMemorySource: DeviceMemorySource;
  readonly chunkBytes: number;
  readonly chunkBytesOverridden: boolean;
  readonly maxDecompressedBytes: number;
  readonly note: string;
};

const CONSTRAINED_CHUNK_BYTES = 1 * 1024 * 1024; // 1 MiB
const BALANCED_CHUNK_BYTES = 2 * 1024 * 1024; // 2 MiB
const HIGH_MEMORY_CHUNK_BYTES = 4 * 1024 * 1024; // 4 MiB

function isPositiveFiniteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0;
}

function readNavigatorDeviceMemory(navigatorLike?: { deviceMemory?: unknown } | null): number | undefined {
  const nav = navigatorLike !== undefined
    ? navigatorLike
    : (typeof navigator !== 'undefined' ? (navigator as { deviceMemory?: unknown }) : null);
  if (!nav || typeof nav !== 'object') return undefined;
  return isPositiveFiniteNumber(nav.deviceMemory) ? nav.deviceMemory : undefined;
}

export function clampStreamChunkBytes(requestedBytes: number): number {
  const floored = Math.floor(requestedBytes);
  return Math.min(MAX_STREAM_CHUNK_BYTES, Math.max(MIN_STREAM_CHUNK_BYTES, floored));
}

export function resolveBrowserExecutionProfile(
  opts: BrowserExecutionProfileOptions = {},
): BrowserExecutionProfile {
  let deviceMemoryGiB: number;
  let deviceMemorySource: DeviceMemorySource;

  if (isPositiveFiniteNumber(opts.deviceMemoryGiB)) {
    deviceMemoryGiB = opts.deviceMemoryGiB;
    deviceMemorySource = 'explicit';
  } else {
    const detected = readNavigatorDeviceMemory(opts.navigatorLike);
    if (detected !== undefined) {
      deviceMemoryGiB = detected;
      deviceMemorySource = 'navigator';
    } else {
      deviceMemoryGiB = DEFAULT_DEVICE_MEMORY_GIB;
      deviceMemorySource = 'fallback';
    }
  }

  let tier: ExecutionMemoryTier;
  let baseChunkBytes: number;
  if (deviceMemoryGiB <= 2) {
    tier = 'constrained';
    baseChunkBytes = CONSTRAINED_CHUNK_BYTES;
  } else if (deviceMemoryGiB >= 8) {
    tier = 'high-memory';
    baseChunkBytes = HIGH_MEMORY_CHUNK_BYTES;
  } else {
    tier = 'balanced';
    baseChunkBytes = BALANCED_CHUNK_BYTES;
  }

  const chunkBytesOverridden = isPositiveFiniteNumber(opts.chunkBytesOverride);
  const chunkBytes = chunkBytesOverridden
    ? clampStreamChunkBytes(opts.chunkBytesOverride!)
    : baseChunkBytes;

  const maxDecompressedBytes =
    typeof opts.maxDecompressedBytes === 'number'
    && Number.isSafeInteger(opts.maxDecompressedBytes)
    && opts.maxDecompressedBytes > 0
      ? opts.maxDecompressedBytes
      : DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES;

  return {
    tier,
    deviceMemoryGiB,
    deviceMemorySource,
    chunkBytes,
    chunkBytesOverridden,
    maxDecompressedBytes,
    note: EXECUTION_ONLY_PROFILE_NOTE,
  };
}

export function formatChunkSizeLabel(bytes: number): string {
  if (bytes >= 1024 * 1024 && bytes % (1024 * 1024) === 0) {
    return `${bytes / (1024 * 1024)} MiB`;
  }
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
  }
  if (bytes >= 1024 && bytes % 1024 === 0) {
    return `${bytes / 1024} KiB`;
  }
  if (bytes >= 1024) {
    return `${(bytes / 1024).toFixed(1)} KiB`;
  }
  return `${bytes} B`;
}

export function formatByteCount(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
}

export function formatStreamingBadge(chunkBytes: number): string {
  return `Streaming · ${formatChunkSizeLabel(chunkBytes)} chunks (execution setting only)`;
}

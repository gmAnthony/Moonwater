import { describe, expect, it } from 'vitest';
import {
  DEFAULT_DEVICE_MEMORY_GIB,
  DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
  MAX_STREAM_CHUNK_BYTES,
  MIN_STREAM_CHUNK_BYTES,
  clampStreamChunkBytes,
  formatChunkSizeLabel,
  formatStreamingBadge,
  resolveBrowserExecutionProfile,
} from './environment.ts';

describe('resolveBrowserExecutionProfile (ADR-0013)', () => {
  it('selects constrained, balanced, and high-memory chunk sizes deterministically from deviceMemoryGiB', () => {
    const low = resolveBrowserExecutionProfile({ deviceMemoryGiB: 0.5 });
    expect(low.tier).toBe('constrained');
    expect(low.chunkBytes).toBe(1 * 1024 * 1024);
    expect(low.deviceMemorySource).toBe('explicit');

    const two = resolveBrowserExecutionProfile({ deviceMemoryGiB: 2 });
    expect(two.tier).toBe('constrained');
    expect(two.chunkBytes).toBe(1 * 1024 * 1024);

    const four = resolveBrowserExecutionProfile({ deviceMemoryGiB: 4 });
    expect(four.tier).toBe('balanced');
    expect(four.chunkBytes).toBe(2 * 1024 * 1024);

    const eight = resolveBrowserExecutionProfile({ deviceMemoryGiB: 8 });
    expect(eight.tier).toBe('high-memory');
    expect(eight.chunkBytes).toBe(4 * 1024 * 1024);

    const sixteen = resolveBrowserExecutionProfile({ deviceMemoryGiB: 16 });
    expect(sixteen.tier).toBe('high-memory');
    expect(sixteen.chunkBytes).toBe(4 * 1024 * 1024);
  });

  it('reads navigator.deviceMemory when available and falls back to 4 GiB when unavailable or invalid', () => {
    const fromNav = resolveBrowserExecutionProfile({ navigatorLike: { deviceMemory: 8 } });
    expect(fromNav.tier).toBe('high-memory');
    expect(fromNav.deviceMemoryGiB).toBe(8);
    expect(fromNav.deviceMemorySource).toBe('navigator');
    expect(fromNav.chunkBytes).toBe(4 * 1024 * 1024);

    const missing = resolveBrowserExecutionProfile({ navigatorLike: {} });
    expect(missing.tier).toBe('balanced');
    expect(missing.deviceMemoryGiB).toBe(DEFAULT_DEVICE_MEMORY_GIB);
    expect(missing.deviceMemorySource).toBe('fallback');
    expect(missing.chunkBytes).toBe(2 * 1024 * 1024);

    const invalid = resolveBrowserExecutionProfile({
      deviceMemoryGiB: Number.NaN,
      navigatorLike: { deviceMemory: -2 },
    });
    expect(invalid.tier).toBe('balanced');
    expect(invalid.deviceMemoryGiB).toBe(4);
    expect(invalid.deviceMemorySource).toBe('fallback');
  });

  it('clamps explicit chunkBytesOverride safely to [64 KiB, 8 MiB] well below 16 MiB MAX_ALLOC_BYTES', () => {
    const tooSmall = resolveBrowserExecutionProfile({
      deviceMemoryGiB: 8,
      chunkBytesOverride: 1024,
    });
    expect(tooSmall.chunkBytes).toBe(MIN_STREAM_CHUNK_BYTES);
    expect(tooSmall.chunkBytesOverridden).toBe(true);
    expect(tooSmall.tier).toBe('high-memory');

    const tooLarge = resolveBrowserExecutionProfile({
      deviceMemoryGiB: 2,
      chunkBytesOverride: 64 * 1024 * 1024,
    });
    expect(tooLarge.chunkBytes).toBe(MAX_STREAM_CHUNK_BYTES);
    expect(tooLarge.chunkBytesOverridden).toBe(true);
    expect(tooLarge.chunkBytes).toBeLessThan(16 * 1024 * 1024);

    const exact = resolveBrowserExecutionProfile({
      deviceMemoryGiB: 4,
      chunkBytesOverride: 512 * 1024 + 0.9,
    });
    expect(exact.chunkBytes).toBe(512 * 1024);
    expect(clampStreamChunkBytes(128 * 1024)).toBe(128 * 1024);
  });

  it('defaults maxDecompressedBytes to 4 GiB and documents execution-only Article 5 semantics', () => {
    const profile = resolveBrowserExecutionProfile({ deviceMemoryGiB: 4 });
    expect(profile.maxDecompressedBytes).toBe(DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES);
    expect(profile.maxDecompressedBytes).toBe(4_294_967_296);
    expect(profile.note).toMatch(/execution setting only/i);
    expect(profile.note).toMatch(/Constitution Article 5/i);
    expect(profile.note).toMatch(/never.*scientific results/i);
    expect(profile.note).toMatch(/SHA-256/i);

    const customLimit = resolveBrowserExecutionProfile({ maxDecompressedBytes: 1024 * 1024 });
    expect(customLimit.maxDecompressedBytes).toBe(1024 * 1024);
  });

  it('formats chunk labels and streaming badges cleanly', () => {
    expect(formatChunkSizeLabel(64 * 1024)).toBe('64 KiB');
    expect(formatChunkSizeLabel(2 * 1024 * 1024)).toBe('2 MiB');
    expect(formatStreamingBadge(2 * 1024 * 1024)).toBe(
      'Streaming · 2 MiB chunks (execution setting only)',
    );
  });
});

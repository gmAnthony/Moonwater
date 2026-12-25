import { describe, expect, it } from 'vitest';
import { sha256Hex } from '../catalog/hash.ts';
import { IncrementalSha256, isSha256WasmActive } from './sha256.ts';

function deterministicBytes(length: number, seed = 0x9e3779b9): Uint8Array {
  const out = new Uint8Array(length);
  let x = seed >>> 0;
  for (let i = 0; i < length; i += 1) {
    // xorshift32
    x ^= x << 13;
    x ^= x >>> 17;
    x ^= x << 5;
    out[i] = x & 0xff;
  }
  return out;
}

function hashInChunks(data: Uint8Array, chunkSize: number): { hex: string; bytes: number } {
  const hasher = new IncrementalSha256();
  for (let offset = 0; offset < data.byteLength; offset += chunkSize) {
    hasher.update(data.subarray(offset, Math.min(data.byteLength, offset + chunkSize)));
  }
  return { hex: hasher.digestHex(), bytes: hasher.totalBytes() };
}

describe('IncrementalSha256 (FIPS 180-4)', () => {
  it('matches NIST standard test vectors and Web Crypto crypto.subtle.digest', async () => {
    const enc = new TextEncoder();
    const vectors: Array<{ input: string; expected: string }> = [
      {
        input: '',
        expected: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
      },
      {
        input: 'abc',
        expected: 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad',
      },
      {
        input: 'abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq',
        expected: '248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1',
      },
      {
        input:
          'abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu',
        expected: 'cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1',
      },
    ];

    for (const { input, expected } of vectors) {
      const bytes = enc.encode(input);
      const hasher = new IncrementalSha256();
      hasher.update(bytes);
      expect(hasher.totalBytes()).toBe(bytes.byteLength);
      expect(hasher.digestHex()).toBe(expected);
      expect(await sha256Hex(bytes)).toBe(expected);
    }

    // NIST 1,000,000 repetitions of 'a' streamed in 1000-byte chunks
    const millionA = new IncrementalSha256();
    const blockA = new Uint8Array(1000).fill(0x61);
    for (let i = 0; i < 1000; i += 1) {
      millionA.update(blockA);
    }
    expect(millionA.totalBytes()).toBe(1_000_000);
    expect(millionA.digestHex()).toBe(
      'cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0',
    );
  });

  it('matches crypto.subtle.digest across critical SHA-256 block boundaries', async () => {
    const boundaryLengths = [0, 1, 54, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129, 191, 192];
    for (const len of boundaryLengths) {
      const payload = deterministicBytes(len, 0x12345678 + len);
      const expected = await sha256Hex(payload);
      const single = new IncrementalSha256().update(payload);
      expect(single.digestHex()).toBe(expected);
      expect(single.totalBytes()).toBe(len);
      // Verify 1-byte and 13-byte incremental splits match identically.
      expect(hashInChunks(payload, 1)).toEqual({ hex: expected, bytes: len });
      expect(hashInChunks(payload, 13)).toEqual({ hex: expected, bytes: len });
    }
  });

  it('matches crypto.subtle.digest on a 1 MiB pseudo-random payload across 1 B, 13 B, and 4096 B splits', async () => {
    const payload = deterministicBytes(1024 * 1024, 0xdeadbeef);
    const expected = await sha256Hex(payload);

    // Whole payload at once
    const whole = new IncrementalSha256().update(payload);
    expect(whole.digestHex()).toBe(expected);
    expect(whole.totalBytes()).toBe(payload.byteLength);

    // 4096 B and 13 B splits on full 1 MiB payload
    expect(hashInChunks(payload, 4096)).toEqual({ hex: expected, bytes: payload.byteLength });
    expect(hashInChunks(payload, 13)).toEqual({ hex: expected, bytes: payload.byteLength });

    // 1 B split on a representative 4 KiB slice (keeps test fast while exercising byte-by-byte feeding)
    const slice4k = payload.subarray(17, 17 + 4096);
    const expected4k = await sha256Hex(slice4k);
    expect(hashInChunks(slice4k, 1)).toEqual({ hex: expected4k, bytes: slice4k.byteLength });
  });

  it('handles non-zero subarray byteOffsets, empty updates, and idempotent digestHex calls', async () => {
    const full = new TextEncoder().encode('prefix|hello moonwater streaming|suffix');
    const slice = full.subarray(7, 32);
    const expected = await sha256Hex(slice);

    const hasher = new IncrementalSha256();
    hasher.update(new Uint8Array(0));
    hasher.update(slice.subarray(0, 5));
    const midHex = hasher.digestHex();
    expect(midHex).toBe(await sha256Hex(slice.subarray(0, 5)));
    hasher.update(new Uint8Array(0));
    hasher.update(slice.subarray(5));

    expect(hasher.totalBytes()).toBe(slice.byteLength);
    expect(hasher.digestHex()).toBe(expected);
    expect(hasher.digestHex()).toBe(expected);
    expect(hasher.digestBytes()).toHaveLength(32);
  });

  it('activates embedded standalone WASM helper and matches pure-TS fallback across >256 KiB and concurrent hashers (ADR-0030)', async () => {
    expect(isSha256WasmActive()).toBe(true);

    // 600 KiB + 17 bytes exercises multiple 256 KiB WASM transfers + partial block stitching.
    const payloadA = deterministicBytes(600 * 1024 + 17, 0x13579bdf);
    const payloadB = deterministicBytes(300 * 1024 + 63, 0x2468ace0);
    const expectedA = await sha256Hex(payloadA);
    const expectedB = await sha256Hex(payloadB);

    const wasmA = new IncrementalSha256({ useWasm: true });
    const tsA = new IncrementalSha256({ useWasm: false });
    const wasmB = new IncrementalSha256({ useWasm: true });
    const tsB = new IncrementalSha256({ useWasm: false });

    // Interleave updates across two concurrent hashers with irregular chunk sizes & non-zero offsets.
    const splitA = [7, 256, 300_000, 19, 314_159, payloadA.byteLength];
    let posA = 0;
    let posB = 0;
    for (const nextA of splitA) {
      const endA = Math.min(nextA, payloadA.byteLength);
      if (endA > posA) {
        const chunkA = payloadA.subarray(posA, endA);
        wasmA.update(chunkA);
        tsA.update(chunkA);
        posA = endA;
      }
      const endB = Math.min(posB + 70_003, payloadB.byteLength);
      if (endB > posB) {
        const chunkB = payloadB.subarray(posB, endB);
        wasmB.update(chunkB);
        tsB.update(chunkB);
        posB = endB;
      }
    }
    if (posB < payloadB.byteLength) {
      const restB = payloadB.subarray(posB);
      wasmB.update(restB);
      tsB.update(restB);
    }

    expect(wasmA.digestHex()).toBe(expectedA);
    expect(tsA.digestHex()).toBe(expectedA);
    expect(wasmB.digestHex()).toBe(expectedB);
    expect(tsB.digestHex()).toBe(expectedB);
  });
});

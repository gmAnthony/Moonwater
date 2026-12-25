import { getSha256WasmAccelerator, type Sha256WasmAccelerator } from './sha256Wasm.js';

/**
 * Zero-dependency incremental FIPS 180-4 SHA-256 implementation.
 *
 * Web Crypto's `crypto.subtle.digest` requires materializing the entire input
 * into a single `ArrayBuffer` and is asynchronous. `IncrementalSha256` and
 * `sha256Hex` hash arbitrary-length `File.slice()` / `Blob.slice()` and WASM
 * streams in fixed memory with 64-bit `BigInt` length padding (safe beyond
 * 4 GiB) in both browsers and Node 22+ without requiring WebCrypto.
 *
 * Under ADR-0030 (Issue #141 Option B), multi-block updates (`>= 256` bytes)
 * automatically accelerate via the embedded 2.8 KiB zero-host-import Rust
 * `moonwater-sha256-wasm` helper (~2x faster than pure JS), falling back
 * transparently to the pure-TypeScript block compressor if WebAssembly is
 * unavailable or disabled.
 *
 * License: MIT OR Apache-2.0
 */

const SHA256_K = new Int32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

const SHA256_H0 = new Int32Array([
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
  0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
]);

/** Minimum contiguous 64-byte blocks before dispatching to the WASM helper. */
const WASM_MIN_BLOCKS = 4;

function compressBlock(state: Int32Array, w: Int32Array, data: Uint8Array, offset: number): void {
  for (let i = 0; i < 16; i += 1) {
    const j = offset + (i << 2);
    w[i] = (data[j] << 24) | (data[j + 1] << 16) | (data[j + 2] << 8) | data[j + 3];
  }
  for (let i = 16; i < 64; i += 1) {
    const w15 = w[i - 15];
    const s0 = ((w15 >>> 7) | (w15 << 25)) ^ ((w15 >>> 18) | (w15 << 14)) ^ (w15 >>> 3);
    const w2 = w[i - 2];
    const s1 = ((w2 >>> 17) | (w2 << 15)) ^ ((w2 >>> 19) | (w2 << 13)) ^ (w2 >>> 10);
    w[i] = (w[i - 16] + s0 + w[i - 7] + s1) | 0;
  }

  let a = state[0];
  let b = state[1];
  let c = state[2];
  let d = state[3];
  let e = state[4];
  let f = state[5];
  let g = state[6];
  let h = state[7];

  for (let i = 0; i < 64; i += 1) {
    const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
    const ch = (e & f) ^ (~e & g);
    const temp1 = (h + S1 + ch + SHA256_K[i] + w[i]) | 0;
    const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
    const maj = (a & b) ^ (a & c) ^ (b & c);
    const temp2 = (S0 + maj) | 0;

    h = g;
    g = f;
    f = e;
    e = (d + temp1) | 0;
    d = c;
    c = b;
    b = a;
    a = (temp1 + temp2) | 0;
  }

  state[0] = (state[0] + a) | 0;
  state[1] = (state[1] + b) | 0;
  state[2] = (state[2] + c) | 0;
  state[3] = (state[3] + d) | 0;
  state[4] = (state[4] + e) | 0;
  state[5] = (state[5] + f) | 0;
  state[6] = (state[6] + g) | 0;
  state[7] = (state[7] + h) | 0;
}

export interface IncrementalSha256Options {
  /** Use the embedded standalone zero-import WASM accelerator when available (default `true`). */
  useWasm?: boolean;
}

/**
 * Returns `true` when the embedded standalone zero-import SHA-256 WASM
 * accelerator (`moonwater-sha256-wasm`, ADR-0030) is instantiated and active.
 */
export function isSha256WasmActive(): boolean {
  return getSha256WasmAccelerator() !== null;
}

export class IncrementalSha256 {
  private readonly state = new Int32Array(SHA256_H0);
  private readonly buffer = new Uint8Array(64);
  private readonly w = new Int32Array(64);
  private readonly wasm: Sha256WasmAccelerator | null;
  private bufferLen = 0;
  private bytes = 0;

  constructor(options?: IncrementalSha256Options) {
    const useWasm = options?.useWasm !== false;
    this.wasm = useWasm ? getSha256WasmAccelerator() : null;
  }

  update(chunk: Uint8Array): this {
    const len = chunk.byteLength;
    if (len === 0) return this;
    this.bytes += len;

    let offset = 0;
    if (this.bufferLen > 0) {
      const needed = 64 - this.bufferLen;
      if (len < needed) {
        this.buffer.set(chunk, this.bufferLen);
        this.bufferLen += len;
        return this;
      }
      this.buffer.set(chunk.subarray(0, needed), this.bufferLen);
      compressBlock(this.state, this.w, this.buffer, 0);
      this.bufferLen = 0;
      offset = needed;
    }

    const fullBlocks = (len - offset) >>> 6;
    if (fullBlocks >= WASM_MIN_BLOCKS && this.wasm !== null) {
      this.wasm.compressBlocks(this.state, chunk, offset, fullBlocks);
      offset += fullBlocks << 6;
    } else {
      while (offset + 64 <= len) {
        compressBlock(this.state, this.w, chunk, offset);
        offset += 64;
      }
    }

    if (offset < len) {
      const remaining = len - offset;
      this.buffer.set(chunk.subarray(offset), 0);
      this.bufferLen = remaining;
    }
    return this;
  }

  totalBytes(): number {
    return this.bytes;
  }

  private finalizeState(): Int32Array {
    const finalState = new Int32Array(this.state);
    const padLen = this.bufferLen < 56 ? 64 : 128;
    const pad = new Uint8Array(padLen);
    if (this.bufferLen > 0) {
      pad.set(this.buffer.subarray(0, this.bufferLen), 0);
    }
    pad[this.bufferLen] = 0x80;

    // 64-bit big-endian bit length (safe beyond 4 GiB without 32-bit overflow).
    const totalBits = BigInt(this.bytes) * 8n;
    const highBits = Number((totalBits >> 32n) & 0xffffffffn);
    const lowBits = Number(totalBits & 0xffffffffn);
    const view = new DataView(pad.buffer);
    view.setUint32(padLen - 8, highBits, false);
    view.setUint32(padLen - 4, lowBits, false);

    const scratchW = new Int32Array(64);
    compressBlock(finalState, scratchW, pad, 0);
    if (padLen === 128) {
      compressBlock(finalState, scratchW, pad, 64);
    }
    return finalState;
  }

  digestBytes(): Uint8Array {
    const finalState = this.finalizeState();
    const out = new Uint8Array(32);
    const view = new DataView(out.buffer);
    for (let i = 0; i < 8; i += 1) {
      view.setUint32(i * 4, finalState[i] >>> 0, false);
    }
    return out;
  }

  digestHex(): string {
    const finalState = this.finalizeState();
    let hex = '';
    for (let i = 0; i < 8; i += 1) {
      hex += (finalState[i] >>> 0).toString(16).padStart(8, '0');
    }
    return hex;
  }
}

export function sha256Hex(bytes: ArrayBuffer | ArrayBufferView): string {
  const view = ArrayBuffer.isView(bytes)
    ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    : new Uint8Array(bytes);
  return new IncrementalSha256().update(view).digestHex();
}

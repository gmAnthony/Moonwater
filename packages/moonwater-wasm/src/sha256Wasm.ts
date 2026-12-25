/**
 * Embedded zero-dependency, zero-host-import FIPS 180-4 SHA-256 WASM block
 * compression helper (ADR-0030).
 *
 * Generated from `crates/sha256-wasm` via `node scripts/build-sha256-wasm.mjs`.
 * Raw WASM size: 2889 bytes (<= 4,096 B browser sync-compile limit).
 * Raw WASM SHA-256: 53f69b7fb7614a49c2f64af4354a025dc8c8457d31b1922fb3619e8efc1b0f3e
 *
 * License: MIT OR Apache-2.0
 */

export const SHA256_WASM_BYTE_LENGTH = 2889;
export const SHA256_WASM_SHA256 = '53f69b7fb7614a49c2f64af4354a025dc8c8457d31b1922fb3619e8efc1b0f3e';

const SHA256_WASM_BASE64 = [
  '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',
  'DWohDSABQcAAaiEBIARBQGoiBA0ACyAAIAU2AhwgACAGNgIYIAAgBzYCFCAAIAg2AhAgACAJNgIMIAAgCjYCCCAAIAs2AgQgACAN',
  'NgIACyADQYACaiSAgICAAAtbAQF/QQEhAQJAIABBgCBLDQBBACgCgILAgAANAEEAIQFBAEF/NgKAgsCAAEGEgtCAAEGEgsCAACAA',
  'QQZ0EICAgIAAQQBBACgCgILAgABBAWo2AoCCwIAACyABCxsAQYSCwIAAQQBBACgCgILAgABB/////wdJGwsbAEGEgtCAAEEAQQAo',
  'AoCCwIAAQf////8HSRsLBgBBgIAQCwuKAgEAQYCAwAALgAKYL4pCkUQ3cc/7wLWl27XpW8JWOfER8Vmkgj+S1V4cq5iqB9gBW4MS',
  'voUxJMN9DFV0Xb5y/rHegKcG3Jt08ZvBwWmb5IZHvu/GncEPzKEMJG8s6S2qhHRK3KmwXNqI+XZSUT6YbcYxqMgnA7DHf1m/8wvg',
  'xkeRp9VRY8oGZykpFIUKtyc4IRsu/G0sTRMNOFNUcwpluwpqdi7JwoGFLHKSoei/oktmGqhwi0vCo1FsxxnoktEkBpnWhTUO9HCg',
  'ahAWwaQZCGw3Hkx3SCe1vLA0swwcOUqq2E5Pypxb828uaO6Cj3RvY6V4FHjIhAgCx4z6/76Q62xQpPej+b7yeHHGANQCBG5hbWUA',
  'Gxptb29ud2F0ZXJfc2hhMjU2X3dhc20ud2FzbQGPAgUAQF9STnZOdENzOUlZVXBVZFh3UERfMjFtb29ud2F0ZXJfc2hhMjU2X3dh',
  'c200Y29yZTE0Y29tcHJlc3Nfc2xpY2UBQV9STnZOdENzOUlZVXBVZFh3UERfMjFtb29ud2F0ZXJfc2hhMjU2X3dhc200Y29yZTE1',
  'Y29tcHJlc3NfYmxvY2tzAjhfUk52TnRDczlJWVVwVWRYd1BEXzIxbW9vbndhdGVyX3NoYTI1Nl93YXNtNGNvcmU3YnVmX3B0cgM6',
  'X1JOdk50Q3M5SVlVcFVkWHdQRF8yMW1vb253YXRlcl9zaGEyNTZfd2FzbTRjb3JlOXN0YXRlX3B0cgQRbXdfc2hhMjU2X2J1Zl9j',
  'YXAHEgEAD19fc3RhY2tfcG9pbnRlcgkKAQAHLnJvZGF0YQBNCXByb2R1Y2VycwIIbGFuZ3VhZ2UBBFJ1c3QADHByb2Nlc3NlZC1i',
  'eQEFcnVzdGMdMS45Ny4wICgyZDgxNDRiNzggMjAyNi0wNy0wNykAlAEPdGFyZ2V0X2ZlYXR1cmVzCCsLYnVsay1tZW1vcnkrD2J1',
  'bGstbWVtb3J5LW9wdCsWY2FsbC1pbmRpcmVjdC1vdmVybG9uZysKbXVsdGl2YWx1ZSsPbXV0YWJsZS1nbG9iYWxzKxNub250cmFw',
  'cGluZy1mcHRvaW50Kw9yZWZlcmVuY2UtdHlwZXMrCHNpZ24tZXh0',
].join('');

function decodeBase64(b64: string): Uint8Array<ArrayBuffer> {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  const lookup = new Uint8Array(128);
  lookup.fill(255);
  for (let i = 0; i < alphabet.length; i += 1) {
    lookup[alphabet.charCodeAt(i)] = i;
  }
  let pad = 0;
  if (b64.endsWith('==')) pad = 2;
  else if (b64.endsWith('=')) pad = 1;
  const outLen = ((b64.length * 3) >> 2) - pad;
  const out = new Uint8Array(new ArrayBuffer(outLen));
  let oi = 0;
  for (let i = 0; i < b64.length; i += 4) {
    const a = lookup[b64.charCodeAt(i)];
    const b = lookup[b64.charCodeAt(i + 1)];
    const c = lookup[b64.charCodeAt(i + 2)];
    const d = lookup[b64.charCodeAt(i + 3)];
    const triple = (a << 18) | (b << 12) | ((c & 63) << 6) | (d & 63);
    if (oi < outLen) out[oi++] = (triple >>> 16) & 0xff;
    if (oi < outLen) out[oi++] = (triple >>> 8) & 0xff;
    if (oi < outLen) out[oi++] = triple & 0xff;
  }
  return out;
}

export interface Sha256WasmAccelerator {
  compressBlocks(state: Int32Array, data: Uint8Array, offset: number, numBlocks: number): void;
}

let cachedAccelerator: Sha256WasmAccelerator | null | undefined;

/**
 * Lazily instantiate the embedded standalone zero-import SHA-256 WASM module.
 * Returns `null` (triggering transparent pure-TS fallback) if WebAssembly is
 * unavailable or blocked by host CSP.
 */
export function getSha256WasmAccelerator(): Sha256WasmAccelerator | null {
  if (cachedAccelerator !== undefined) {
    return cachedAccelerator;
  }
  try {
    if (typeof WebAssembly === 'undefined' || typeof WebAssembly.Module !== 'function') {
      cachedAccelerator = null;
      return null;
    }
    const bytes = decodeBase64(SHA256_WASM_BASE64);
    const mod = new WebAssembly.Module(bytes);
    if (WebAssembly.Module.imports(mod).length !== 0) {
      cachedAccelerator = null;
      return null;
    }
    const instance = new WebAssembly.Instance(mod, {});
    const ex = instance.exports as {
      memory?: WebAssembly.Memory;
      mw_sha256_state_ptr?: () => number;
      mw_sha256_buf_ptr?: () => number;
      mw_sha256_buf_cap?: () => number;
      mw_sha256_compress_blocks?: (numBlocks: number) => number;
    };
    if (
      !(ex.memory instanceof WebAssembly.Memory) ||
      typeof ex.mw_sha256_state_ptr !== 'function' ||
      typeof ex.mw_sha256_buf_ptr !== 'function' ||
      typeof ex.mw_sha256_buf_cap !== 'function' ||
      typeof ex.mw_sha256_compress_blocks !== 'function'
    ) {
      cachedAccelerator = null;
      return null;
    }
    const statePtr = ex.mw_sha256_state_ptr() >>> 0;
    const bufPtr = ex.mw_sha256_buf_ptr() >>> 0;
    const bufCap = ex.mw_sha256_buf_cap() >>> 0;
    const maxBlocks = bufCap >>> 6;
    if (statePtr === 0 || bufPtr === 0 || maxBlocks === 0) {
      cachedAccelerator = null;
      return null;
    }
    const memory = ex.memory;
    const compressFn = ex.mw_sha256_compress_blocks;
    let cachedBuffer = memory.buffer;
    let stateView = new Int32Array(cachedBuffer, statePtr, 8);
    let bufView = new Uint8Array(cachedBuffer, bufPtr, bufCap);

    const refreshViews = (): void => {
      if (memory.buffer !== cachedBuffer) {
        cachedBuffer = memory.buffer;
        stateView = new Int32Array(cachedBuffer, statePtr, 8);
        bufView = new Uint8Array(cachedBuffer, bufPtr, bufCap);
      }
    };

    cachedAccelerator = {
      compressBlocks(state: Int32Array, data: Uint8Array, offset: number, numBlocks: number): void {
        if (numBlocks <= 0) return;
        refreshViews();
        stateView.set(state);
        let remaining = numBlocks;
        let pos = offset;
        while (remaining > 0) {
          const take = remaining > maxBlocks ? maxBlocks : remaining;
          const byteLen = take << 6;
          bufView.set(data.subarray(pos, pos + byteLen), 0);
          const rc = compressFn(take);
          if (rc !== 0) {
            throw new Error(`moonwater-sha256-wasm compress failed with status ${rc}`);
          }
          pos += byteLen;
          remaining -= take;
        }
        state.set(stateView);
      },
    };
    return cachedAccelerator;
  } catch {
    cachedAccelerator = null;
    return null;
  }
}

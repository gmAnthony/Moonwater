#!/usr/bin/env node
/**
 * Build and embed `crates/sha256-wasm` into `packages/moonwater-wasm/src/sha256Wasm.ts` (ADR-0030).
 *
 * Enforces:
 *   - 0 WASM host imports (`WebAssembly.Module.imports(mod).length === 0`)
 *   - <= 4,096 bytes raw `.wasm` (stays under Chrome/Firefox main-thread sync compile cap)
 *   - Exact expected exports (`memory`, `mw_sha256_state_ptr`, `mw_sha256_buf_ptr`,
 *     `mw_sha256_buf_cap`, `mw_sha256_compress_blocks`)
 */
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, '..');
const cargoHome = process.env.CARGO_HOME || resolve(process.env.HOME || '', '.cargo');

const existingRustflags = process.env.RUSTFLAGS ? ` ${process.env.RUSTFLAGS}` : '';
const rustflags = `--remap-path-prefix=${cargoHome}=/cargo --remap-path-prefix=${repoRoot}=/moonwater${existingRustflags}`;

execFileSync(
  'cargo',
  ['build', '-p', 'moonwater-sha256-wasm', '--locked', '--release', '--target', 'wasm32-unknown-unknown'],
  {
    cwd: repoRoot,
    env: { ...process.env, RUSTFLAGS: rustflags },
    stdio: 'inherit',
  },
);

const wasmPath = resolve(repoRoot, 'target/wasm32-unknown-unknown/release/moonwater_sha256_wasm.wasm');
const wasmBytes = readFileSync(wasmPath);

if (wasmBytes.byteLength > 4096) {
  throw new Error(
    `moonwater_sha256_wasm.wasm is ${wasmBytes.byteLength} bytes (> 4096-byte browser main-thread sync compile limit)`,
  );
}

const mod = new WebAssembly.Module(wasmBytes);
const imports = WebAssembly.Module.imports(mod);
if (imports.length !== 0) {
  throw new Error(`Expected 0 WASM host imports, got ${imports.length}: ${JSON.stringify(imports)}`);
}

const exportNames = new Set(WebAssembly.Module.exports(mod).map((e) => e.name));
for (const required of [
  'memory',
  'mw_sha256_state_ptr',
  'mw_sha256_buf_ptr',
  'mw_sha256_buf_cap',
  'mw_sha256_compress_blocks',
]) {
  if (!exportNames.has(required)) {
    throw new Error(`Missing required WASM export: ${required}`);
  }
}

const sha256 = createHash('sha256').update(wasmBytes).digest('hex');
const b64 = wasmBytes.toString('base64');
const b64Lines = b64.match(/.{1,100}/g) || [];

const outPath = resolve(repoRoot, 'packages/moonwater-wasm/src/sha256Wasm.ts');
const ts = `/**
 * Embedded zero-dependency, zero-host-import FIPS 180-4 SHA-256 WASM block
 * compression helper (ADR-0030).
 *
 * Generated from \`crates/sha256-wasm\` via \`node scripts/build-sha256-wasm.mjs\`.
 * Raw WASM size: ${wasmBytes.byteLength} bytes (<= 4,096 B browser sync-compile limit).
 * Raw WASM SHA-256: ${sha256}
 *
 * License: MIT OR Apache-2.0
 */

export const SHA256_WASM_BYTE_LENGTH = ${wasmBytes.byteLength};
export const SHA256_WASM_SHA256 = '${sha256}';

const SHA256_WASM_BASE64 = [
${b64Lines.map((line) => `  '${line}',`).join('\n')}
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
 * Returns \`null\` (triggering transparent pure-TS fallback) if WebAssembly is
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
            throw new Error(\`moonwater-sha256-wasm compress failed with status \${rc}\`);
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
`;

writeFileSync(outPath, ts, 'utf8');
console.log(
  `Wrote ${outPath} (${wasmBytes.byteLength} bytes raw WASM, 0 imports, sha256=${sha256.slice(0, 12)})`,
);

// Runs a wasm32-wasip1 test binary under Node's built-in WASI, so the Rust
// test suites can execute on a 32-bit WebAssembly target without extra tools.
//
//   CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
//     cargo test --target wasm32-wasip1 -p moonwater-seqio
//
// The module gets no preopened directories and no environment variables.
import { readFile } from 'node:fs/promises';
import { WASI } from 'node:wasi';
import { argv, exit } from 'node:process';

/**
 * Strip DWARF `.debug_*` custom sections (section id 0) before compiling in V8.
 * Large debug test binaries (e.g. `moonwater-cli` with 39+ embedded crates, >60 MiB
 * with DWARF info) trigger a V8 Wasm compiler SIGSEGV in Node 22 unless unused
 * DWARF sections are dropped; executable code, data, and `name` sections are untouched.
 */
function stripDwarfCustomSections(raw) {
  if (raw.byteLength < 8) return raw;
  const chunks = [raw.subarray(0, 8)];
  let pos = 8;
  let stripped = false;
  while (pos < raw.byteLength) {
    const start = pos;
    const sid = raw[pos++];
    let size = 0;
    let shift = 0;
    while (pos < raw.byteLength) {
      const b = raw[pos++];
      size |= (b & 0x7f) << shift;
      if ((b & 0x80) === 0) break;
      shift += 7;
    }
    const end = pos + size;
    if (end > raw.byteLength) return raw;
    let drop = false;
    if (sid === 0) {
      let nlen = 0;
      let nshift = 0;
      let p2 = pos;
      while (p2 < end) {
        const b = raw[p2++];
        nlen |= (b & 0x7f) << nshift;
        if ((b & 0x80) === 0) break;
        nshift += 7;
      }
      if (p2 + nlen <= end) {
        const name = Buffer.from(raw.subarray(p2, p2 + nlen)).toString('utf8');
        if (name.startsWith('.debug_')) {
          drop = true;
          stripped = true;
        }
      }
    }
    if (!drop) {
      chunks.push(raw.subarray(start, end));
    }
    pos = end;
  }
  return stripped ? Buffer.concat(chunks) : raw;
}

const [, , wasmPath, ...args] = argv;
const wasi = new WASI({ version: 'preview1', args: [wasmPath, ...args], env: {}, returnOnExit: true });
const wasmBytes = stripDwarfCustomSections(await readFile(wasmPath));
const module = await WebAssembly.compile(wasmBytes);
// Workaround for a Node.js 22 `node:wasi` V8 Wasm-to-C++ Fast API SIGSEGV when
// `WebAssembly.Memory` grows across `fd_read` (observed deterministically on >=10 MiB inputs).
// Routing calls through thin JS trampolines avoids the buggy fast-call path with identical semantics.
const rawImports = wasi.getImportObject();
const wrappedImports = Object.fromEntries(
  Object.entries(rawImports).map(([ns, entries]) => [
    ns,
    Object.fromEntries(
      Object.entries(entries).map(([name, val]) => [
        name,
        typeof val === 'function' ? (...fnArgs) => val(...fnArgs) : val,
      ]),
    ),
  ]),
);
const instance = await WebAssembly.instantiate(module, wrappedImports);
exit(wasi.start(instance) ?? 0);

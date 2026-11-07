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

const [, , wasmPath, ...args] = argv;
const wasi = new WASI({ version: 'preview1', args: [wasmPath, ...args], env: {}, returnOnExit: true });
const module = await WebAssembly.compile(await readFile(wasmPath));
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
exit(wasi.start(instance) ?? 0);

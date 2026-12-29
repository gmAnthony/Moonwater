#!/usr/bin/env node
/**
 * Regression test & minimal reproducer for Issue #146: exercises
 * `scripts/wasi-runner.mjs` with a deterministic >= 12 MiB stdin payload so
 * `WebAssembly.Memory` must grow across `fd_read` under Node.js `node:wasi`.
 *
 * Usage:
 *   node scripts/ci/test-wasi-runner.mjs [--wasm <path/to/moonwater-seq-stats.wasm>]
 *   node scripts/ci/test-wasi-runner.mjs --check-unwrapped  # probe whether raw node:wasi still crashes
 */
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { closeSync, existsSync, mkdtempSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(__dirname, '../..');
const RUNNER = resolve(ROOT, 'scripts/wasi-runner.mjs');

function resolveWasmBinary(argv) {
  const idx = argv.indexOf('--wasm');
  if (idx !== -1 && argv[idx + 1]) {
    return resolve(argv[idx + 1]);
  }
  const defaultPath = resolve(ROOT, 'target/wasm32-wasip1/debug/moonwater-seq-stats.wasm');
  if (!existsSync(defaultPath)) {
    execFileSync(
      'cargo',
      ['build', '--locked', '--target', 'wasm32-wasip1', '-p', 'moonwater-seq-stats', '--bin', 'moonwater-seq-stats'],
      { cwd: ROOT, stdio: 'inherit' },
    );
  }
  return defaultPath;
}

/**
 * Deterministic >= 12 MiB FASTA payload:
 * 65,536 records × 192 bases (`ACGT` × 48) = 12,582,912 bases (~12.7 MiB with headers/newlines).
 * `seq-stats` accumulates per-record lengths (for N50/L50), forcing linear memory growth
 * across repeated WASI `fd_read` calls on stdin.
 */
const RECORD_COUNT = 65_536;
const SEQ_UNIT = 'ACGT'.repeat(48); // 192 bases: 96 GC, 0 N
const SEQ_LEN = SEQ_UNIT.length;
const TOTAL_BASES = RECORD_COUNT * SEQ_LEN;
const GC_BASES = RECORD_COUNT * (SEQ_LEN / 2);

function buildLargeFastaPayload() {
  const lines = new Array(RECORD_COUNT);
  for (let i = 0; i < RECORD_COUNT; i++) {
    lines[i] = `>r${i}\n${SEQ_UNIT}\n`;
  }
  const payload = Buffer.from(lines.join(''), 'ascii');
  assert.ok(payload.byteLength >= 12 * 1024 * 1024, `expected >= 12 MiB payload, got ${payload.byteLength} bytes`);
  return payload;
}

function assertExpectedStats(stdoutText) {
  const parsed = JSON.parse(stdoutText);
  assert.equal(parsed.recordCount, RECORD_COUNT);
  assert.equal(parsed.totalBases, TOTAL_BASES);
  assert.equal(parsed.calledBases, TOTAL_BASES);
  assert.equal(parsed.gcBases, GC_BASES);
  assert.equal(parsed.emptyRecordCount, 0);
  assert.equal(parsed.baseCounts.n, 0);
  assert.equal(parsed.minLength, SEQ_LEN);
  assert.equal(parsed.maxLength, SEQ_LEN);
  assert.equal(parsed.n50, SEQ_LEN);
  assert.equal(parsed.l50, RECORD_COUNT / 2);
}

const argv = process.argv.slice(2);
const wasmPath = resolveWasmBinary(argv);
const payload = buildLargeFastaPayload();
const sizeMiB = (payload.byteLength / (1024 * 1024)).toFixed(2);

const workDir = mkdtempSync(join(tmpdir(), 'moonwater-wasi-146-'));
const fastaPath = join(workDir, 'large.fa');
writeFileSync(fastaPath, payload);

try {
  if (argv.includes('--check-unwrapped')) {
    // Probe raw `wasi.getImportObject()` without the JS trampoline wrapper in a child process
    // so any SIGSEGV is cleanly observed via `signal` without crashing this script.
    const probeCode = `
      import { readFile } from 'node:fs/promises';
      import { WASI } from 'node:wasi';
      const [wasmPath, ...args] = process.argv.slice(1);
      const wasi = new WASI({ version: 'preview1', args: [wasmPath, ...args], env: {}, returnOnExit: true });
      const mod = await WebAssembly.compile(await readFile(wasmPath));
      const inst = await WebAssembly.instantiate(mod, wasi.getImportObject());
      process.exit(wasi.start(inst) ?? 0);
    `;
    const fd = openSync(fastaPath, 'r');
    try {
      const res = spawnSync(
        process.execPath,
        ['--input-type=module', '-e', probeCode, wasmPath, '--format', 'fasta'],
        { cwd: ROOT, stdio: [fd, 'pipe', 'pipe'], encoding: 'utf8', maxBuffer: 4 * 1024 * 1024 },
      );
      console.log(
        JSON.stringify({
          nodeVersion: process.version,
          payloadMiB: Number(sizeMiB),
          unwrappedStatus: res.status,
          unwrappedSignal: res.signal,
        }),
      );
    } finally {
      closeSync(fd);
    }
    process.exit(0);
  }

  const fd = openSync(fastaPath, 'r');
  let result;
  try {
    result = spawnSync(process.execPath, [RUNNER, wasmPath, '--format', 'fasta'], {
      cwd: ROOT,
      stdio: [fd, 'pipe', 'pipe'],
      encoding: 'utf8',
      maxBuffer: 4 * 1024 * 1024,
    });
  } finally {
    closeSync(fd);
  }

  assert.equal(result.error, undefined, `failed to spawn WASI runner: ${result.error}`);
  assert.equal(result.signal, null, `WASI runner terminated by signal ${result.signal}; stderr=${result.stderr}`);
  assert.equal(result.status, 0, `WASI runner exited with ${result.status}; stderr=${result.stderr}`);
  assertExpectedStats(result.stdout);

  console.log(
    `PASS [wasi-runner #146] Node ${process.version} processed ${sizeMiB} MiB (${RECORD_COUNT} FASTA records) via scripts/wasi-runner.mjs with exit 0.`,
  );
} finally {
  rmSync(workDir, { recursive: true, force: true });
}

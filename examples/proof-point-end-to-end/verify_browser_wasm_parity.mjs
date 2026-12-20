#!/usr/bin/env node
/**
 * Project Moonwater — Native CLI vs. `@moonwater/wasm` Byte-for-Byte Parity Verifier.
 *
 * License: MIT OR Apache-2.0
 * Scientific status: Research & Component Conformance Demonstration ONLY
 * (`scientificValidation: "not-provided"`, Constitution Article 2).
 *
 * Zero-dependency Node 22+ ESM script that:
 *   1. Runs `run_proof_point.py --out-dir <tmp>` (or reuses `--inputs-dir <dir>`).
 *   2. Executes BOTH Proof Point A (`moonwater.clinical-panel-bam-vcf-qc@1.0.0`)
 *      and Proof Point B (`moonwater.nanopore-methylation-to-mlp-infer@1.0.0`,
 *      1,024-probe F32 safetensors MLP) through `@moonwater/wasm`
 *      (`runMoonwaterRecipe`) passing raw `Blob` handles with `Blob.slice()`
 *      (`moonwater-stream-v1`) streaming and sealed `.wasm` modules from
 *      `web/public/catalog/assets/` (verified `0` host imports).
 *   3. Asserts for BOTH proof points:
 *        - Byte-for-byte identical output between Native CLI and WebAssembly
 *        - Byte-for-byte identical ADR-0008 SHA-256 provenance receipt
 *          (input digests, output digest, recipe SHA-256)
 *        - Offline verification of the WASM-generated receipt using the native
 *          `moonwater verify-receipt` CLI
 *   4. Reports exact `moonwater-stream-v1` streaming step counts, wave counts,
 *      and side-by-side CLI vs. WASM execution timings.
 */

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';

import {
  compareReceiptVerification,
  inspectMoonwaterModule,
  runMoonwaterRecipe,
} from '../../packages/moonwater-wasm/dist/index.js';

const SCRIPT_DIR = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(SCRIPT_DIR, '../..');
const ASSETS_DIR = join(REPO_ROOT, 'web/public/catalog/assets');
const RUN_PROOF_POINT_PY = join(SCRIPT_DIR, 'run_proof_point.py');

function parseArgs(argv) {
  const opts = {
    inputsDir: null,
    moonwaterBin: null,
    chunkBytes: undefined,
    jsonPath: null,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--inputs-dir') {
      opts.inputsDir = resolve(argv[++i]);
    } else if (arg === '--moonwater-bin') {
      opts.moonwaterBin = resolve(argv[++i]);
    } else if (arg === '--chunk-bytes') {
      opts.chunkBytes = Number.parseInt(argv[++i], 10);
      if (!Number.isInteger(opts.chunkBytes) || opts.chunkBytes <= 0) {
        throw new Error(`Invalid --chunk-bytes value: ${argv[i]}`);
      }
    } else if (arg === '--json') {
      opts.jsonPath = resolve(argv[++i]);
    } else if (arg === '-h' || arg === '--help') {
      console.log(
        [
          'Usage: node verify_browser_wasm_parity.mjs [options]',
          '',
          'Options:',
          '  --inputs-dir <dir>      Reuse directory created by run_proof_point.py --out-dir',
          '  --moonwater-bin <path>  Explicit path to native moonwater CLI binary',
          '  --chunk-bytes <N>       Optional execution-only stream chunk size override',
          '  --json <path>           Write structured JSON parity report to <path>',
        ].join('\n'),
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function wasmAssetPath(toolId, version) {
  const stem = `${toolId.replace(/^moonwater\./, 'moonwater_').replaceAll('-', '_')}_wasm.wasm`;
  return join(ASSETS_DIR, toolId, version, stem);
}

function createZeroImportSealedLoader() {
  /** @type {Map<string, { bytes: Uint8Array, inspection: Awaited<ReturnType<typeof inspectMoonwaterModule>> }>} */
  const cache = new Map();

  async function resolveModule(toolId, version) {
    const key = `${toolId}@${version}`;
    let entry = cache.get(key);
    if (!entry) {
      const wasmPath = wasmAssetPath(toolId, version);
      const buf = readFileSync(wasmPath);
      const bytes = new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
      const inspection = await inspectMoonwaterModule(bytes);
      assert.equal(
        inspection.importCount,
        0,
        `Sealed WASM module ${key} must declare 0 host imports (found ${inspection.importCount})`,
      );
      entry = { bytes, inspection };
      cache.set(key, entry);
    }
    return entry.bytes;
  }

  return {
    resolveModule,
    inspectedModules: () =>
      [...cache.entries()]
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([key, { bytes, inspection }]) => ({
          tool: key,
          wasmBytes: bytes.byteLength,
          abiVersion: inspection.abiVersion,
          supportsStreaming: inspection.supportsStreaming,
          importCount: inspection.importCount,
        })),
  };
}

function fileToBlob(filePath) {
  const buf = readFileSync(filePath);
  return new Blob([buf]);
}

async function runAndVerifyProofPoint({
  label,
  spec,
  moonwaterBin,
  resolveModule,
  chunkBytes,
  verifyDir,
}) {
  const recipeText = readFileSync(spec.recipePath, 'utf8');
  const cliOutputBytes = readFileSync(spec.cliOutputPath);
  const cliReceiptText = readFileSync(spec.cliReceiptPath, 'utf8');

  /** @type {Record<string, Blob>} */
  const blobInputs = {};
  for (const [portName, filePath] of Object.entries(spec.inputs)) {
    blobInputs[portName] = fileToBlob(filePath);
  }

  const t0 = performance.now();
  const wasmResult = await runMoonwaterRecipe({
    recipe: recipeText,
    resolveModule,
    inputs: blobInputs,
    ...(chunkBytes !== undefined ? { chunkBytes } : {}),
  });
  const wasmElapsedMs = performance.now() - t0;

  const wasmOutputBytes = wasmResult.outputBytes
    ? Buffer.from(wasmResult.outputBytes)
    : Buffer.from(await wasmResult.outputBlob.arrayBuffer());

  // 1. Byte-for-byte output parity (Native Rust CLI === @moonwater/wasm)
  assert.equal(
    Buffer.compare(wasmOutputBytes, cliOutputBytes),
    0,
    `${label}: WASM output differs from Native CLI output`,
  );

  // 2. Byte-for-byte ADR-0008 receipt parity (inputs, output, recipe SHA-256)
  assert.equal(
    wasmResult.receiptJson,
    cliReceiptText,
    `${label}: WASM ADR-0008 receipt differs from Native CLI receipt`,
  );

  const wasmReceipt = JSON.parse(wasmResult.receiptJson);
  const cliReceipt = JSON.parse(cliReceiptText);
  assert.deepEqual(wasmReceipt.inputs, cliReceipt.inputs);
  assert.deepEqual(wasmReceipt.output, cliReceipt.output);
  assert.equal(wasmReceipt.recipe.sha256, cliReceipt.recipe.sha256);

  // In-SDK receipt verification check
  const sdkVerify = compareReceiptVerification(
    wasmReceipt,
    wasmResult.inputDigests,
    wasmResult.outputDigest,
    wasmResult.outputDigest,
    { decompress: null },
  );
  assert.equal(sdkVerify.verified, true, `${label}: SDK receipt verification failed`);

  // 3. Offline verification of the WASM-generated receipt via native `moonwater verify-receipt`
  const wasmReceiptPath = join(verifyDir, `${label.toLowerCase().replace(/[^a-z0-9]+/g, '_')}_wasm_receipt.json`);
  const wasmOutPath = join(verifyDir, `${label.toLowerCase().replace(/[^a-z0-9]+/g, '_')}_wasm_output.json`);
  writeFileSync(wasmReceiptPath, wasmResult.receiptJson, 'utf8');
  writeFileSync(wasmOutPath, wasmOutputBytes);

  const verifyArgs = [
    'verify-receipt',
    wasmReceiptPath,
    '--recipe',
    spec.recipePath,
    '--output',
    wasmOutPath,
    '--json',
  ];
  for (const [portName, filePath] of Object.entries(spec.inputs)) {
    verifyArgs.push('--input-port', `${portName}=${filePath}`);
  }
  const verifyProc = spawnSync(moonwaterBin, verifyArgs, { encoding: 'utf8' });
  assert.equal(
    verifyProc.status,
    0,
    `${label}: native moonwater verify-receipt failed: ${verifyProc.stderr}`,
  );
  const nativeVerifyJson = JSON.parse(verifyProc.stdout);
  assert.equal(
    nativeVerifyJson.verified,
    true,
    `${label}: native verify-receipt returned verified=false`,
  );

  const streamedSteps = wasmResult.steps.filter((s) => s.streamed).map((s) => s.stepId);
  return {
    label,
    recipeId: wasmResult.recipe.id,
    recipeVersion: wasmResult.recipe.version,
    recipeSha256: wasmResult.recipe.sha256,
    topology: wasmResult.topology,
    numWaves: wasmResult.wavePlan.numWaves,
    totalSteps: wasmResult.steps.length,
    streamedStepCount: streamedSteps.length,
    streamedStepIds: streamedSteps,
    cliElapsedMs: spec.cliElapsedMs,
    wasmElapsedMs: Number(wasmElapsedMs.toFixed(2)),
    outputBytes: wasmOutputBytes.byteLength,
    outputSha256: wasmResult.outputDigest.sha256,
    byteForByteOutputParity: true,
    byteForByteReceiptParity: true,
    nativeOfflineReceiptVerified: true,
  };
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));

  let workDir = opts.inputsDir;
  let ownsWorkDir = false;
  if (!workDir) {
    workDir = mkdtempSync(join(tmpdir(), 'mw-wasm-parity-'));
    ownsWorkDir = true;
    const pyArgs = [RUN_PROOF_POINT_PY, '--out-dir', workDir];
    if (opts.moonwaterBin) {
      pyArgs.push('--moonwater-bin', opts.moonwaterBin);
    }
    const pyProc = spawnSync('python3', pyArgs, { encoding: 'utf8' });
    if (pyProc.status !== 0) {
      console.error(pyProc.stdout);
      console.error(pyProc.stderr);
      throw new Error(`run_proof_point.py exited with status ${pyProc.status}`);
    }
  }

  const verifyDir = mkdtempSync(join(tmpdir(), 'mw-wasm-verify-'));
  try {
    const manifestPath = join(workDir, 'manifest.json');
    const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
    const moonwaterBin = opts.moonwaterBin ?? manifest.moonwaterBin;
    const loader = createZeroImportSealedLoader();

    const parityA = await runAndVerifyProofPoint({
      label: 'Proof Point A (clinical-panel-bam-vcf-qc)',
      spec: manifest.proofPointA,
      moonwaterBin,
      resolveModule: loader.resolveModule,
      chunkBytes: opts.chunkBytes,
      verifyDir,
    });

    const parityB = await runAndVerifyProofPoint({
      label: 'Proof Point B (nanopore-methylation-to-mlp-infer, 1024 probes)',
      spec: manifest.proofPointB,
      moonwaterBin,
      resolveModule: loader.resolveModule,
      chunkBytes: opts.chunkBytes,
      verifyDir,
    });

    const modules = loader.inspectedModules();
    assert.ok(modules.length >= 11, `Expected >= 11 sealed WASM modules inspected, got ${modules.length}`);
    for (const mod of modules) {
      assert.equal(mod.importCount, 0);
    }

    const report = {
      schemaVersion: 'moonwater.wasm-parity/v1',
      scientificValidation: 'not-provided',
      executionMode: 'local-zero-upload-blob-slice-wasm',
      sealedModulesInspected: modules.length,
      allModulesZeroHostImports: true,
      modules,
      proofPointA: parityA,
      proofPointB: parityB,
    };

    if (opts.jsonPath) {
      mkdirSync(dirname(opts.jsonPath), { recursive: true });
      writeFileSync(opts.jsonPath, `${JSON.stringify(report, null, 2)}\n`, 'utf8');
    }

    console.log('==============================================================================');
    console.log('Project Moonwater — Native CLI vs. @moonwater/wasm Local Zero-Upload Parity');
    console.log('Notice: Research & Component Conformance Demo ONLY (scientificValidation: not-provided)');
    console.log('==============================================================================');
    console.log(
      `Sealed WASM modules inspected: ${modules.length} (0 host imports verified on every module)`,
    );
    for (const item of [parityA, parityB]) {
      console.log(`\n[${item.label}]`);
      console.log(`  Recipe             : ${item.recipeId}@${item.recipeVersion} (sha256=${item.recipeSha256.slice(0, 16)}...)`);
      console.log(
        `  Streaming (WASM)   : ${item.streamedStepCount}/${item.totalSteps} steps via moonwater-stream-v1 ` +
          `[${item.streamedStepIds.join(', ')}] (${item.numWaves} execution wave(s))`,
      );
      console.log(
        `  Timing             : Native CLI ${item.cliElapsedMs.toFixed(2)} ms | @moonwater/wasm ${item.wasmElapsedMs.toFixed(2)} ms`,
      );
      console.log(
        `  Output Parity      : BYTE-FOR-BYTE IDENTICAL (${item.outputBytes} B, sha256=${item.outputSha256.slice(0, 16)}...)`,
      );
      console.log(
        '  ADR-0008 Receipt   : BYTE-FOR-BYTE IDENTICAL & verified offline via native `moonwater verify-receipt`',
      );
    }
    console.log('\nALL NATIVE CLI == @moonwater/wasm PARITY CHECKS PASSED.');
  } finally {
    rmSync(verifyDir, { recursive: true, force: true });
    if (ownsWorkDir) {
      rmSync(workDir, { recursive: true, force: true });
    }
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});

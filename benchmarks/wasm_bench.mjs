#!/usr/bin/env node
/**
 * Zero-dependency WebAssembly benchmark runner for `moonwater-abi-v1` and
 * `moonwater-abi-v2` modules.
 *
 * Separates cold compilation (`compileMs`), host-to-WASM framing + copy
 * (`copyInMs`), pure core execution (`executeMs`), and output copy + dealloc
 * (`copyOutMs`) per Constitution Article 9.
 *
 * Usage (single-input moonwater-abi-v1):
 *   node benchmarks/wasm_bench.mjs \
 *     --wasm target/wasm32-unknown-unknown/release/moonwater_seq_stats_wasm.wasm \
 *     --input /tmp/reads.fq \
 *     --config '{"format":"fastq"}' \
 *     --warmup 1 --reps 5 [--compile-reps 5] [--inner-iters 1]
 *
 * Usage (multi-input moonwater-abi-v2):
 *   node benchmarks/wasm_bench.mjs \
 *     --wasm target/wasm32-unknown-unknown/release/moonwater_bed_intersect_wasm.wasm \
 *     --input-port a=/tmp/a.bed --input-port b=/tmp/b.bed \
 *     --config '{"mode":"intersect"}' \
 *     --warmup 3 --reps 5 [--compile-reps 5] [--inner-iters 1]
 */

import { readFileSync } from 'node:fs';
import { performance } from 'node:perf_hooks';

function parseArgs(argv) {
  const opts = {
    wasm: null,
    input: null,
    inputPorts: new Map(),
    config: '{}',
    warmup: 1,
    reps: 5,
    compileReps: 5,
    innerIters: 1,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    switch (arg) {
      case '--wasm':
        opts.wasm = argv[++i];
        break;
      case '--input':
        opts.input = argv[++i];
        break;
      case '--input-port': {
        const spec = argv[++i];
        if (!spec) {
          throw new Error('--input-port requires <name>=<path>');
        }
        const eq = spec.indexOf('=');
        if (eq <= 0 || eq === spec.length - 1) {
          throw new Error(`invalid --input-port ${JSON.stringify(spec)} (expected <name>=<path>)`);
        }
        const portName = spec.slice(0, eq);
        const portPath = spec.slice(eq + 1);
        if (opts.inputPorts.has(portName)) {
          throw new Error(`duplicate --input-port ${JSON.stringify(portName)}`);
        }
        opts.inputPorts.set(portName, portPath);
        break;
      }
      case '--config':
        opts.config = argv[++i];
        break;
      case '--warmup':
        opts.warmup = Number.parseInt(argv[++i], 10);
        break;
      case '--reps':
        opts.reps = Number.parseInt(argv[++i], 10);
        break;
      case '--compile-reps':
        opts.compileReps = Number.parseInt(argv[++i], 10);
        break;
      case '--inner-iters':
        opts.innerIters = Number.parseInt(argv[++i], 10);
        break;
      default:
        throw new Error(`unknown option: ${arg}`);
    }
  }
  if (!opts.wasm) {
    throw new Error('--wasm is required');
  }
  if (opts.input && opts.inputPorts.size > 0) {
    throw new Error('cannot combine --input and --input-port');
  }
  if (!opts.input && opts.inputPorts.size === 0) {
    throw new Error('either --input or one or more --input-port <name>=<path> is required');
  }
  if (!(opts.reps >= 1 && opts.warmup >= 0 && opts.compileReps >= 1 && opts.innerIters >= 1)) {
    throw new Error('invalid repetition counts');
  }
  return opts;
}

function compareUtf8Bytes(left, right) {
  const len = Math.min(left.byteLength, right.byteLength);
  for (let i = 0; i < len; i += 1) {
    if (left[i] !== right[i]) return left[i] - right[i];
  }
  return left.byteLength - right.byteLength;
}

/**
 * Encode named input ports into the exact canonical little-endian
 * `moonwater-abi-v2` binary envelope (ADR-0007 / specs/types/moonwater-abi-v2.md).
 */
function encodeMoonwaterAbiV2Inputs(portEntries) {
  const sorted = [...portEntries].sort((a, b) => compareUtf8Bytes(a.nameBytes, b.nameBytes));
  let totalBytes = 4;
  for (const entry of sorted) {
    totalBytes += 4 + entry.nameBytes.byteLength + 4 + entry.dataBytes.byteLength;
  }
  const out = new Uint8Array(totalBytes);
  const view = new DataView(out.buffer);
  let offset = 0;
  view.setUint32(offset, sorted.length, true);
  offset += 4;
  for (const entry of sorted) {
    view.setUint32(offset, entry.nameBytes.byteLength, true);
    offset += 4;
    out.set(entry.nameBytes, offset);
    offset += entry.nameBytes.byteLength;
    view.setUint32(offset, entry.dataBytes.byteLength, true);
    offset += 4;
    out.set(entry.dataBytes, offset);
    offset += entry.dataBytes.byteLength;
  }
  return out;
}

function nsToMs(ns) {
  return Number(ns) / 1e6;
}

function summarize(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  const n = sorted.length;
  const quantile = (q) => {
    const pos = (n - 1) * q;
    const lo = Math.floor(pos);
    const hi = Math.ceil(pos);
    if (lo === hi) return sorted[lo];
    return sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo);
  };
  const median = quantile(0.5);
  const q1 = quantile(0.25);
  const q3 = quantile(0.75);
  const mean = sorted.reduce((acc, v) => acc + v, 0) / n;
  return {
    samplesMs: samples,
    medianMs: median,
    iqrMs: q3 - q1,
    minMs: sorted[0],
    maxMs: sorted[n - 1],
    meanMs: mean,
  };
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const wasmBytes = readFileSync(opts.wasm);
  const configBytes = Buffer.from(opts.config, 'utf8');
  const isMultiInput = opts.inputPorts.size > 0;

  let singleInputBytes = null;
  let multiPortEntries = null;
  let totalRawInputBytes = 0;

  if (isMultiInput) {
    const encoder = new TextEncoder();
    multiPortEntries = [];
    for (const [portName, portPath] of opts.inputPorts.entries()) {
      const dataBytes = readFileSync(portPath);
      totalRawInputBytes += dataBytes.byteLength;
      multiPortEntries.push({
        name: portName,
        nameBytes: encoder.encode(portName),
        dataBytes,
      });
    }
  } else {
    singleInputBytes = readFileSync(opts.input);
    totalRawInputBytes = singleInputBytes.byteLength;
  }

  // Measure cold WebAssembly.compile latency separately from execution.
  const compileSamples = [];
  let compiledMod = null;
  for (let i = 0; i < opts.compileReps; i++) {
    const t0 = process.hrtime.bigint();
    compiledMod = await WebAssembly.compile(wasmBytes);
    const t1 = process.hrtime.bigint();
    compileSamples.push(nsToMs(t1 - t0));
  }

  const imports = WebAssembly.Module.imports(compiledMod);
  if (imports.length !== 0) {
    throw new Error(`expected 0 WASM host imports, found ${imports.length}`);
  }

  const instance = await WebAssembly.instantiate(compiledMod, {});
  const exports = instance.exports;
  const abiVersion = exports.mw_abi_version();
  const expectedAbi = isMultiInput ? 2 : 1;
  if (abiVersion !== expectedAbi) {
    throw new Error(`unexpected mw_abi_version: ${abiVersion} (expected ${expectedAbi})`);
  }

  const runOnce = () => {
    const t0 = process.hrtime.bigint();
    const payload = isMultiInput
      ? encodeMoonwaterAbiV2Inputs(multiPortEntries)
      : singleInputBytes;
    const inputPtr = exports.mw_alloc(payload.byteLength);
    if (payload.byteLength > 0 && inputPtr === 0) {
      throw new Error('mw_alloc returned null for input buffer');
    }
    const configPtr = exports.mw_alloc(configBytes.length);
    if (configBytes.length > 0 && configPtr === 0) {
      throw new Error('mw_alloc returned null for config buffer');
    }
    if (payload.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, inputPtr, payload.byteLength).set(payload);
    }
    if (configBytes.length > 0) {
      new Uint8Array(exports.memory.buffer, configPtr, configBytes.length).set(configBytes);
    }
    const t1 = process.hrtime.bigint();
    const status = exports.mw_execute(inputPtr, payload.byteLength, configPtr, configBytes.length);
    const t2 = process.hrtime.bigint();
    const outLen = exports.mw_output_len();
    const outBytes = outLen > 0
      ? Buffer.from(new Uint8Array(exports.memory.buffer, exports.mw_output_ptr(), outLen))
      : Buffer.alloc(0);
    if (configBytes.length > 0) exports.mw_dealloc(configPtr, configBytes.length);
    if (payload.byteLength > 0) exports.mw_dealloc(inputPtr, payload.byteLength);
    const t3 = process.hrtime.bigint();
    if (status !== 0) {
      throw new Error(`mw_execute failed with status ${status}: ${outBytes.toString('utf8')}`);
    }
    return {
      copyInNs: t1 - t0,
      execNs: t2 - t1,
      copyOutNs: t3 - t2,
      outLen,
      envelopeBytes: payload.byteLength,
    };
  };

  // Warmup (verifies correctness / status 0 before timing).
  let lastOutLen = 0;
  let lastEnvelopeBytes = totalRawInputBytes;
  for (let w = 0; w < opts.warmup; w++) {
    for (let k = 0; k < opts.innerIters; k++) {
      const res = runOnce();
      lastOutLen = res.outLen;
      lastEnvelopeBytes = res.envelopeBytes;
    }
  }

  const copyInSamples = [];
  const execSamples = [];
  const copyOutSamples = [];
  const totalSamples = [];

  for (let r = 0; r < opts.reps; r++) {
    let copyInNs = 0n;
    let execNs = 0n;
    let copyOutNs = 0n;
    for (let k = 0; k < opts.innerIters; k++) {
      const res = runOnce();
      copyInNs += res.copyInNs;
      execNs += res.execNs;
      copyOutNs += res.copyOutNs;
      lastOutLen = res.outLen;
      lastEnvelopeBytes = res.envelopeBytes;
    }
    const ciMs = nsToMs(copyInNs) / opts.innerIters;
    const exMs = nsToMs(execNs) / opts.innerIters;
    const coMs = nsToMs(copyOutNs) / opts.innerIters;
    copyInSamples.push(ciMs);
    execSamples.push(exMs);
    copyOutSamples.push(coMs);
    totalSamples.push(ciMs + exMs + coMs);
  }

  const execSummary = summarize(execSamples);
  const totalSummary = summarize(totalSamples);
  const inputMB = totalRawInputBytes / 1e6;

  const result = {
    abiVersion,
    wasmBytes: wasmBytes.length,
    hostImports: imports.length,
    wasmLinearMemoryBytes: exports.memory.buffer.byteLength,
    inputBytes: totalRawInputBytes,
    envelopeBytes: lastEnvelopeBytes,
    outputBytes: lastOutLen,
    innerIters: opts.innerIters,
    warmup: opts.warmup,
    reps: opts.reps,
    compile: summarize(compileSamples),
    copyIn: summarize(copyInSamples),
    execute: execSummary,
    copyOut: summarize(copyOutSamples),
    total: totalSummary,
    executeThroughputMBs: execSummary.medianMs > 0 ? inputMB / (execSummary.medianMs / 1e3) : null,
    totalThroughputMBs: totalSummary.medianMs > 0 ? inputMB / (totalSummary.medianMs / 1e3) : null,
    clockSource: `node ${process.version} process.hrtime.bigint (${typeof performance.now})`,
  };

  process.stdout.write(`${JSON.stringify(result)}\n`);
}

main().catch((err) => {
  console.error(err?.stack ?? String(err));
  process.exit(1);
});

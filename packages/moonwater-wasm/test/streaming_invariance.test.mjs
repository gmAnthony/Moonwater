import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';

import {
  MoonwaterWasmError,
  buildToolReceipt,
  canonicalJson,
  encodeMultiInputs,
  inspectMoonwaterModule,
  parseReceiptJson,
  runMoonwaterTool,
  sha256Hex,
} from '../dist/index.js';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const catalogDir = join(repoRoot, 'web/public/catalog');

const snapshot = JSON.parse(readFileSync(join(catalogDir, 'snapshot.json'), 'utf8'));
const documents = JSON.parse(readFileSync(join(catalogDir, 'documents.json'), 'utf8'));

function readCatalogAsset(relPath) {
  const buf = readFileSync(join(catalogDir, relPath));
  return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
}

/**
 * Deterministic SplitMix64 PRNG using BigInt (zero external dependencies).
 */
class SplitMix64 {
  constructor(seed) {
    this.state = BigInt.asUintN(64, seed);
  }

  nextU64() {
    this.state = BigInt.asUintN(64, this.state + 0x9e3779b97f4a7c15n);
    let z = this.state;
    z = BigInt.asUintN(64, (z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n);
    z = BigInt.asUintN(64, (z ^ (z >> 27n)) * 0x94d049bb133111ebn);
    return BigInt.asUintN(64, z ^ (z >> 31n));
  }

  nextInt(upperExclusive) {
    if (upperExclusive <= 0) return 0;
    return Number(this.nextU64() % BigInt(upperExclusive));
  }

  randomBytes(length) {
    const out = new Uint8Array(length);
    let i = 0;
    while (i < length) {
      let word = this.nextU64();
      const take = Math.min(8, length - i);
      for (let b = 0; b < take; b += 1) {
        out[i + b] = Number((word >> BigInt(b * 8)) & 0xffn);
      }
      i += take;
    }
    return out;
  }

  mutate(seedBytes, count) {
    const out = new Uint8Array(seedBytes);
    if (out.byteLength === 0) return out;
    for (let k = 0; k < count; k += 1) {
      const idx = this.nextInt(out.byteLength);
      const op = this.nextInt(5);
      if (op === 0) {
        out[idx] ^= 1 << this.nextInt(8);
      } else if (op === 1) {
        out[idx] = this.nextInt(256);
      } else if (op === 2) {
        out[idx] = 0xff;
      } else if (op === 3) {
        out[idx] = 0x00;
      } else {
        out[idx] = 0x0a;
      }
    }
    return out;
  }
}

/**
 * Execute a compiled Moonwater WASM module through its single-shot `mw_execute`
 * export (`moonwater-abi-v1` or `moonwater-abi-v2`), bypassing `moonwater-stream-v1`,
 * and produce the corresponding ADR-0008 tool receipt with matching port keys.
 */
async function runSingleShotMwExecute({
  compiled,
  tool,
  portOrder,
  inputsByPort,
  config,
}) {
  const instance = await WebAssembly.instantiate(compiled, {});
  const exports = instance.exports;
  const abiVersion = exports.mw_abi_version();
  assert.ok(abiVersion === 1 || abiVersion === 2, `unexpected ABI version ${abiVersion}`);

  const inputDigests = {};
  let payloadBytes;
  if (abiVersion === 1) {
    assert.equal(portOrder.length, 1);
    const port = portOrder[0];
    payloadBytes = inputsByPort[port];
    inputDigests[port] = {
      bytes: payloadBytes.byteLength,
      sha256: sha256Hex(payloadBytes),
    };
  } else {
    const sortedPorts = Object.keys(inputsByPort).sort();
    for (const port of sortedPorts) {
      const data = inputsByPort[port];
      inputDigests[port] = {
        bytes: data.byteLength,
        sha256: sha256Hex(data),
      };
    }
    payloadBytes = encodeMultiInputs(inputsByPort);
  }

  const encoder = new TextEncoder();
  const configBytes = encoder.encode(canonicalJson(config));

  const payloadPtr = payloadBytes.byteLength > 0 ? exports.mw_alloc(payloadBytes.byteLength) : 0;
  let configPtr = 0;
  try {
    configPtr = configBytes.byteLength > 0 ? exports.mw_alloc(configBytes.byteLength) : 0;
    if (payloadBytes.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, payloadPtr, payloadBytes.byteLength).set(payloadBytes);
    }
    if (configBytes.byteLength > 0) {
      new Uint8Array(exports.memory.buffer, configPtr, configBytes.byteLength).set(configBytes);
    }

    const status = exports.mw_execute(
      payloadPtr,
      payloadBytes.byteLength,
      configPtr,
      configBytes.byteLength,
    );
    const outLen = exports.mw_output_len();
    const outPtr = outLen > 0 ? exports.mw_output_ptr() : 0;
    const outputBytes =
      outLen > 0 ? new Uint8Array(exports.memory.buffer, outPtr, outLen).slice() : new Uint8Array(0);
    assert.equal(
      status,
      0,
      `single-shot mw_execute failed for ${tool.id}@${tool.version} (status=${status}): ${new TextDecoder().decode(outputBytes)}`,
    );

    const outputDigest = {
      bytes: outputBytes.byteLength,
      sha256: sha256Hex(outputBytes),
    };
    const receiptJson = buildToolReceipt({
      tool,
      config,
      decompress: null,
      inputs: inputDigests,
      output: outputDigest,
    });
    return {
      outputBytes,
      outputDigest,
      inputDigests,
      receiptJson,
      receiptSha256: sha256Hex(encoder.encode(receiptJson)),
    };
  } finally {
    if (configPtr !== 0 && configBytes.byteLength > 0) {
      exports.mw_dealloc(configPtr, configBytes.byteLength);
    }
    if (payloadPtr !== 0 && payloadBytes.byteLength > 0) {
      exports.mw_dealloc(payloadPtr, payloadBytes.byteLength);
    }
  }
}

// Discover all sealed tools, WASM artifacts, and first passing golden examples from catalog JSON.
const wasmArtifacts = snapshot.artifacts.filter(
  (a) => a.asset && typeof a.asset.path === 'string' && a.asset.path.endsWith('.wasm'),
);
const examplesByTool = new Map();
for (const ex of snapshot.examples) {
  if (!ex.expected) continue;
  const key = `${ex.subject.id}@${ex.subject.version}`;
  if (!examplesByTool.has(key)) {
    examplesByTool.set(key, ex);
  }
}

function loadExampleInputs(ex, portOrder) {
  const inputsByPort = {};
  if (ex.inputs && typeof ex.inputs === 'object') {
    for (const [port, asset] of Object.entries(ex.inputs)) {
      if (Array.isArray(asset)) {
        inputsByPort[port] = asset.map((item) => readCatalogAsset(item.path));
      } else {
        inputsByPort[port] = readCatalogAsset(asset.path);
      }
    }
  } else if (ex.input && typeof ex.input === 'object') {
    assert.equal(
      portOrder.length,
      1,
      `example ${ex.id} uses single input, expected 1 port, got [${portOrder.join(', ')}]`,
    );
    inputsByPort[portOrder[0]] = readCatalogAsset(ex.input.path);
  } else {
    throw new Error(`example ${ex.id} missing input/inputs`);
  }
  return inputsByPort;
}

describe('Moonwater sealed catalog WASM zero-host-import & streaming invariance suite', () => {
  it('verifies all 44 sealed WASM artifacts have 0 host imports, exact SHA-256, and catalog parity', async () => {
    assert.equal(snapshot.tools.length, 44, 'expected 44 tools in snapshot.json');
    assert.equal(documents.toolIndex.length, 44, 'expected 44 tools in documents.json');
    assert.equal(wasmArtifacts.length, 44, 'expected 44 sealed .wasm artifacts in snapshot.json');

    let streamingCount = 0;
    for (const artifact of wasmArtifacts) {
      const wasmBytes = readCatalogAsset(artifact.asset.path);
      const info = await inspectMoonwaterModule(wasmBytes);
      assert.equal(
        info.importCount,
        0,
        `${artifact.subject.id}@${artifact.subject.version} MUST have 0 host imports`,
      );
      assert.equal(
        info.sha256,
        artifact.asset.sha256,
        `SHA-256 mismatch for ${artifact.asset.path}`,
      );
      assert.ok(
        info.abiVersion === 1 || info.abiVersion === 2 || info.streamAbiVersion === 2,
        `unexpected ABI version for ${artifact.subject.id}: abiVersion=${String(info.abiVersion)} streamAbiVersion=${String(info.streamAbiVersion)}`,
      );
      if (info.supportsStreaming) {
        streamingCount += 1;
        assert.ok(
          Array.isArray(info.streamPortOrder) && info.streamPortOrder.length >= 1,
          `streaming tool ${artifact.subject.id} must report non-empty streamPortOrder`,
        );
      }
    }
    assert.equal(streamingCount, 34, 'expected exactly 34 streaming WASM tools (33 stream-v1 + 1 stream-v2)');
  });

  it('proves extreme chunk-boundary invariance (1 B, 7 B, 67 B, default) for all 34 streaming WASMs', async () => {
    const encoder = new TextEncoder();
    const streamingArtifacts = [];

    for (const artifact of wasmArtifacts) {
      const wasmBytes = readCatalogAsset(artifact.asset.path);
      const info = await inspectMoonwaterModule(wasmBytes);
      if (info.supportsStreaming) {
        streamingArtifacts.push({ artifact, wasmBytes, info });
      }
    }
    assert.equal(streamingArtifacts.length, 34);

    const chunkSizes = [1, 7, 67, undefined];

    for (const { artifact, wasmBytes, info } of streamingArtifacts) {
      const toolKey = `${artifact.subject.id}@${artifact.subject.version}`;
      const example = examplesByTool.get(toolKey);
      assert.ok(example, `missing passing golden example for streaming tool ${toolKey}`);

      const portOrder = info.streamPortOrder;
      const inputsByPort = loadExampleInputs(example, portOrder);
      const expectedBytes = readCatalogAsset(example.expected.path);
      const config = example.config ?? {};
      const compiled = await WebAssembly.compile(wasmBytes);

      // 1. Single-shot mw_execute baseline (for stream-v1 modules that also export abi-v1/v2)
      let baseline = null;
      if (info.abiVersion === 1 || info.abiVersion === 2) {
        baseline = await runSingleShotMwExecute({
          compiled,
          tool: artifact.subject,
          portOrder,
          inputsByPort,
          config,
        });
        assert.deepEqual(
          baseline.outputBytes,
          expectedBytes,
          `${toolKey} single-shot mw_execute output diverged from golden ${example.expected.path}`,
        );
      }

      // 2. Streaming runs across prime chunk sizes (1, 7, 67) and default chunk size
      for (const chunkBytes of chunkSizes) {
        const runOpts = {
          module: compiled,
          tool: artifact.subject,
          inputs: inputsByPort,
          config,
          ...(chunkBytes !== undefined ? { chunkBytes } : {}),
        };
        const res = await runMoonwaterTool(runOpts);
        assert.equal(res.streamed, true, `${toolKey} expected streamed=true`);
        assert.deepEqual(res.portOrder, portOrder);
        assert.ok(res.outputBytes, `${toolKey} expected inline outputBytes for golden fixture`);
        assert.deepEqual(
          res.outputBytes,
          expectedBytes,
          `${toolKey} output bytes diverged at chunkBytes=${String(chunkBytes)} vs golden`,
        );
        assert.ok(res.receiptJson, `${toolKey} expected receiptJson`);
        const streamReceiptSha = sha256Hex(encoder.encode(res.receiptJson));
        if (baseline === null) {
          baseline = {
            outputBytes: res.outputBytes,
            outputDigest: res.outputDigest,
            receiptJson: res.receiptJson,
            receiptSha256: streamReceiptSha,
          };
        } else {
          assert.deepEqual(
            res.outputBytes,
            baseline.outputBytes,
            `${toolKey} output bytes diverged at chunkBytes=${String(chunkBytes)} vs baseline`,
          );
          assert.deepEqual(
            res.outputDigest,
            baseline.outputDigest,
            `${toolKey} outputDigest diverged at chunkBytes=${String(chunkBytes)}`,
          );
          assert.equal(
            streamReceiptSha,
            baseline.receiptSha256,
            `${toolKey} ADR-0008 receipt SHA-256 diverged at chunkBytes=${String(chunkBytes)} vs baseline`,
          );
          assert.equal(res.receiptJson, baseline.receiptJson);
        }
      }
    }
  });

  it('enforces adversarial zero-trap guarantee across all 34 streaming WASMs and recovers cleanly', async () => {
    const rng = new SplitMix64(0x2026_1214_57EE_A111n);
    const invalidUtf8 = new Uint8Array([0xff, 0xfe, 0x80, 0x81, 0xc0, 0xaf, 0xed, 0xa0, 0x80, 0x00]);
    const streamingArtifacts = [];

    for (const artifact of wasmArtifacts) {
      const wasmBytes = readCatalogAsset(artifact.asset.path);
      const info = await inspectMoonwaterModule(wasmBytes);
      if (info.supportsStreaming) {
        streamingArtifacts.push({ artifact, wasmBytes, info });
      }
    }
    assert.equal(streamingArtifacts.length, 34);

    for (const { artifact, wasmBytes, info } of streamingArtifacts) {
      const toolKey = `${artifact.subject.id}@${artifact.subject.version}`;
      const example = examplesByTool.get(toolKey);
      assert.ok(example, `missing passing example for ${toolKey}`);

      const portOrder = info.streamPortOrder;
      const validInputs = loadExampleInputs(example, portOrder);
      const expectedBytes = readCatalogAsset(example.expected.path);
      const config = example.config ?? {};
      const compiled = await WebAssembly.compile(wasmBytes);

      const mapPortInput = (port, transform) => {
        const val = validInputs[port];
        if (Array.isArray(val)) {
          return val.map((item) => transform(item));
        }
        return transform(val);
      };

      // Build deterministic adversarial input payloads for each streaming tool:
      // 1. Empty 0-byte payload on all ports
      // 2. Invalid UTF-8 bytes on all ports
      // 3. Truncated valid payloads (first half / first 5 bytes)
      // 4. Deterministic bit-flipped/mutated copies of the valid payload
      // 5. Pure random bytes (64 B and 257 B)
      const adversarialRuns = [
        {
          label: 'empty',
          inputs: Object.fromEntries(portOrder.map((p) => [p, mapPortInput(p, () => new Uint8Array(0))])),
        },
        {
          label: 'invalid_utf8',
          inputs: Object.fromEntries(portOrder.map((p) => [p, mapPortInput(p, () => invalidUtf8)])),
        },
        {
          label: 'truncated_prefix',
          inputs: Object.fromEntries(
            portOrder.map((p) => [p, mapPortInput(p, (b) => b.subarray(0, Math.min(5, b.byteLength)))]),
          ),
        },
        {
          label: 'truncated_half',
          inputs: Object.fromEntries(
            portOrder.map((p) => [p, mapPortInput(p, (b) => b.subarray(0, Math.floor(b.byteLength / 2)))]),
          ),
        },
        {
          label: 'mutated_1',
          inputs: Object.fromEntries(portOrder.map((p) => [p, mapPortInput(p, (b) => rng.mutate(b, 4))])),
        },
        {
          label: 'mutated_2',
          inputs: Object.fromEntries(portOrder.map((p) => [p, mapPortInput(p, (b) => rng.mutate(b, 12))])),
        },
        {
          label: 'random_64',
          inputs: Object.fromEntries(portOrder.map((p) => [p, mapPortInput(p, () => rng.randomBytes(64))])),
        },
        {
          label: 'random_257',
          inputs: Object.fromEntries(portOrder.map((p) => [p, mapPortInput(p, () => rng.randomBytes(257))])),
        },
      ];

      for (const adv of adversarialRuns) {
        try {
          await runMoonwaterTool({
            module: compiled,
            tool: artifact.subject,
            inputs: adv.inputs,
            config,
            chunkBytes: 7,
          });
        } catch (err) {
          assert.ok(
            err instanceof MoonwaterWasmError,
            `${toolKey} (${adv.label}) threw non-MoonwaterWasmError: ${String(err)}`,
          );
          assert.notEqual(
            err.kind,
            'trap',
            `${toolKey} (${adv.label}) TRAPPED in WebAssembly: ${err.message}`,
          );
          assert.notEqual(
            err.kind,
            'host_imports_forbidden',
            `${toolKey} (${adv.label}) unexpected host_imports_forbidden`,
          );
          assert.notEqual(
            err.kind,
            'preparation',
            `${toolKey} (${adv.label}) unexpected preparation error: ${err.message}`,
          );
          assert.ok(
            err.status === 2 || err.status === 3 || err.status === 4,
            `${toolKey} (${adv.label}) expected clean status in {2=input,3=config,4=limit}, got status=${String(err.status)} kind=${err.kind} msg=${err.message}`,
          );
        }
      }

      // Verify the compiled module still executes cleanly on a valid run after adversarial inputs.
      const clean = await runMoonwaterTool({
        module: compiled,
        tool: artifact.subject,
        inputs: validInputs,
        config,
        chunkBytes: 13,
      });
      assert.equal(clean.streamed, true);
      assert.deepEqual(
        clean.outputBytes,
        expectedBytes,
        `${toolKey} failed clean recovery run after adversarial suite`,
      );
    }
  });

  it('streams per-port lockstep gzip/BGZF decompression on fastq-pair-check, vcf-bed-intersect, and redact with ADR-0008 receipts', async () => {
    const artifactFor = (toolId) => {
      const art = wasmArtifacts.find((a) => a.subject.id === toolId);
      assert.ok(art, `missing wasm artifact for ${toolId}`);
      return art;
    };
    const gzModule = await WebAssembly.compile(readCatalogAsset(artifactFor('moonwater.gzip-decompress').asset.path));

    // 1. Multi-input fastq-pair-check with BOTH r1.fastq.gz + r2.fastq.gz streamed via Blob handles
    const pairArt = artifactFor('moonwater.fastq-pair-check');
    const pairEx = examplesByTool.get(`${pairArt.subject.id}@${pairArt.subject.version}`);
    const pairMod = await WebAssembly.compile(readCatalogAsset(pairArt.asset.path));
    const r1Plain = readCatalogAsset(pairEx.inputs.r1.path);
    const r2Plain = readCatalogAsset(pairEx.inputs.r2.path);
    const r1Gz = new Uint8Array(gzipSync(r1Plain));
    const r2Gz = new Uint8Array(gzipSync(r2Plain));
    const pairExpected = readCatalogAsset(pairEx.expected.path);

    const pairRes = await runMoonwaterTool({
      module: pairMod,
      tool: pairArt.subject,
      inputs: {
        r1: new Blob([r1Gz]),
        r2: new Blob([r2Gz]),
      },
      config: pairEx.config,
      chunkBytes: 17,
      decompress: { r1: 'gzip', r2: 'gzip' },
      gzipDecompressModule: gzModule,
    });
    assert.equal(pairRes.streamed, true);
    assert.deepEqual(pairRes.outputBytes, pairExpected);
    assert.equal(pairRes.inputDigests.r1.bytes, r1Gz.byteLength);
    assert.equal(pairRes.inputDigests.r1.sha256, sha256Hex(r1Gz));
    assert.equal(pairRes.inputDigests.r2.bytes, r2Gz.byteLength);
    assert.equal(pairRes.inputDigests.r2.sha256, sha256Hex(r2Gz));
    const parsedPairReceipt = parseReceiptJson(pairRes.receiptJson);
    assert.equal(parsedPairReceipt.ok, true);
    assert.deepEqual(parsedPairReceipt.receipt.decompress, { r1: 'gzip', r2: 'gzip' });

    // 2. Mixed compressed/plain multi-input vcf-bed-intersect (variants.vcf.gz + plain regions.bed)
    const vbiArt = artifactFor('moonwater.vcf-bed-intersect');
    const vbiEx = examplesByTool.get(`${vbiArt.subject.id}@${vbiArt.subject.version}`);
    const vbiMod = await WebAssembly.compile(readCatalogAsset(vbiArt.asset.path));
    const variantsPlain = readCatalogAsset(vbiEx.inputs.variants.path);
    const regionsPlain = readCatalogAsset(vbiEx.inputs.regions.path);
    const variantsGz = new Uint8Array(gzipSync(variantsPlain));
    const vbiExpected = readCatalogAsset(vbiEx.expected.path);

    const vbiRes = await runMoonwaterTool({
      module: vbiMod,
      tool: vbiArt.subject,
      inputs: {
        variants: new Blob([variantsGz]),
        regions: regionsPlain,
      },
      config: vbiEx.config,
      chunkBytes: 19,
      decompress: { variants: 'gzip' },
      gzipDecompressModule: gzModule,
    });
    assert.equal(vbiRes.streamed, true);
    assert.deepEqual(vbiRes.outputBytes, vbiExpected);
    assert.equal(vbiRes.inputDigests.variants.sha256, sha256Hex(variantsGz));
    assert.equal(vbiRes.inputDigests.regions.sha256, sha256Hex(regionsPlain));
    const parsedVbiReceipt = parseReceiptJson(vbiRes.receiptJson);
    assert.equal(parsedVbiReceipt.ok, true);
    assert.deepEqual(parsedVbiReceipt.receipt.decompress, { variants: 'gzip' });

    // 3. Single-input streaming moonwater.redact on .fastq.gz
    const redactArt = artifactFor('moonwater.redact');
    const redactEx = examplesByTool.get(`${redactArt.subject.id}@${redactArt.subject.version}`);
    const redactMod = await WebAssembly.compile(readCatalogAsset(redactArt.asset.path));
    const redactPlain = readCatalogAsset(redactEx.input.path);
    const redactGz = new Uint8Array(gzipSync(redactPlain));
    const redactExpected = readCatalogAsset(redactEx.expected.path);

    const redactRes = await runMoonwaterTool({
      module: redactMod,
      tool: redactArt.subject,
      input: new Blob([redactGz]),
      config: redactEx.config,
      chunkBytes: 13,
      decompress: 'gzip',
      gzipDecompressModule: gzModule,
    });
    assert.equal(redactRes.streamed, true);
    assert.deepEqual(redactRes.outputBytes, redactExpected);
    assert.equal(redactRes.inputDigests.input.sha256, sha256Hex(redactGz));
    const parsedRedactReceipt = parseReceiptJson(redactRes.receiptJson);
    assert.equal(parsedRedactReceipt.ok, true);
    assert.equal(parsedRedactReceipt.receipt.decompress, 'gzip');

    // 4. Fail-closed config error when decompress references an unknown port
    await assert.rejects(
      () =>
        runMoonwaterTool({
          module: pairMod,
          inputs: { r1: r1Gz, r2: r2Gz },
          config: pairEx.config,
          decompress: { bogus: 'gzip' },
          gzipDecompressModule: gzModule,
        }),
      (err) => err instanceof MoonwaterWasmError && err.kind === 'config' && err.status === 3,
    );
  });
});

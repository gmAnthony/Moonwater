import { createHash } from 'node:crypto';
import { execSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildDevFixtures } from './catalog/dev-fixtures.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');

const RELEASE_SNAPSHOT_ID = 'v1.7.0';
const RELEASE_PUBLISHED_AT = '2026-12-20T07:00:00.000Z';
const DEV_FIXTURE_SNAPSHOT_ID = 'dev-2026-12-08';
const DEV_FIXTURE_PUBLISHED_AT = '2026-12-08T14:40:00.000Z';

function sha256(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function canonicalJson(value) {
  if (value === null) return 'null';
  if (typeof value === 'string') return JSON.stringify(value);
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  if (typeof value === 'number') {
    if (!Number.isSafeInteger(value)) throw new Error(`non-integer number ${value}`);
    return String(value);
  }
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(',')}]`;
  if (typeof value === 'object') {
    const keys = Object.keys(value).sort();
    return `{${keys.map((key) => `${JSON.stringify(key)}:${canonicalJson(value[key])}`).join(',')}}`;
  }
  throw new Error('unsupported canonical value');
}

function asset(path, body, mediaType, redistribution, licenseRef) {
  const bytes = Buffer.isBuffer(body) ? body : Buffer.from(body);
  return {
    path,
    sha256: sha256(bytes),
    bytes: bytes.length,
    mediaType,
    redistribution,
    ...(licenseRef ? { licenseRef } : {}),
    body: bytes,
  };
}

function published(record) {
  const { body: _body, ...rest } = record;
  return rest;
}

async function runMoonwaterAbiV1(wasm, input, config) {
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const exports = instance.exports;
  if (exports.mw_abi_version() !== 1) {
    throw new Error(`unexpected mw_abi_version ${exports.mw_abi_version()}`);
  }
  const inputBytes = Buffer.isBuffer(input) ? input : Buffer.from(input);
  const configBytes = Buffer.from(canonicalJson(config));
  const inputPtr = exports.mw_alloc(inputBytes.length);
  const configPtr = exports.mw_alloc(configBytes.length);
  if (inputBytes.length > 0) {
    new Uint8Array(exports.memory.buffer, inputPtr, inputBytes.length).set(inputBytes);
  }
  if (configBytes.length > 0) {
    new Uint8Array(exports.memory.buffer, configPtr, configBytes.length).set(configBytes);
  }
  const status = exports.mw_execute(inputPtr, inputBytes.length, configPtr, configBytes.length);
  const outLen = exports.mw_output_len();
  const output = outLen > 0
    ? Buffer.from(new Uint8Array(exports.memory.buffer, exports.mw_output_ptr(), outLen))
    : Buffer.alloc(0);
  if (configBytes.length > 0) exports.mw_dealloc(configPtr, configBytes.length);
  if (inputBytes.length > 0) exports.mw_dealloc(inputPtr, inputBytes.length);
  return { status, output };
}

function encodeMoonwaterAbiV2Inputs(namedInputs) {
  const entries = Object.entries(namedInputs).map(([name, raw]) => {
    if (!name) throw new Error('moonwater-abi-v2 port name must not be empty');
    const nameBytes = Buffer.from(name, 'utf8');
    const dataBytes = Buffer.isBuffer(raw) ? raw : Buffer.from(raw);
    return { name, nameBytes, dataBytes };
  });
  entries.sort((left, right) => Buffer.compare(left.nameBytes, right.nameBytes));
  let totalBytes = 4;
  for (let i = 0; i < entries.length; i += 1) {
    if (i > 0 && entries[i - 1].name === entries[i].name) {
      throw new Error(`duplicate moonwater-abi-v2 port ${entries[i].name}`);
    }
    totalBytes += 4 + entries[i].nameBytes.length + 4 + entries[i].dataBytes.length;
  }
  const out = Buffer.allocUnsafe(totalBytes);
  let offset = 0;
  out.writeUInt32LE(entries.length, offset);
  offset += 4;
  for (const entry of entries) {
    out.writeUInt32LE(entry.nameBytes.length, offset);
    offset += 4;
    entry.nameBytes.copy(out, offset);
    offset += entry.nameBytes.length;
    out.writeUInt32LE(entry.dataBytes.length, offset);
    offset += 4;
    entry.dataBytes.copy(out, offset);
    offset += entry.dataBytes.length;
  }
  return out;
}

async function runMoonwaterAbiV2(wasm, namedInputs, config) {
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const exports = instance.exports;
  if (exports.mw_abi_version() !== 2) {
    throw new Error(`unexpected mw_abi_version ${exports.mw_abi_version()} (expected 2)`);
  }
  const inputsEnvelope = encodeMoonwaterAbiV2Inputs(namedInputs);
  const configBytes = Buffer.from(canonicalJson(config));
  const inputsPtr = exports.mw_alloc(inputsEnvelope.length);
  const configPtr = exports.mw_alloc(configBytes.length);
  if (inputsEnvelope.length > 0) {
    new Uint8Array(exports.memory.buffer, inputsPtr, inputsEnvelope.length).set(inputsEnvelope);
  }
  if (configBytes.length > 0) {
    new Uint8Array(exports.memory.buffer, configPtr, configBytes.length).set(configBytes);
  }
  const status = exports.mw_execute(inputsPtr, inputsEnvelope.length, configPtr, configBytes.length);
  const outLen = exports.mw_output_len();
  const output = outLen > 0
    ? Buffer.from(new Uint8Array(exports.memory.buffer, exports.mw_output_ptr(), outLen))
    : Buffer.alloc(0);
  if (configBytes.length > 0) exports.mw_dealloc(configPtr, configBytes.length);
  if (inputsEnvelope.length > 0) exports.mw_dealloc(inputsPtr, inputsEnvelope.length);
  return { status, output };
}

async function runMoonwaterStreamV2(wasm, namedInputs, config, chunkSize = 65536) {
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const exports = instance.exports;
  if (exports.mw_stream_abi_version() !== 2) {
    throw new Error(`unexpected mw_stream_abi_version ${exports.mw_stream_abi_version()} (expected 2)`);
  }
  const readOut = () => {
    const outLen = exports.mw_output_len();
    return outLen > 0
      ? Buffer.from(new Uint8Array(exports.memory.buffer, exports.mw_output_ptr(), outLen))
      : Buffer.alloc(0);
  };
  if (exports.mw_stream_port_specs() !== 0) {
    throw new Error(`mw_stream_port_specs failed: ${readOut().toString('utf8')}`);
  }
  const portSpecs = JSON.parse(readOut().toString('utf8'));
  const configBytes = Buffer.from(canonicalJson(config));
  const metaBytes = Buffer.from('{}');
  const configPtr = exports.mw_alloc(configBytes.length);
  const metaPtr = exports.mw_alloc(metaBytes.length);
  if (configBytes.length > 0) new Uint8Array(exports.memory.buffer, configPtr, configBytes.length).set(configBytes);
  if (metaBytes.length > 0) new Uint8Array(exports.memory.buffer, metaPtr, metaBytes.length).set(metaBytes);
  const beginStatus = exports.mw_stream_begin(configPtr, configBytes.length, metaPtr, metaBytes.length);
  if (metaBytes.length > 0) exports.mw_dealloc(metaPtr, metaBytes.length);
  if (configBytes.length > 0) exports.mw_dealloc(configPtr, configBytes.length);
  if (beginStatus !== 0) {
    return { status: beginStatus, output: readOut() };
  }

  const outChunks = [];
  for (const spec of portSpecs) {
    const portBytes = Buffer.from(spec.name, 'utf8');
    const portPtr = exports.mw_alloc(portBytes.length);
    new Uint8Array(exports.memory.buffer, portPtr, portBytes.length).set(portBytes);
    try {
      const raw = namedInputs[spec.name];
      const items = spec.variadic ? (Array.isArray(raw) ? raw : [raw]) : [raw];
      for (const item of items) {
        const bytes = Buffer.isBuffer(item) ? item : Buffer.from(item);
        for (let offset = 0; offset < bytes.length; offset += chunkSize) {
          const slice = bytes.subarray(offset, Math.min(bytes.length, offset + chunkSize));
          const chunkPtr = exports.mw_alloc(slice.length);
          new Uint8Array(exports.memory.buffer, chunkPtr, slice.length).set(slice);
          const pushStatus = exports.mw_stream_push(portPtr, portBytes.length, chunkPtr, slice.length);
          exports.mw_dealloc(chunkPtr, slice.length);
          if (pushStatus !== 0) return { status: pushStatus, output: readOut() };
          const emitted = readOut();
          if (emitted.length > 0) outChunks.push(emitted);
        }
        if (spec.variadic) {
          const itemStatus = exports.mw_stream_end_item(portPtr, portBytes.length);
          if (itemStatus !== 0) return { status: itemStatus, output: readOut() };
          const emitted = readOut();
          if (emitted.length > 0) outChunks.push(emitted);
        }
      }
      const endPortStatus = exports.mw_stream_end_port(portPtr, portBytes.length);
      if (endPortStatus !== 0) return { status: endPortStatus, output: readOut() };
      const emitted = readOut();
      if (emitted.length > 0) outChunks.push(emitted);
    } finally {
      exports.mw_dealloc(portPtr, portBytes.length);
    }
  }
  const finishStatus = exports.mw_stream_finish();
  if (finishStatus !== 0) return { status: finishStatus, output: readOut() };
  const emitted = readOut();
  if (emitted.length > 0) outChunks.push(emitted);
  return { status: 0, output: Buffer.concat(outChunks) };
}

async function runMoonwaterStreamV1(wasm, inputsByPort, config, chunkSize = 17) {
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const exports = instance.exports;
  if (exports.mw_stream_abi_version() !== 1) {
    throw new Error(`unexpected mw_stream_abi_version ${exports.mw_stream_abi_version()} (expected 1)`);
  }
  const readOut = () => {
    const outLen = exports.mw_output_len();
    return outLen > 0
      ? Buffer.from(new Uint8Array(exports.memory.buffer, exports.mw_output_ptr(), outLen))
      : Buffer.alloc(0);
  };
  if (exports.mw_stream_port_order() !== 0) {
    throw new Error(`mw_stream_port_order failed: ${readOut().toString('utf8')}`);
  }
  const portOrder = JSON.parse(readOut().toString('utf8'));
  const configBytes = Buffer.from(canonicalJson(config));
  const metaBytes = Buffer.from('{}');
  const configPtr = exports.mw_alloc(configBytes.length);
  const metaPtr = exports.mw_alloc(metaBytes.length);
  if (configBytes.length > 0) new Uint8Array(exports.memory.buffer, configPtr, configBytes.length).set(configBytes);
  if (metaBytes.length > 0) new Uint8Array(exports.memory.buffer, metaPtr, metaBytes.length).set(metaBytes);
  const beginStatus = exports.mw_stream_begin(configPtr, configBytes.length, metaPtr, metaBytes.length);
  if (metaBytes.length > 0) exports.mw_dealloc(metaPtr, metaBytes.length);
  if (configBytes.length > 0) exports.mw_dealloc(configPtr, configBytes.length);
  if (beginStatus !== 0) {
    return { status: beginStatus, output: readOut() };
  }

  const outChunks = [];
  const pushAndDrain = (portPtr, portLen, slice) => {
    if (slice.length === 0) {
      const pushStatus = exports.mw_stream_push(portPtr, portLen, 0, 0);
      if (pushStatus !== 0) return { status: pushStatus, output: readOut() };
      const emitted = readOut();
      if (emitted.length > 0) outChunks.push(emitted);
      return null;
    }
    const chunkPtr = exports.mw_alloc(slice.length);
    new Uint8Array(exports.memory.buffer, chunkPtr, slice.length).set(slice);
    const pushStatus = exports.mw_stream_push(portPtr, portLen, chunkPtr, slice.length);
    exports.mw_dealloc(chunkPtr, slice.length);
    if (pushStatus !== 0) return { status: pushStatus, output: readOut() };
    const emitted = readOut();
    if (emitted.length > 0) outChunks.push(emitted);
    return null;
  };

  for (const portName of portOrder) {
    const portBytes = Buffer.from(portName, 'utf8');
    const portPtr = exports.mw_alloc(portBytes.length);
    new Uint8Array(exports.memory.buffer, portPtr, portBytes.length).set(portBytes);
    try {
      const raw = inputsByPort[portName];
      const bytes = Buffer.isBuffer(raw) ? raw : Buffer.from(raw);
      if (bytes.length === 0) {
        const err = pushAndDrain(portPtr, portBytes.length, Buffer.alloc(0));
        if (err) return err;
      } else {
        for (let offset = 0; offset < bytes.length; offset += chunkSize) {
          const slice = bytes.subarray(offset, Math.min(bytes.length, offset + chunkSize));
          const err = pushAndDrain(portPtr, portBytes.length, slice);
          if (err) return err;
        }
      }
      const endPortStatus = exports.mw_stream_end_port(portPtr, portBytes.length);
      if (endPortStatus !== 0) return { status: endPortStatus, output: readOut() };
      const emitted = readOut();
      if (emitted.length > 0) outChunks.push(emitted);
    } finally {
      exports.mw_dealloc(portPtr, portBytes.length);
    }
  }
  const finishStatus = exports.mw_stream_finish();
  if (finishStatus !== 0) return { status: finishStatus, output: readOut() };
  const emitted = readOut();
  if (emitted.length > 0) outChunks.push(emitted);
  return { status: 0, output: Buffer.concat(outChunks) };
}

function discoverToolManifests() {
  const cratesDir = join(root, 'crates');
  const entries = readdirSync(cratesDir, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => ({
      crateDir: join(cratesDir, entry.name),
      manifestPath: join(cratesDir, entry.name, 'moonwater-tool.json'),
    }))
    .filter((item) => existsSync(item.manifestPath))
    .map((item) => ({
      ...item,
      manifest: JSON.parse(readFileSync(item.manifestPath, 'utf8')),
    }));

  entries.sort((left, right) => {
    const idCmp = left.manifest.tool.ref.id.localeCompare(right.manifest.tool.ref.id);
    return idCmp !== 0 ? idCmp : left.manifest.tool.ref.version.localeCompare(right.manifest.tool.ref.version);
  });
  return entries;
}

function discoverRecipes() {
  const recipesDir = join(root, 'recipes');
  if (!existsSync(recipesDir)) return [];
  return readdirSync(recipesDir)
    .filter((name) => name.endsWith('.json'))
    .sort()
    .map((name) => JSON.parse(readFileSync(join(recipesDir, name), 'utf8')));
}

function pushUnique(target, items, keyFn) {
  const seen = new Set(target.map(keyFn));
  for (const item of items) {
    const key = keyFn(item);
    if (!seen.has(key)) {
      seen.add(key);
      target.push(item);
    }
  }
}

// MOONWATER_SEAL_RUSTC records the compiler that built the WASM bytes when they
// were built elsewhere (for example, reused from a previous seal).
const rustc = process.env.MOONWATER_SEAL_RUSTC ?? execSync('rustc --version', { encoding: 'utf8' }).trim();

// The shipped catalog (web/public/catalog) holds only real Moonwater tools and
// recipes. The labeled development fixtures (calibration module, plan-only,
// window-count, deprecated census, linear-notes recipe) exist to exercise the
// workbench and are sealed into a separate test catalog that only the
// Playwright build serves.
const outputs = [
  { outDir: join(root, 'web/public/catalog'), withDevFixtures: false },
  { outDir: join(root, 'web/e2e/fixture-public/catalog'), withDevFixtures: true },
];

for (const { outDir, withDevFixtures } of outputs) {
  await seal(outDir, withDevFixtures);
}
// The test catalog is served as a complete Vite public directory, so it needs
// the same static files as web/public.
copyFileSync(join(root, 'web/public/favicon.svg'), join(root, 'web/e2e/fixture-public/favicon.svg'));

async function seal(outDir, withDevFixtures) {
const snapshotId = withDevFixtures ? DEV_FIXTURE_SNAPSHOT_ID : RELEASE_SNAPSHOT_ID;
const publishedAt = withDevFixtures ? DEV_FIXTURE_PUBLISHED_AT : RELEASE_PUBLISHED_AT;
const files = new Map();
function add(record) {
  if (files.has(record.path)) throw new Error(`duplicate asset ${record.path}`);
  files.set(record.path, record);
  return record;
}

const snapshot = {
  schemaVersion: '1',
  snapshotId,
  publishedAt,
  tools: [],
  artifacts: [],
  examples: [],
  evidence: [],
};

const documents = {
  schemaVersion: '1',
  toolIndex: [],
  documentation: [],
  configSchemas: [],
  benchmarks: [],
  comparisonPolicies: [
    {
      id: 'policy.exact.canonical-json',
      version: '1',
      schemaVersion: '1',
      kind: 'canonical-json',
      summary: 'Parse both sides as JSON, canonicalize object keys, and require exact equality. No numeric tolerance.',
    },
    {
      id: 'policy.exact.raw-bytes',
      version: '1',
      schemaVersion: '1',
      kind: 'raw-bytes',
      summary: 'Require the same byte length and the same bytes.',
    },
    ...(withDevFixtures ? [{
      id: 'policy.numeric.future',
      version: '9',
      schemaVersion: '9',
      kind: 'numerical',
      summary: 'Reserved numerical policy. This site does not implement schema version 9, so comparison is unavailable.',
    }] : []),
  ],
  suites: [],
  manifests: [],
  provenance: [
    {
      id: 'prov.development-fixtures',
      summary: 'Bytes and JSON sealed by scripts/seal-catalog.mjs from this repository. Not a clinical or patient dataset.',
      licenseRef: 'license.fixture-text',
    },
  ],
  licenses: [
    {
      id: 'license.moonwater-core',
      name: 'MIT OR Apache-2.0',
      text: 'Moonwater core microtools are dual-licensed MIT OR Apache-2.0 (ADR-0001). Modifying copied source invalidates upstream Moonwater conformance evidence until re-validated.',
    },
    ...(withDevFixtures ? [{
      id: 'license.calibration-fixture',
      name: 'MIT OR Apache-2.0',
      text: 'The calibration crate is dual-licensed MIT OR Apache-2.0. That license is not a scientific endorsement.',
    }] : []),
    {
      id: 'license.fixture-text',
      name: 'Catalog fixture text',
      text: 'Fixture text and JSON in this development snapshot may be copied with the catalog. They are not scientific data.',
    },
  ],
  semanticContracts: [],
  typeDocs: [],
  commandDocs: [],
  adapters: [
    {
      id: 'moonwater-abi-v1',
      supportedAbi: 'moonwater-abi-v1',
      supportedTargets: ['wasm32-browser'],
      summary: 'Reviewed site adapter for zero-import, dynamically allocated Moonwater v1 WASM microtools.',
    },
    {
      id: 'moonwater-abi-v2',
      supportedAbi: 'moonwater-abi-v2',
      supportedTargets: ['wasm32-browser'],
      summary: 'Reviewed site adapter for zero-import, multi-input Moonwater v2 WASM microtools.',
    },
    {
      id: 'moonwater-stream-v2',
      supportedAbi: 'moonwater-stream-v2',
      supportedTargets: ['wasm32-browser'],
      summary: 'Reviewed site adapter for zero-import, variadic push-streaming Moonwater stream-v2 WASM microtools.',
    },
    ...(withDevFixtures ? [{
      id: 'calibration-abi-v1',
      supportedAbi: 'calibration-abi-v1',
      supportedTargets: ['wasm32-browser'],
      summary: 'Reviewed site adapter for the calibration module only.',
    }] : []),
  ],
  recipes: [],
  executionBudgets: [],
  scientificValidation: [],
};

// 1. Discover and verify every per-tool manifest under crates/*/moonwater-tool.json
const discoveredTools = discoverToolManifests();
const sealedSummary = [];

for (const { crateDir, manifest } of discoveredTools) {
  if (manifest.schemaVersion !== '1') {
    throw new Error(`unsupported tool manifest schemaVersion ${manifest.schemaVersion} in ${crateDir}`);
  }
  const ref = manifest.tool.ref;
  const assetPrefix = `assets/${ref.id}/${ref.version}`;

  const sourceFiles = (manifest.sourceFiles ?? []).map((src) => {
    const body = readFileSync(join(root, src.sourcePath));
    return published(add(asset(
      `${assetPrefix}/${src.assetName}`,
      body,
      src.mediaType ?? 'text/plain',
      src.redistribution ?? 'allowed',
      src.licenseRef,
    )));
  });

  let wasmBytes = null;
  let wasmHasStreamAbi = false;
  let wasmStreamAbiVersion = null;
  let wasmAssetRecord = null;
  const artifactIds = [];
  if (manifest.wasmArtifact) {
    const wa = manifest.wasmArtifact;
    wasmBytes = readFileSync(join(root, wa.wasmPath));
    const wasmModule = new WebAssembly.Module(wasmBytes);
    const wasmImports = WebAssembly.Module.imports(wasmModule);
    if (wasmImports.length !== 0) {
      throw new Error(`${ref.id}@${ref.version}: sealed WASM must have 0 host imports, found ${wasmImports.length}`);
    }
    wasmHasStreamAbi = WebAssembly.Module.exports(wasmModule).some((e) => e.name === 'mw_stream_abi_version');
    if (wasmHasStreamAbi) {
      const probeInst = new WebAssembly.Instance(wasmModule, {});
      wasmStreamAbiVersion = probeInst.exports.mw_stream_abi_version();
    }
    wasmAssetRecord = add(asset(
      `${assetPrefix}/${wa.assetName}`,
      wasmBytes,
      'application/wasm',
      'allowed',
      wa.licenseRef,
    ));
    snapshot.artifacts.push({
      id: wa.id,
      subject: ref,
      target: wa.target,
      interface: wa.interface,
      asset: published(wasmAssetRecord),
      buildManifestRef: wa.manifestId,
      demoAdapterId: wa.demoAdapterId,
    });
    artifactIds.push(wa.id);
    documents.manifests.push({
      id: wa.manifestId,
      summary: wa.manifestSummaryTemplate.replaceAll('{{rustc}}', rustc),
    });
    sealedSummary.push(`${ref.id}@${ref.version}=${wasmAssetRecord.bytes}B`);
  }

  const exampleIds = [];
  const evidenceIds = [];
  for (const ex of manifest.examples ?? []) {
    const isMultiInput = Boolean(ex.inputPaths);
    let inputBytes = null;
    let inputAsset = null;
    let inputBytesByPort = null;
    let inputAssetsByPort = null;
    let fixtureSha256 = null;

    if (isMultiInput) {
      inputBytesByPort = {};
      inputAssetsByPort = {};
      const portNames = Object.keys(ex.inputPaths).sort((left, right) =>
        Buffer.compare(Buffer.from(left, 'utf8'), Buffer.from(right, 'utf8')),
      );
      if (portNames.length === 0) {
        throw new Error(`${ex.id}: inputPaths must define at least one input port`);
      }
      const digestMap = {};
      for (const portName of portNames) {
        const rawSpec = ex.inputPaths[portName];
        const mediaType = ex.inputMediaTypes?.[portName] ?? 'text/plain';
        if (Array.isArray(rawSpec)) {
          const itemBytes = [];
          const itemRecords = [];
          const assetNameList = Array.isArray(ex.assetNames?.[portName]) ? ex.assetNames[portName] : [];
          for (let idx = 0; idx < rawSpec.length; idx += 1) {
            const bytes = readFileSync(join(crateDir, rawSpec[idx]));
            const assetName = assetNameList[idx] ?? `${ex.id}-${portName}-${idx + 1}`;
            const record = add(asset(
              `${assetPrefix}/${assetName}`,
              bytes,
              mediaType,
              'allowed',
              'license.fixture-text',
            ));
            itemBytes.push(bytes);
            itemRecords.push(record);
          }
          inputBytesByPort[portName] = itemBytes;
          inputAssetsByPort[portName] = itemRecords;
          digestMap[portName] = sha256(
            Buffer.from(canonicalJson(itemRecords.map((r) => ({ bytes: r.bytes, sha256: r.sha256 })))),
          );
        } else {
          const bytes = readFileSync(join(crateDir, rawSpec));
          const assetName = ex.assetNames?.[portName] ?? `${ex.id}-${portName}`;
          const record = add(asset(
            `${assetPrefix}/${assetName}`,
            bytes,
            mediaType,
            'allowed',
            'license.fixture-text',
          ));
          inputBytesByPort[portName] = bytes;
          inputAssetsByPort[portName] = record;
          digestMap[portName] = record.sha256;
        }
      }
      fixtureSha256 = sha256(Buffer.from(canonicalJson(digestMap)));
    } else {
      inputBytes = readFileSync(join(crateDir, ex.inputPath));
      inputAsset = add(asset(
        `${assetPrefix}/${ex.assetName}`,
        inputBytes,
        ex.inputMediaType ?? 'text/plain',
        'allowed',
        'license.fixture-text',
      ));
      fixtureSha256 = inputAsset.sha256;
    }

    let expectedAsset = null;
    const rawExpectedBytes = ex.expectedPath ? readFileSync(join(crateDir, ex.expectedPath)) : null;
    const expectedBytes = rawExpectedBytes && ex.comparisonPolicyRef === 'policy.exact.canonical-json'
      ? Buffer.from(canonicalJson(JSON.parse(rawExpectedBytes.toString('utf8'))))
      : rawExpectedBytes;
    if (expectedBytes) {
      expectedAsset = add(asset(
        `${assetPrefix}/${ex.expectedAssetName}`,
        expectedBytes,
        ex.expectedMediaType ?? 'text/plain',
        'allowed',
        'license.fixture-text',
      ));
    }

    // Verify the compiled WASM module against independent goldens or expected error status.
    const wasmInterface = manifest.wasmArtifact?.interface;
    if (
      wasmBytes
      && (wasmInterface === 'moonwater-abi-v1'
        || wasmInterface === 'moonwater-abi-v2'
        || wasmInterface === 'moonwater-stream-v2')
    ) {
      const resolvedConfig = { ...manifest.tool.resolvedDefaults, ...ex.config };
      const run = wasmInterface === 'moonwater-stream-v2'
        ? await runMoonwaterStreamV2(wasmBytes, inputBytesByPort, resolvedConfig, 65536)
        : wasmInterface === 'moonwater-abi-v2'
          ? await runMoonwaterAbiV2(wasmBytes, inputBytesByPort, resolvedConfig)
          : await runMoonwaterAbiV1(wasmBytes, inputBytes, resolvedConfig);
      const wantStatus = ex.expectedStatus ?? 0;
      if (run.status !== wantStatus) {
        throw new Error(`${ex.id}: expected WASM status ${wantStatus}, got ${run.status} (${run.output.toString()})`);
      }
      if (expectedBytes && wantStatus === 0) {
        if (ex.comparisonPolicyRef === 'policy.exact.canonical-json') {
          const gotCanon = canonicalJson(JSON.parse(run.output.toString('utf8')));
          const wantCanon = canonicalJson(JSON.parse(expectedBytes.toString('utf8')));
          if (gotCanon !== wantCanon) {
            throw new Error(`${ex.id}: WASM canonical JSON diverged from golden.\n  want: ${wantCanon}\n  got:  ${gotCanon}`);
          }
        } else if (!run.output.equals(expectedBytes)) {
          throw new Error(`${ex.id}: WASM output bytes diverged from golden (${run.output.length}B vs ${expectedBytes.length}B)`);
        }
      }
      // Dual-ABI verification: also exercise moonwater-stream-v1 (or small-chunk stream-v2) at 17 B chunks.
      if (
        (wasmInterface === 'moonwater-abi-v1' || wasmInterface === 'moonwater-abi-v2')
        && wasmHasStreamAbi
        && wasmStreamAbiVersion === 1
      ) {
        const streamInputs = isMultiInput
          ? inputBytesByPort
          : { [manifest.tool.inputs[0].name]: inputBytes };
        const streamRun = await runMoonwaterStreamV1(wasmBytes, streamInputs, resolvedConfig, 17);
        if (streamRun.status !== wantStatus) {
          throw new Error(
            `${ex.id}: dual-ABI stream-v1 status ${streamRun.status} != expected ${wantStatus} (${streamRun.output.toString()})`,
          );
        }
        if (wantStatus === 0) {
          if (!streamRun.output.equals(run.output)) {
            throw new Error(
              `${ex.id}: dual-ABI stream-v1 (17 B) output diverged from mw_execute (${streamRun.output.length}B vs ${run.output.length}B)`,
            );
          }
        } else {
          let abiErr = null;
          let streamErr = null;
          try { abiErr = JSON.parse(run.output.toString('utf8')); } catch { /* non-JSON */ }
          try { streamErr = JSON.parse(streamRun.output.toString('utf8')); } catch { /* non-JSON */ }
          if (abiErr?.kind && streamErr?.kind && streamErr.kind !== abiErr.kind) {
            throw new Error(
              `${ex.id}: dual-ABI stream-v1 error kind ${streamErr.kind} != mw_execute ${abiErr.kind}`,
            );
          }
        }
      } else if (wasmInterface === 'moonwater-stream-v2') {
        const smallChunkRun = await runMoonwaterStreamV2(wasmBytes, inputBytesByPort, resolvedConfig, 17);
        if (smallChunkRun.status !== wantStatus) {
          throw new Error(
            `${ex.id}: stream-v2 (17 B) status ${smallChunkRun.status} != expected ${wantStatus} (${smallChunkRun.output.toString()})`,
          );
        }
        if (wantStatus === 0 && !smallChunkRun.output.equals(run.output)) {
          throw new Error(
            `${ex.id}: stream-v2 (17 B) output diverged from 64 KiB run (${smallChunkRun.output.length}B vs ${run.output.length}B)`,
          );
        }
      }
    }

    snapshot.examples.push({
      id: ex.id,
      subject: ref,
      label: ex.label,
      ...(isMultiInput
        ? {
            inputs: Object.fromEntries(
              Object.entries(inputAssetsByPort).map(([portName, record]) => [
                portName,
                Array.isArray(record) ? record.map((item) => published(item)) : published(record),
              ]),
            ),
          }
        : { input: published(inputAsset) }),
      config: ex.config,
      fixtureProvenanceRef: 'prov.development-fixtures',
      ...(expectedAsset ? { expected: published(expectedAsset) } : {}),
      ...(ex.comparisonPolicyRef ? { comparisonPolicyRef: ex.comparisonPolicyRef } : {}),
      ...(manifest.wasmArtifact ? { executableArtifactId: manifest.wasmArtifact.id } : {}),
    });
    exampleIds.push(ex.id);

    if (ex.evidence) {
      if (!expectedAsset) throw new Error(`${ex.id}: evidence requires expectedPath`);
      const detailsAsset = add(asset(
        `${assetPrefix}/${ex.evidence.detailsAssetName}`,
        canonicalJson({ divergences: ex.evidence.divergences ?? [], note: ex.evidence.note }),
        'application/json',
        'allowed',
        'license.fixture-text',
      ));
      snapshot.evidence.push({
        id: ex.evidence.id,
        subject: ref,
        ...(wasmAssetRecord ? { artifactSha256: wasmAssetRecord.sha256 } : {}),
        configSha256: sha256(Buffer.from(canonicalJson(ex.config))),
        fixtureSha256,
        expectedSha256: expectedAsset.sha256,
        reference: {
          name: ex.evidence.referenceName,
          version: ex.evidence.referenceVersion,
          commandRef: manifest.commandDoc.id,
        },
        target: wasmAssetRecord ? 'wasm32-browser' : 'none',
        suite: { id: manifest.suite.id, version: manifest.suite.version },
        comparisonPolicyRef: ex.comparisonPolicyRef,
        observedAt: publishedAt,
        outcome: ex.evidence.outcome,
        provenance: ex.evidence.provenance,
        details: published(detailsAsset),
      });
      evidenceIds.push(ex.evidence.id);
    }
  }

  const benchmarkIds = [];
  for (const bench of manifest.benchmarks ?? []) {
    documents.benchmarks.push({ ...bench, subject: ref });
    benchmarkIds.push(bench.id);
  }

  const sealedToolMaturity =
    withDevFixtures && manifest.tool.maturity === 'released'
      ? 'experimental'
      : manifest.tool.maturity;

  snapshot.tools.push({
    ...manifest.tool,
    maturity: sealedToolMaturity,
    ...(sourceFiles.length > 0 ? { sourceFiles } : {}),
    exampleIds,
    evidenceIds,
    benchmarkIds,
    artifactIds,
  });

  pushUnique(documents.toolIndex, [{ id: ref.id, defaultVersion: ref.version }], (entry) => entry.id);
  documents.documentation.push(manifest.documentation);
  pushUnique(documents.configSchemas, [manifest.configSchema], (schema) => schema.id);
  pushUnique(documents.suites, [manifest.suite], (suite) => `${suite.id}@${suite.version}`);
  pushUnique(documents.semanticContracts, manifest.semanticContracts ?? [], (item) => item.id);
  pushUnique(documents.typeDocs, manifest.typeDocs ?? [], (item) => `${item.id}@${item.version}`);
  pushUnique(documents.commandDocs, [manifest.commandDoc], (item) => item.id);
  documents.scientificValidation.push({
    subject: ref,
    state: manifest.scientificValidation?.state ?? 'not-provided',
    ...(manifest.scientificValidation?.scope ? { scope: manifest.scientificValidation.scope } : {}),
  });
}

// 2. Discover curated recipes under recipes/*.json
for (const recipe of discoverRecipes()) {
  const sealedRecipe =
    withDevFixtures && recipe.maturity === 'released'
      ? { ...recipe, maturity: 'experimental' }
      : recipe;
  documents.recipes.push(sealedRecipe);
  documents.scientificValidation.push({
    subject: sealedRecipe.ref,
    state: sealedRecipe.scientificValidation ?? 'not-provided',
    ...(sealedRecipe.validationScope ? { scope: sealedRecipe.validationScope } : {}),
  });
}

// 3. Append labeled development/calibration fixtures (test catalog only)
let calibrationWasmBytes = 0;
if (withDevFixtures) {
const dev = await buildDevFixtures({ root, rustc, publishedAt, add, asset, published, canonicalJson, sha256 });
snapshot.tools.push(...dev.tools);
snapshot.artifacts.push(...dev.artifacts);
snapshot.examples.push(...dev.examples);
snapshot.evidence.push(...dev.evidence);
pushUnique(documents.toolIndex, dev.toolIndex, (entry) => entry.id);
documents.documentation.push(...dev.documentation);
pushUnique(documents.configSchemas, dev.configSchemas, (schema) => schema.id);
documents.benchmarks.push(...dev.benchmarks);
pushUnique(documents.suites, dev.suites, (suite) => `${suite.id}@${suite.version}`);
documents.manifests.push(...dev.manifests);
pushUnique(documents.semanticContracts, dev.semanticContracts, (item) => item.id);
pushUnique(documents.typeDocs, dev.typeDocs, (item) => `${item.id}@${item.version}`);
pushUnique(documents.commandDocs, dev.commandDocs, (item) => item.id);
documents.recipes.push(...dev.recipes);
documents.executionBudgets.push(...dev.executionBudgets);
documents.scientificValidation.push(...dev.scientificValidation);
calibrationWasmBytes = dev.calibrationWasmBytes;
}

// 4. Write sealed catalog output (replacing any stale files)
rmSync(outDir, { recursive: true, force: true });
mkdirSync(join(outDir, 'assets'), { recursive: true });
for (const record of files.values()) {
  const destination = join(outDir, record.path);
  mkdirSync(dirname(destination), { recursive: true });
  writeFileSync(destination, record.body);
}
writeFileSync(join(outDir, 'snapshot.json'), `${JSON.stringify(snapshot, null, 2)}\n`);
writeFileSync(join(outDir, 'documents.json'), `${JSON.stringify(documents, null, 2)}\n`);

// 5. Auto-generate deterministic llms.txt (llmstxt.org format) at the public root
//    so AI coding agents can discover all sealed microtools, ABIs, streaming ports,
//    WASM URLs, curated recipes, and @moonwater/wasm snippets without cloning.
const llmsLines = [];
const realTools = snapshot.tools.filter(
  (tool) => !tool.ref.id.startsWith('fixture.') && !tool.ref.id.startsWith('dev.'),
);
const realRecipes = documents.recipes.filter(
  (recipe) => !recipe.ref.id.startsWith('fixture.') && !recipe.ref.id.startsWith('dev.'),
);
const artifactById = new Map(snapshot.artifacts.map((art) => [art.id, art]));

function inspectWasmStreaming(wasmPath) {
  try {
    const bytes = readFileSync(wasmPath);
    const mod = new WebAssembly.Module(bytes);
    const exps = new Set(WebAssembly.Module.exports(mod).map((e) => e.name));
    if (!exps.has('mw_stream_abi_version')) return null;
    const inst = new WebAssembly.Instance(mod, {});
    const streamAbiVersion = inst.exports.mw_stream_abi_version();
    if (streamAbiVersion !== 1 && streamAbiVersion !== 2) return null;
    inst.exports.mw_stream_port_order();
    const ptr = inst.exports.mw_output_ptr();
    const len = inst.exports.mw_output_len();
    const ports = JSON.parse(Buffer.from(inst.exports.memory.buffer, ptr, len).toString('utf8'));
    return { ports, bytes: bytes.length, streamAbiVersion };
  } catch {
    return null;
  }
}

const streamingTools = [];
const toolsByDomain = new Map();
for (const tool of realTools) {
  const wasmArt = (tool.artifactIds ?? [])
    .map((id) => artifactById.get(id))
    .find((art) => art && art.asset?.mediaType === 'application/wasm');
  const streamInfo = wasmArt ? inspectWasmStreaming(join(outDir, wasmArt.asset.path)) : null;
  if (streamInfo) streamingTools.push(tool.ref.id);
  const entry = { tool, wasmArt, streamInfo };
  const list = toolsByDomain.get(tool.domain) ?? [];
  list.push(entry);
  toolsByDomain.set(tool.domain, list);
}

const manifestMaturityCounts = new Map();
for (const { manifest } of discoveredTools) {
  const maturity = manifest.tool.maturity;
  manifestMaturityCounts.set(maturity, (manifestMaturityCounts.get(maturity) ?? 0) + 1);
}
const maturityOrder = ['released', 'experimental', 'planned', 'deprecated'];
const maturitySummary = [
  ...maturityOrder.filter((m) => manifestMaturityCounts.has(m)),
  ...[...manifestMaturityCounts.keys()].filter((m) => !maturityOrder.includes(m)).sort(),
]
  .map((m) => `${manifestMaturityCounts.get(m)} \`${m}\``)
  .join(', ');

llmsLines.push('# Project Moonwater');
llmsLines.push('');
llmsLines.push(
  `> Clean, zero-dependency, \`#![forbid(unsafe_code)]\`, dual-licensed (\`MIT OR Apache-2.0\`) Rust bioinformatics microtools and streaming WebAssembly modules. ${realTools.length} sealed microtools across ${toolsByDomain.size} domains (${streamingTools.length} supporting \`moonwater-stream-v1\`/\`v2\` chunked \`File.slice()\` streaming with 0 host imports) and ${realRecipes.length} curated DAG recipes. All runs stay 100% local and offline with self-certifying ADR-0008 SHA-256 receipts. Maturity: ${maturitySummary}; \`scientificValidation: "not-provided"\`.`,
);
llmsLines.push('');
llmsLines.push('## Public Source Repository, Packages & Verification Artifacts');
llmsLines.push('');
llmsLines.push('- Public GitHub repository (full Cargo workspace, MIT OR Apache-2.0): https://github.com/gmAnthony/Moonwater');
llmsLines.push('- Prebuilt CLI binaries, LMIC air-gapped offline bundles, Homebrew formula (`moonwater.rb`), and `SHA256SUMS.txt`: https://github.com/gmAnthony/Moonwater/releases');
llmsLines.push('- GitHub Actions CI (`ci.yml`): https://github.com/gmAnthony/Moonwater/actions/workflows/ci.yml');
llmsLines.push('- Lean 4 Formal Proof CI (`formal.yml`): https://github.com/gmAnthony/Moonwater/actions/workflows/formal.yml');
llmsLines.push('- JS/TS WebAssembly SDK (`@moonwater/wasm`, 0 runtime deps): https://www.npmjs.com/package/@moonwater/wasm');
llmsLines.push('- Typed Python SDK (`moonwater`, 0 runtime deps): https://pypi.org/project/moonwater/');
llmsLines.push('- Minimal `FROM scratch` & workflow OCI images (GHCR, SLSA build-provenance attested): https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater (`ghcr.io/gmanthony/moonwater:1.7.0` and `:1.7.0-workflow`)');
llmsLines.push('- Drop-in workflow modules (Nextflow DSL2, Snakemake, WDL 1.1): https://github.com/gmAnthony/Moonwater/tree/main/examples/workflows');
llmsLines.push('- Shared internal format crates: https://github.com/gmAnthony/Moonwater/tree/main/crates/seqio · https://github.com/gmAnthony/Moonwater/tree/main/crates/bedio · https://github.com/gmAnthony/Moonwater/tree/main/crates/vcfio · https://github.com/gmAnthony/Moonwater/tree/main/crates/gffio · https://github.com/gmAnthony/Moonwater/tree/main/crates/bgzf · https://github.com/gmAnthony/Moonwater/tree/main/crates/bamio · https://github.com/gmAnthony/Moonwater/tree/main/crates/bcfio');
llmsLines.push('- Lean 4 `.lean` proof sources (downloadable offline on `/about/validation/formal`): https://github.com/gmAnthony/Moonwater/tree/main/formal/lean/Moonwater');
llmsLines.push('- Executable verification & Lab IQ/OQ harnesses: https://github.com/gmAnthony/Moonwater/blob/main/validation/tier2b/run_conformance.py · https://github.com/gmAnthony/Moonwater/blob/main/validation/differential/fuzz_differential.py · https://github.com/gmAnthony/Moonwater/blob/main/examples/proof-point-end-to-end/run_proof_point.py');
llmsLines.push('');
llmsLines.push('## Machine-Readable Catalog & Docs');
llmsLines.push('');
llmsLines.push('- [Catalog Snapshot JSON](/catalog/snapshot.json): Sealed tool versions, WASM asset paths & SHA-256 digests, examples, and conformance evidence.');
llmsLines.push('- [Catalog Documents JSON](/catalog/documents.json): Full `configSchema`, `semanticContracts`, curated `recipes`, `benchmarks`, and documentation.');
llmsLines.push('- [For AI Agents](/about/agents): Agent-first discovery, CLI, Python SDK, `@moonwater/wasm` browser embedding, BYO-WASM, and Error Contract v2 recovery.');
llmsLines.push('- [Visual Recipe Composer](/recipes/composer): Offline multi-port DAG & zero-import BYO-WASM composer running locally in Chrome.');
llmsLines.push('- [Roadmap](/about/roadmap) · [Architecture Decisions](/about/decisions) · [Constitution](/about/constitution) · [Validation](/about/validation) · [Lean 4 Proofs](/about/validation/formal)');
llmsLines.push('');
llmsLines.push('## Quick Start for Agents');
llmsLines.push('');
llmsLines.push('- CLI discovery: `moonwater list --json` and `moonwater describe <tool-id> --json`');
llmsLines.push('- CLI execution: `moonwater run <tool-id> --config \'<json>\' --input <file> [--receipt run.receipt.json]` (multi-input tools use repeatable `--input-port <name>=<path>`)');
llmsLines.push('- CLI DAG recipes: `moonwater check-recipe <recipe.json> --json` then `moonwater run-recipe <recipe.json> --input-port <port>=<file> --receipt run.receipt.json`');
llmsLines.push('- Embeddable zero-dep JS/TS SDK (`@moonwater/wasm`, browser + Node 22+): `import { runMoonwaterTool, runMoonwaterRecipe } from "@moonwater/wasm"` — pass raw `File`/`Blob` handles for zero-upload `File.slice()` streaming and ADR-0008 receipts.');
llmsLines.push('- Rust source vendoring (`shadcn/ui` style): `moonwater vendor <tool-id> --out ./vendor`');
llmsLines.push('');
llmsLines.push(`## Microtools (${realTools.length} across ${toolsByDomain.size} domains)`);
llmsLines.push('');
for (const domain of [...toolsByDomain.keys()].sort()) {
  llmsLines.push(`### Domain: ${domain}`);
  llmsLines.push('');
  const entries = toolsByDomain.get(domain).sort((a, b) => a.tool.ref.id.localeCompare(b.tool.ref.id));
  for (const { tool, wasmArt, streamInfo } of entries) {
    const inPorts = tool.inputs.map((p) => `${p.name} (${p.semanticContractRef})`).join(', ');
    const outPorts = tool.outputs.map((p) => `${p.name} (${p.type.id})`).join(', ');
    const abiParts = [];
    if (wasmArt) abiParts.push(wasmArt.demoAdapterId);
    if (streamInfo) abiParts.push(`moonwater-stream-v1 [${streamInfo.ports.join(' -> ')}]`);
    const wasmNote = wasmArt ? ` · WASM: \`/catalog/${wasmArt.asset.path}\` (${wasmArt.asset.bytes} B)` : '';
    llmsLines.push(
      `- [${tool.ref.id}@${tool.ref.version}](/tools/${tool.ref.id}/versions/${tool.ref.version}): ${tool.summary} | ABI: \`${abiParts.join(' + ')}\` | Inputs: ${inPorts} | Outputs: ${outPorts}${wasmNote}`,
    );
  }
  llmsLines.push('');
}

llmsLines.push(`## Curated Recipes (${realRecipes.length}, \`scientificValidation: "not-provided"\`)`);
llmsLines.push('');
for (const recipe of [...realRecipes].sort((a, b) => a.ref.id.localeCompare(b.ref.id))) {
  const inputPorts = Array.isArray(recipe.inputs) && recipe.inputs.length > 0
    ? [...new Set(recipe.inputs.map((b) => b.name))].join(', ')
    : 'input';
  const outputPorts = Array.isArray(recipe.outputs) && recipe.outputs.length > 0
    ? ` | Named outputs: \`${recipe.outputs.map((b) => b.name).join(', ')}\``
    : '';
  const stepChain = recipe.steps.map((s) => `${s.id}:${s.tool.id}`).join(' -> ');
  llmsLines.push(
    `- [${recipe.ref.id}@${recipe.ref.version}](/recipes/${recipe.ref.id}/versions/${recipe.ref.version}): ${recipe.name} | External inputs: \`${inputPorts}\`${outputPorts} | Steps: \`${stepChain}\``,
  );
}
llmsLines.push('');
llmsLines.push('## Guardrails & Downstream Visualization');
llmsLines.push('');
llmsLines.push('- Never silently guess format (`fasta`/`fastq`, `gff3`/`gtf`), compression (`--decompress gzip`), Phred offset, or chromosome naming (`chr1` vs `1`).');
llmsLines.push('- Never attach real patient data/PHI to public issues or logs; scrub reproducers locally with `moonwater.redact`.');
llmsLines.push('- Moonwater core tools emit chart-library-agnostic canonical JSON, tidy TSV, and standard BED3+ tracks for direct consumption by any downstream plotting or genome browser library.');
llmsLines.push('');

const publicRootDir = dirname(outDir);
writeFileSync(join(publicRootDir, 'llms.txt'), llmsLines.join('\n'));

console.log(`Sealed ${snapshotId} into ${relative(root, outDir)} with ${files.size} assets (${discoveredTools.length} discovered tool manifests, llms.txt generated with ${streamingTools.length} streaming WASMs). ${sealedSummary.join(' ')}${withDevFixtures ? ` calibration=${calibrationWasmBytes}B` : ''}.`);
}

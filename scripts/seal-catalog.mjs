import { createHash } from 'node:crypto';
import { execSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const wasmPath = join(
  root,
  'calibration/target/wasm32-unknown-unknown/release/calibration.wasm',
);
const seqStatsWasmPath = join(
  root,
  'target/wasm32-unknown-unknown/release/moonwater_seq_stats_wasm.wasm',
);
const seqStatsSourcePath = join(root, 'crates/seq-stats/src/lib.rs');
const outDir = join(root, 'web/public/catalog');
const spinIterations = 4294967295;

const snapshotId = 'dev-2026-12-07';
const publishedAt = '2026-12-07T21:30:00.000Z';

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

async function runModule(wasm, input, config) {
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const exports = instance.exports;
  const inputBytes = Buffer.isBuffer(input) ? input : Buffer.from(input);
  const configBytes = Buffer.from(canonicalJson(config));
  const arena = exports.arena_ptr();
  if (inputBytes.length + configBytes.length > exports.arena_len()) {
    throw new Error('calibration arena exceeded while sealing');
  }
  new Uint8Array(exports.memory.buffer).set(inputBytes, arena);
  new Uint8Array(exports.memory.buffer).set(configBytes, arena + inputBytes.length);
  const status = exports.execute(arena, inputBytes.length, arena + inputBytes.length, configBytes.length);
  const output = Buffer.from(new Uint8Array(exports.memory.buffer, exports.output_ptr(), exports.output_len()));
  return { status, output };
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

const wasm = readFileSync(wasmPath);
const seqStatsWasm = readFileSync(seqStatsWasmPath);
const seqStatsSource = readFileSync(seqStatsSourcePath);
const rustc = execSync('rustc --version', { encoding: 'utf8' }).trim();

const exactConfig = { headBytes: 2, iterations: 0, label: 'census', op: 'byte_length' };
const mismatchConfig = { headBytes: 2, iterations: 0, label: 'census', op: 'byte_length' };
const uncomparedConfig = { headBytes: 2, iterations: 0, label: 'census', op: 'byte_length' };
const emptyConfig = { headBytes: 0, iterations: 0, label: 'census', op: 'reject_empty' };
const trapConfig = { headBytes: 0, iterations: 0, label: 'census', op: 'trap' };
const spinConfig = { headBytes: 0, iterations: spinIterations, label: 'spin', op: 'spin' };
const oldConfig = { headBytes: 1, iterations: 0, label: 'old', op: 'byte_length' };

const exactRun = await runModule(wasm, 'abc', exactConfig);
if (exactRun.status !== 0) throw new Error(`exact seal run failed: ${exactRun.output.toString()}`);
const exactOutput = exactRun.output;
const mismatched = JSON.parse(exactOutput.toString());
mismatched.byteLength = 999;
const mismatchOutput = Buffer.from(canonicalJson(mismatched));
const windowExpected = Buffer.from(canonicalJson({ illustrative: true, rows: 2 }));

// Independent hand-derived & Python-verified expected outputs for moonwater.seq-stats 0.1.0.
// Sealing verifies the compiled WASM module matches these independent goldens exactly.
const seqStatsFastaInput = '>contig1 gc-rich with gap\nGGCCNNNNNN\n>contig2\nACGTacgt\n>contig3\nAAUU\n>contig4\nRY-\n';
const seqStatsFastaExpected = Buffer.from(canonicalJson({
  baseCounts: { a: 4, c: 4, g: 4, n: 6, other: 3, t: 2, u: 2 },
  calledBases: 16,
  emptyRecordCount: 0,
  gcBases: 8,
  l50: 2,
  maxLength: 10,
  minLength: 3,
  n50: 8,
  recordCount: 4,
  totalBases: 25,
}));
const seqStatsFastqInput = '@read1\nACGTACGT\n+\nIIIIIIII\n@read2\nGGCCNN\n+read2\n@@!!##\n@read3\n\n+\n\n';
const seqStatsFastqExpected = Buffer.from(canonicalJson({
  baseCounts: { a: 2, c: 4, g: 4, n: 2, other: 0, t: 2, u: 0 },
  calledBases: 12,
  emptyRecordCount: 1,
  gcBases: 8,
  l50: 1,
  maxLength: 8,
  minLength: 0,
  n50: 8,
  recordCount: 3,
  totalBases: 14,
}));
const seqStatsEmptyExpected = Buffer.from(canonicalJson({
  baseCounts: { a: 0, c: 0, g: 0, n: 0, other: 0, t: 0, u: 0 },
  calledBases: 0,
  emptyRecordCount: 0,
  gcBases: 0,
  l50: null,
  maxLength: null,
  minLength: null,
  n50: null,
  recordCount: 0,
  totalBases: 0,
}));
const seqStatsMalformedFastqInput = '@read1\nACGTACGT\n+\nIIII\n';

for (const [name, data, cfg, expected] of [
  ['seq-stats fasta', seqStatsFastaInput, { format: 'fasta' }, seqStatsFastaExpected],
  ['seq-stats fastq', seqStatsFastqInput, { format: 'fastq' }, seqStatsFastqExpected],
  ['seq-stats empty', '', { format: 'fasta' }, seqStatsEmptyExpected],
]) {
  const run = await runMoonwaterAbiV1(seqStatsWasm, data, cfg);
  if (run.status !== 0 || !run.output.equals(expected)) {
    throw new Error(`${name} WASM output diverged from independent golden: status=${run.status} got=${run.output.toString()}`);
  }
}
const malformedRun = await runMoonwaterAbiV1(seqStatsWasm, seqStatsMalformedFastqInput, { format: 'fastq' });
if (malformedRun.status !== 2) {
  throw new Error(`seq-stats malformed fastq expected status 2, got ${malformedRun.status}`);
}

const files = new Map();
function add(record) {
  if (files.has(record.path)) throw new Error(`duplicate asset ${record.path}`);
  files.set(record.path, record);
  return record;
}

const wasmAsset = add(asset(
  'assets/dev.byte-census/0.1.0/module.wasm',
  wasm,
  'application/wasm',
  'allowed',
  'license.calibration-fixture',
));
const fixtureAbc = add(asset(
  'assets/dev.byte-census/fixture-abc.txt',
  'abc',
  'text/plain',
  'allowed',
  'license.fixture-text',
));
const fixtureEmpty = add(asset(
  'assets/dev.byte-census/fixture-empty.txt',
  '',
  'text/plain',
  'allowed',
  'license.fixture-text',
));
const expectedExact = add(asset(
  'assets/dev.byte-census/0.1.0/expected-exact.json',
  exactOutput,
  'application/json',
  'allowed',
  'license.fixture-text',
));
const expectedMismatch = add(asset(
  'assets/dev.byte-census/0.1.0/expected-mismatch.json',
  mismatchOutput,
  'application/json',
  'allowed',
  'license.fixture-text',
));
const expectedUncompared = add(asset(
  'assets/dev.byte-census/0.1.0/expected-uncompared.json',
  exactOutput,
  'application/json',
  'allowed',
  'license.fixture-text',
));
const noteAsset = add(asset(
  'assets/dev.byte-census/0.0.1/not-an-executable.txt',
  'This file is a catalog fixture for an incompatible native target. It is not an executable. Redistribution status for this record is unknown, so the site must not offer it as a download.\n',
  'text/plain',
  'unknown',
));
const windowInput = add(asset(
  'assets/fixture.window-count/fixture-rows.txt',
  'a\nb\n',
  'text/plain',
  'allowed',
  'license.fixture-text',
));
const windowExpectedAsset = add(asset(
  'assets/fixture.window-count/expected-recorded.json',
  windowExpected,
  'application/json',
  'allowed',
  'license.fixture-text',
));
const oldInput = add(asset(
  'assets/dev.byte-census/0.0.1/fixture-a.txt',
  'a',
  'text/plain',
  'allowed',
  'license.fixture-text',
));
const oldExpected = add(asset(
  'assets/dev.byte-census/0.0.1/expected-recorded.json',
  canonicalJson({ byteLength: 1, headHex: '61', iterations: 0, label: 'old', op: 'byte_length' }),
  'application/json',
  'allowed',
  'license.fixture-text',
));

const seqStatsWasmAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/moonwater_seq_stats_wasm.wasm',
  seqStatsWasm,
  'application/wasm',
  'allowed',
  'license.moonwater-core',
));
const seqStatsSourceAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/lib.rs',
  seqStatsSource,
  'text/plain',
  'allowed',
  'license.moonwater-core',
));
const seqStatsFastaAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/mixed-contigs.fa',
  seqStatsFastaInput,
  'text/plain',
  'allowed',
  'license.fixture-text',
));
const seqStatsFastaExpectedAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/expected-mixed-contigs.json',
  seqStatsFastaExpected,
  'application/json',
  'allowed',
  'license.fixture-text',
));
const seqStatsFastqAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/sample-reads.fq',
  seqStatsFastqInput,
  'text/plain',
  'allowed',
  'license.fixture-text',
));
const seqStatsFastqExpectedAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/expected-sample-reads.json',
  seqStatsFastqExpected,
  'application/json',
  'allowed',
  'license.fixture-text',
));
const seqStatsEmptyAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/empty.fa',
  '',
  'text/plain',
  'allowed',
  'license.fixture-text',
));
const seqStatsEmptyExpectedAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/expected-empty.json',
  seqStatsEmptyExpected,
  'application/json',
  'allowed',
  'license.fixture-text',
));
const seqStatsMalformedFastqAsset = add(asset(
  'assets/moonwater.seq-stats/0.1.0/malformed-length.fq',
  seqStatsMalformedFastqInput,
  'text/plain',
  'allowed',
  'license.fixture-text',
));

function details(path, value) {
  return add(asset(path, canonicalJson(value), 'application/json', 'allowed', 'license.fixture-text'));
}

const detailsExact = details('assets/dev.byte-census/0.1.0/evidence-exact.json', {
  divergences: [],
  note: 'Illustrative record. The expected file was produced by the calibration module while sealing this development snapshot. It is not an independent laboratory result and it is not scientific validation.',
});
const detailsMismatch = details('assets/dev.byte-census/0.1.0/evidence-mismatch.json', {
  divergences: [{ expected: 999, path: '/byteLength' }],
  note: 'Illustrative negative control. The expected file was copied from the calibration module output and then byteLength was edited to 999. The failed outcome is deliberate. It is not a laboratory failure.',
});
const detailsWindow = details('assets/fixture.window-count/evidence.json', {
  divergences: [{ path: '/', reason: 'No implementation was executed.' }],
  note: 'Illustrative layout record only. No module exists for this fixture, so this is not component conformance and not a measured failure or pass of a scientific tool. Outcome is passed-with-documented-divergences because the record documents that gap.',
});
const detailsOld = details('assets/dev.byte-census/0.0.1/evidence.json', {
  divergences: [{ path: '/', reason: 'Kept with the deprecated version only.' }],
  note: 'Historical illustrative record for deprecated version 0.0.1. It does not apply to 0.1.0. No native executable exists for this version.',
});
const detailsSeqStatsFasta = details('assets/moonwater.seq-stats/0.1.0/evidence-fasta.json', {
  divergences: [],
  note: 'Verified byte-for-byte against the independent Python reference verifier (validation/seq-stats/verify_reference.py) and hand-derived counts for mixed DNA/RNA/gapped contigs. Component conformance only; not whole-workflow scientific validation.',
});
const detailsSeqStatsFastq = details('assets/moonwater.seq-stats/0.1.0/evidence-fastq.json', {
  divergences: [],
  note: 'Verified byte-for-byte against validation/seq-stats/verify_reference.py on multi-read FASTQ including an empty read and @-leading quality scores. Component conformance only.',
});
const detailsSeqStatsEmpty = details('assets/moonwater.seq-stats/0.1.0/evidence-empty.json', {
  divergences: [],
  note: 'Verified byte-for-byte against validation/seq-stats/verify_reference.py confirming explicit null summary fields (minLength, maxLength, n50, l50) on empty input.',
});

function published(record) {
  const { body: _body, ...rest } = record;
  return rest;
}

function evidence({ id, subject, exampleConfig, fixture, expected, detailsAsset, artifact, outcome, policy, suite, commandRef, referenceName, referenceVersion, provenance = 'illustrative' }) {
  return {
    id,
    subject,
    ...(artifact ? { artifactSha256: artifact.sha256 } : {}),
    configSha256: sha256(Buffer.from(canonicalJson(exampleConfig))),
    fixtureSha256: fixture.sha256,
    expectedSha256: expected.sha256,
    reference: { name: referenceName, version: referenceVersion, commandRef },
    target: artifact ? 'wasm32-browser' : 'none',
    suite,
    comparisonPolicyRef: policy,
    observedAt: publishedAt,
    outcome,
    provenance,
    details: published(detailsAsset),
  };
}

const seqStatsRef = { id: 'moonwater.seq-stats', version: '0.1.0' };
const census = { id: 'dev.byte-census', version: '0.1.0' };
const censusOld = { id: 'dev.byte-census', version: '0.0.1' };
const windowRef = { id: 'fixture.window-count', version: '0.1.0' };
const planRef = { id: 'fixture.plan-only', version: '0.1.0' };

const snapshot = {
  schemaVersion: '1',
  snapshotId,
  publishedAt,
  tools: [
    {
      ref: seqStatsRef,
      name: 'Sequence stats',
      summary: 'Exact streaming summary statistics (record count, lengths, N50/L50, and case-insensitive base counts) for plain-text FASTA and FASTQ.',
      domain: 'sequence',
      kind: 'reducer',
      maturity: 'experimental',
      tags: ['sequence', 'fasta', 'fastq', 'qc', 'n50', 'gc', 'wasm'],
      inputs: [{ name: 'sequences', type: { id: 'bytes', version: '1' }, required: true, semanticContractRef: 'semantic.sequence.plain-text-fasta-or-fastq' }],
      outputs: [{ name: 'stats', type: { id: 'moonwater.seq-stats.summary', version: '1' }, required: true, semanticContractRef: 'semantic.sequence.exact-summary-v1' }],
      documentationRef: 'doc.moonwater.seq-stats.0.1.0',
      configSchemaRef: 'schema.moonwater.seq-stats.v1',
      resolvedDefaults: { format: 'fasta' },
      sourceFiles: [published(seqStatsSourceAsset)],
      exampleIds: ['ex-seq-stats-fasta', 'ex-seq-stats-fastq', 'ex-seq-stats-empty', 'ex-seq-stats-malformed-fastq'],
      evidenceIds: ['ev-seq-stats-fasta', 'ev-seq-stats-fastq', 'ev-seq-stats-empty'],
      benchmarkIds: ['bench-seq-stats-unmeasured'],
      artifactIds: ['art-seq-stats-wasm'],
    },
    {
      ref: census,
      name: 'Byte census calibration',
      summary: 'Development WASM calibration that reports how many bytes were supplied. Not a biological tool.',
      domain: 'calibration',
      kind: 'reducer',
      maturity: 'experimental',
      tags: ['calibration', 'development', 'wasm'],
      inputs: [{ name: 'bytes', type: { id: 'bytes', version: '1' }, required: true, semanticContractRef: 'semantic.calibration.bytes' }],
      outputs: [{ name: 'census', type: { id: 'calibration.census', version: '1' }, required: true, semanticContractRef: 'semantic.calibration.census' }],
      documentationRef: 'doc.dev.byte-census.0.1.0',
      configSchemaRef: 'schema.dev.byte-census.v1',
      resolvedDefaults: { headBytes: 4, iterations: 0, label: 'census', op: 'byte_length' },
      exampleIds: ['ex-census-exact', 'ex-census-mismatch', 'ex-census-uncompared', 'ex-census-empty', 'ex-census-trap', 'ex-census-cancel', 'ex-census-timeout'],
      evidenceIds: ['ev-census-exact', 'ev-census-mismatch'],
      benchmarkIds: ['bench-census-unmeasured'],
      artifactIds: ['art-census-wasm'],
    },
    {
      ref: censusOld,
      name: 'Byte census calibration',
      summary: 'Deprecated development record kept so historical evidence stays on its own version.',
      domain: 'calibration',
      kind: 'reducer',
      maturity: 'deprecated',
      tags: ['calibration', 'development', 'deprecated'],
      inputs: [{ name: 'bytes', type: { id: 'bytes', version: '1' }, required: true, semanticContractRef: 'semantic.calibration.bytes' }],
      outputs: [{ name: 'census', type: { id: 'calibration.census', version: '1' }, required: true, semanticContractRef: 'semantic.calibration.census' }],
      documentationRef: 'doc.dev.byte-census.0.0.1',
      configSchemaRef: 'schema.dev.byte-census.v1',
      resolvedDefaults: { headBytes: 4, iterations: 0, label: 'census', op: 'byte_length' },
      exampleIds: ['ex-census-old'],
      evidenceIds: ['ev-census-old'],
      benchmarkIds: [],
      artifactIds: ['art-census-note'],
    },
    {
      ref: windowRef,
      name: 'Window count fixture',
      summary: 'Fictional experimental transform with illustrative evidence and no runnable artifact.',
      domain: 'fixture-text',
      kind: 'transform',
      maturity: 'experimental',
      tags: ['fixture', 'development'],
      inputs: [{ name: 'rows', type: { id: 'fixture.row-batch', version: '1' }, required: true, semanticContractRef: 'semantic.fixture.rows' }],
      outputs: [{ name: 'count', type: { id: 'fixture.count', version: '1' }, required: true, semanticContractRef: 'semantic.fixture.count' }],
      documentationRef: 'doc.fixture.window-count.0.1.0',
      configSchemaRef: 'schema.fixture.window-count.v1',
      resolvedDefaults: { includeEmpty: false, window: { size: 1 } },
      exampleIds: ['ex-window-recorded'],
      evidenceIds: ['ev-window-recorded'],
      benchmarkIds: ['bench-window-illustrative'],
      artifactIds: [],
    },
    {
      ref: planRef,
      name: 'Plan-only reader fixture',
      summary: 'Fictional planned reader with no artifact, evidence, benchmark, or example.',
      domain: 'fixture-text',
      kind: 'reader',
      maturity: 'planned',
      tags: ['fixture', 'planned'],
      inputs: [],
      outputs: [{ name: 'rows', type: { id: 'fixture.row-batch', version: '1' }, required: true, semanticContractRef: 'semantic.fixture.rows' }],
      documentationRef: 'doc.fixture.plan-only.0.1.0',
      configSchemaRef: 'schema.fixture.plan-only.v1',
      resolvedDefaults: {},
      exampleIds: [],
      evidenceIds: [],
      benchmarkIds: [],
      artifactIds: [],
    },
  ],
  artifacts: [
    {
      id: 'art-seq-stats-wasm',
      subject: seqStatsRef,
      target: 'wasm32-browser',
      interface: 'moonwater-abi-v1',
      asset: published(seqStatsWasmAsset),
      buildManifestRef: 'manifest.seq-stats-wasm.0.1.0',
      demoAdapterId: 'moonwater-abi-v1',
    },
    {
      id: 'art-census-wasm',
      subject: census,
      target: 'wasm32-browser',
      interface: 'calibration-abi-v1',
      asset: published(wasmAsset),
      buildManifestRef: 'manifest.census-wasm.0.1.0',
      demoAdapterId: 'calibration-abi-v1',
    },
    {
      id: 'art-census-note',
      subject: censusOld,
      target: 'x86_64-unknown-linux-gnu',
      interface: 'fixture-note-v0',
      asset: published(noteAsset),
      buildManifestRef: 'manifest.census-note.0.0.1',
    },
  ],
  examples: [
    example('ex-seq-stats-fasta', seqStatsRef, 'Mixed DNA/RNA/gapped contigs (FASTA)', seqStatsFastaAsset, { format: 'fasta' }, seqStatsFastaExpectedAsset, 'policy.exact.canonical-json', 'art-seq-stats-wasm'),
    example('ex-seq-stats-fastq', seqStatsRef, 'Multi-read sample with empty read (FASTQ)', seqStatsFastqAsset, { format: 'fastq' }, seqStatsFastqExpectedAsset, 'policy.exact.canonical-json', 'art-seq-stats-wasm'),
    example('ex-seq-stats-empty', seqStatsRef, 'Empty input yields null summaries (FASTA)', seqStatsEmptyAsset, { format: 'fasta' }, seqStatsEmptyExpectedAsset, 'policy.exact.canonical-json', 'art-seq-stats-wasm'),
    example('ex-seq-stats-malformed-fastq', seqStatsRef, 'Malformed FASTQ length mismatch (rejected)', seqStatsMalformedFastqAsset, { format: 'fastq' }, undefined, undefined, 'art-seq-stats-wasm'),
    example('ex-census-exact', census, 'Exact byte length', fixtureAbc, exactConfig, expectedExact, 'policy.exact.canonical-json', 'art-census-wasm'),
    example('ex-census-mismatch', census, 'Deliberate byteLength mismatch', fixtureAbc, mismatchConfig, expectedMismatch, 'policy.exact.canonical-json', 'art-census-wasm'),
    example('ex-census-uncompared', census, 'Unimplemented comparison policy', fixtureAbc, uncomparedConfig, expectedUncompared, 'policy.numeric.future', 'art-census-wasm'),
    example('ex-census-empty', census, 'Empty input rejected', fixtureEmpty, emptyConfig, undefined, undefined, 'art-census-wasm'),
    example('ex-census-trap', census, 'WASM trap', fixtureAbc, trapConfig, undefined, undefined, 'art-census-wasm'),
    example('ex-census-cancel', census, 'Cancellation probe', fixtureAbc, spinConfig, undefined, undefined, 'art-census-wasm'),
    example('ex-census-timeout', census, 'Timeout probe', fixtureAbc, spinConfig, undefined, undefined, 'art-census-wasm'),
    example('ex-window-recorded', windowRef, 'Recorded rows', windowInput, { includeEmpty: false, window: { size: 1 } }, windowExpectedAsset, 'policy.exact.canonical-json', undefined),
    example('ex-census-old', censusOld, 'Deprecated recorded case', oldInput, oldConfig, oldExpected, 'policy.exact.canonical-json', undefined),
  ],
  evidence: [
    evidence({
      id: 'ev-seq-stats-fasta',
      subject: seqStatsRef,
      exampleConfig: { format: 'fasta' },
      fixture: seqStatsFastaAsset,
      expected: seqStatsFastaExpectedAsset,
      detailsAsset: detailsSeqStatsFasta,
      artifact: seqStatsWasmAsset,
      outcome: 'passed',
      policy: 'policy.exact.canonical-json',
      suite: { id: 'suite.seq-stats-v1', version: '1' },
      commandRef: 'doc.command.seq-stats-v1',
      referenceName: 'moonwater-seq-stats-python-ref',
      referenceVersion: '1',
      provenance: 'publisher-recorded',
    }),
    evidence({
      id: 'ev-seq-stats-fastq',
      subject: seqStatsRef,
      exampleConfig: { format: 'fastq' },
      fixture: seqStatsFastqAsset,
      expected: seqStatsFastqExpectedAsset,
      detailsAsset: detailsSeqStatsFastq,
      artifact: seqStatsWasmAsset,
      outcome: 'passed',
      policy: 'policy.exact.canonical-json',
      suite: { id: 'suite.seq-stats-v1', version: '1' },
      commandRef: 'doc.command.seq-stats-v1',
      referenceName: 'moonwater-seq-stats-python-ref',
      referenceVersion: '1',
      provenance: 'publisher-recorded',
    }),
    evidence({
      id: 'ev-seq-stats-empty',
      subject: seqStatsRef,
      exampleConfig: { format: 'fasta' },
      fixture: seqStatsEmptyAsset,
      expected: seqStatsEmptyExpectedAsset,
      detailsAsset: detailsSeqStatsEmpty,
      artifact: seqStatsWasmAsset,
      outcome: 'passed',
      policy: 'policy.exact.canonical-json',
      suite: { id: 'suite.seq-stats-v1', version: '1' },
      commandRef: 'doc.command.seq-stats-v1',
      referenceName: 'moonwater-seq-stats-python-ref',
      referenceVersion: '1',
      provenance: 'publisher-recorded',
    }),
    evidence({
      id: 'ev-census-exact',
      subject: census,
      exampleConfig: exactConfig,
      fixture: fixtureAbc,
      expected: expectedExact,
      detailsAsset: detailsExact,
      artifact: wasmAsset,
      outcome: 'passed',
      policy: 'policy.exact.canonical-json',
      suite: { id: 'suite.calibration', version: '1' },
      commandRef: 'doc.command.calibration-v1',
      referenceName: 'calibration-contract',
      referenceVersion: '1',
    }),
    evidence({
      id: 'ev-census-mismatch',
      subject: census,
      exampleConfig: mismatchConfig,
      fixture: fixtureAbc,
      expected: expectedMismatch,
      detailsAsset: detailsMismatch,
      artifact: wasmAsset,
      outcome: 'failed',
      policy: 'policy.exact.canonical-json',
      suite: { id: 'suite.calibration', version: '1' },
      commandRef: 'doc.command.calibration-v1',
      referenceName: 'calibration-contract',
      referenceVersion: '1',
    }),
    evidence({
      id: 'ev-window-recorded',
      subject: windowRef,
      exampleConfig: { includeEmpty: false, window: { size: 1 } },
      fixture: windowInput,
      expected: windowExpectedAsset,
      detailsAsset: detailsWindow,
      outcome: 'passed-with-documented-divergences',
      policy: 'policy.exact.canonical-json',
      suite: { id: 'suite.fixture-window', version: '0' },
      commandRef: 'doc.command.none',
      referenceName: 'fixture-record',
      referenceVersion: '0',
    }),
    evidence({
      id: 'ev-census-old',
      subject: censusOld,
      exampleConfig: oldConfig,
      fixture: oldInput,
      expected: oldExpected,
      detailsAsset: detailsOld,
      outcome: 'passed-with-documented-divergences',
      policy: 'policy.exact.canonical-json',
      suite: { id: 'suite.calibration', version: '1' },
      commandRef: 'doc.command.calibration-v1',
      referenceName: 'calibration-contract',
      referenceVersion: '1',
    }),
  ],
};

function example(id, subject, label, input, config, expected, comparisonPolicyRef, executableArtifactId) {
  return {
    id,
    subject,
    label,
    input: published(input),
    config,
    fixtureProvenanceRef: 'prov.development-fixtures',
    ...(expected ? { expected: published(expected) } : {}),
    ...(comparisonPolicyRef ? { comparisonPolicyRef } : {}),
    ...(executableArtifactId ? { executableArtifactId } : {}),
  };
}

const documents = {
  schemaVersion: '1',
  toolIndex: [
    { id: 'moonwater.seq-stats', defaultVersion: '0.1.0' },
    { id: 'dev.byte-census', defaultVersion: '0.1.0' },
    { id: 'fixture.window-count', defaultVersion: '0.1.0' },
    { id: 'fixture.plan-only', defaultVersion: '0.1.0' },
  ],
  documentation: [
    doc('doc.moonwater.seq-stats.0.1.0', 'Sequence stats 0.1.0', {
      whenToUse: 'Use it to compute exact, auditable summary statistics (record count, lengths, N50/L50, and case-insensitive base counts) over plain-text FASTA or FASTQ streams, or copy crates/seq-stats/src/lib.rs directly into your Rust codebase.',
      whenNotToUse: 'Do not feed compressed (.gz/.bz2/.xz/.zst) files directly, do not expect automatic FASTA/FASTQ format guessing, and do not use it for Phred quality-score statistics.',
      assumptions: [
        'Input is plain-text FASTA or four-line unwrapped FASTQ matching moonwater-seqio rules.',
        'Base composition is tallied case-insensitively across A, C, G, T, U, N, and other printable ASCII sequence bytes.',
        'Canonical JSON emits exact integers and explicit null for undefined statistics (minLength/maxLength when recordCount == 0; n50/l50 when totalBases == 0).',
        'Exact integer N50/L50 sorts sequence lengths descending and selects the smallest prefix where 2 * cumulative_length >= totalBases.',
      ],
      limitations: [
        'Exact N50/L50 stores one u64 length per record (bounded by max_records).',
        'Shipped core has 0 external dependencies (uses internal moonwater-seqio only) and #![forbid(unsafe_code)].',
        'Component conformance is verified against an independent Python reference on synthetic fixtures; whole-workflow scientific validation is not-provided.',
      ],
      references: [
        { label: 'specs/tools/seq-stats-v1.md', note: 'Approved scientific contract for moonwater.seq-stats 0.1.0 (Exact numerical profile).' },
        { label: 'validation/seq-stats/verify_reference.py', note: 'Independent Python reference verifier used for publisher-recorded conformance cases.' },
      ],
      markdown: 'Streaming FASTA/FASTQ summary statistics microtool (`moonwater-seq-stats`).\n\n- **Zero external dependencies** (`moonwater-seqio` internal only) and `#![forbid(unsafe_code)]`.\n- **Copy-pasteable source**: inspect and copy `lib.rs` from the Source tab (`MIT OR Apache-2.0`).\n- **Exact canonical JSON**: emits `gcBases`, `calledBases`, `totalBases`, and `recordCount` so downstream tools can compute `meanLength` and GC fractions under either total-bases or ACGTU-only denominators with zero rounding drift.',
    }),
    doc('doc.dev.byte-census.0.1.0', 'Byte census calibration 0.1.0', {
      whenToUse: 'Use it to test the catalog workbench: run a fixture, compare bytes, cancel a run, or time one out.',
      whenNotToUse: 'Do not use it to interpret sequences, counts of biological features, or any scientific dataset.',
      assumptions: ['The input is an uninterpreted byte string.', 'headHex covers min(headBytes, input length) bytes.', 'A browser stopwatch is not a published benchmark.'],
      limitations: ['Arena size is 64 KiB.', 'This contract is not the future Moonwater tool ABI.', 'Spin is a cancellation probe, not a workload measurement.'],
      references: [{ label: 'calibration/README.md', note: 'Contract calibration-abi-v1 in this repository. No external scientific reference.' }],
      markdown: 'Development calibration module.\n\n- Reports byte length and a short hex prefix.\n- `reject_empty` rejects an empty buffer as an input error.\n- `trap` aborts the module.\n- `spin` burns iterations so the page can cancel or time out the worker.\n\nNo biological meaning is assigned to the bytes.',
    }),
    doc('doc.dev.byte-census.0.0.1', 'Byte census calibration 0.0.1', {
      whenToUse: 'Open it to see a deprecated version, its own evidence, and an incompatible target.',
      whenNotToUse: 'Do not treat it as the current calibration module or as a native Linux build.',
      assumptions: ['Historical records stay on this version.'],
      limitations: ['No browser adapter is offered.', 'The attached file is a note, not an executable.', 'Redistribution is unknown, so there is no download.'],
      references: [{ label: 'None', note: 'No external scientific reference.' }],
      markdown: 'Deprecated fixture version.\n\nThe current calibration module is 0.1.0. Evidence on this page does not transfer to that version.',
    }),
    doc('doc.fixture.window-count.0.1.0', 'Window count fixture', {
      whenToUse: 'Use it to inspect a contract, a recorded example, and illustrative evidence when nothing can run.',
      whenNotToUse: 'Do not use it to count windows in real sequences. No algorithm is implemented.',
      assumptions: ['The nested window field is intentionally unsupported in the form.'],
      limitations: ['No artifact is published.', 'The evidence note documents that no module ran.'],
      references: [{ label: 'None', note: 'Fictional fixture. No paper, institution, or benchmark is claimed.' }],
      markdown: 'Fictional experimental tool.\n\nThe catalog shows its contract and a recorded example. The site will not pretend to execute it.',
    }),
    doc('doc.fixture.plan-only.0.1.0', 'Plan-only reader fixture', {
      whenToUse: 'Use it to see a planned tool with an empty evidence and download state.',
      whenNotToUse: 'Do not plan a study around it. It is not an implemented reader.',
      assumptions: ['A planned maturity means the tool is not available.'],
      limitations: ['No examples, evidence, benchmarks, or artifacts.'],
      references: [{ label: 'None', note: 'Fictional fixture. No paper or institution is claimed.' }],
      markdown: 'Fictional planned tool.\n\nThe primary action is to read the contract. There is no run control and no download.',
    }),
  ],
  configSchemas: [
    {
      id: 'schema.moonwater.seq-stats.v1',
      version: '1',
      fields: [
        { name: 'format', kind: 'enum', values: ['fasta', 'fastq'], default: 'fasta' },
      ],
    },
    {
      id: 'schema.dev.byte-census.v1',
      version: '1',
      fields: [
        { name: 'op', kind: 'enum', values: ['byte_length', 'head_hex', 'reject_empty', 'spin', 'trap'], default: 'byte_length' },
        { name: 'label', kind: 'string', minLength: 0, maxLength: 32, default: 'census' },
        { name: 'headBytes', kind: 'integer', minimum: 0, maximum: 8, default: 4 },
        { name: 'iterations', kind: 'integer', minimum: 0, maximum: spinIterations, default: 0 },
      ],
    },
    {
      id: 'schema.fixture.window-count.v1',
      version: '1',
      fields: [
        { name: 'includeEmpty', kind: 'boolean', default: false },
        { name: 'window', kind: 'unsupported', construct: 'object', note: 'Nested window objects are not rendered. The published default stays in the export.', default: { size: 1 } },
      ],
    },
    { id: 'schema.fixture.plan-only.v1', version: '1', fields: [] },
  ],
  benchmarks: [
    {
      id: 'bench-seq-stats-unmeasured',
      subject: seqStatsRef,
      workload: 'Representative FASTA/FASTQ throughput and peak memory benchmark (pending)',
      inputSize: 'Not measured',
      machine: 'Not measured',
      threads: 'Not measured',
      buildSettings: 'Not measured',
      method: 'Not measured',
      repetitions: 'Not measured',
      variability: 'Not measured',
      status: 'not-measured',
    },
    {
      id: 'bench-census-unmeasured',
      subject: census,
      workload: 'Byte census of the three-byte fixture',
      inputSize: '3 bytes',
      machine: 'Not measured',
      threads: 'Not measured',
      buildSettings: 'Not measured',
      method: 'Not measured',
      repetitions: 'Not measured',
      variability: 'Not measured',
      status: 'not-measured',
    },
    {
      id: 'bench-window-illustrative',
      subject: windowRef,
      workload: 'Placeholder row fixture',
      inputSize: '4 bytes',
      machine: 'Not measured',
      threads: 'Not measured',
      buildSettings: 'Not measured',
      method: 'Not measured',
      repetitions: 'Not measured',
      variability: 'Not measured',
      status: 'illustrative',
      note: 'Illustrative data for the benchmarks table. These are not measurements, and no numeric timing is published.',
    },
  ],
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
    {
      id: 'policy.numeric.future',
      version: '9',
      schemaVersion: '9',
      kind: 'numerical',
      summary: 'Reserved numerical policy. This site does not implement schema version 9, so comparison is unavailable.',
    },
  ],
  suites: [
    { id: 'suite.seq-stats-v1', version: '1', name: 'seq-stats v1 independent reference suite', note: 'Cross-checked byte-for-byte against validation/seq-stats/verify_reference.py and hand-derived exact fixtures. Component conformance only.' },
    { id: 'suite.calibration', version: '1', name: 'Calibration fixture cases', note: 'Illustrative cases for the workbench. Not a scientific validation suite.' },
    { id: 'suite.fixture-window', version: '0', name: 'Window fixture record', note: 'Documents a missing implementation. Not a test campaign.' },
  ],
  manifests: [
    {
      id: 'manifest.seq-stats-wasm.0.1.0',
      summary: `Release build of moonwater-seq-stats-wasm for wasm32-unknown-unknown (moonwater-abi-v1, zero host imports). ${rustc}.`,
    },
    {
      id: 'manifest.census-wasm.0.1.0',
      summary: `Release build of the calibration crate for wasm32-unknown-unknown. ${rustc}. Not published to a package registry.`,
    },
    {
      id: 'manifest.census-note.0.0.1',
      summary: 'No compiler produced this file. It is a text note standing in for a missing native artifact.',
    },
  ],
  provenance: [
    {
      id: 'prov.development-fixtures',
      summary: 'Bytes and JSON written by scripts/seal-catalog.mjs from this repository. Not a biological dataset.',
      licenseRef: 'license.fixture-text',
    },
  ],
  licenses: [
    { id: 'license.moonwater-core', name: 'MIT OR Apache-2.0', text: 'Moonwater core microtools are dual-licensed MIT OR Apache-2.0 (ADR-0001). Modifying copied source invalidates upstream Moonwater conformance evidence until re-validated.' },
    { id: 'license.calibration-fixture', name: 'MIT OR Apache-2.0', text: 'The calibration crate is dual-licensed MIT OR Apache-2.0. That license is not a scientific endorsement.' },
    { id: 'license.fixture-text', name: 'Catalog fixture text', text: 'Fixture text and JSON in this development snapshot may be copied with the catalog. They are not scientific data.' },
  ],
  semanticContracts: [
    { id: 'semantic.sequence.plain-text-fasta-or-fastq', summary: 'Plain-text FASTA or four-line unwrapped FASTQ bytes conforming to moonwater-seqio (printable ASCII 0x21..=0x7E in sequence/quality lines; compressed input rejected).' },
    { id: 'semantic.sequence.exact-summary-v1', summary: 'Exact canonical JSON summary from moonwater.seq-stats v0.1.0 (exact integer counts, integer N50/L50, and explicit null for undefined summaries).' },
    { id: 'semantic.calibration.bytes', summary: 'Uninterpreted octets. No alphabet, coordinate system, or missing-data convention.' },
    { id: 'semantic.calibration.census', summary: 'Canonical JSON from calibration-abi-v1. Not a biological measurement.' },
    { id: 'semantic.fixture.rows', summary: 'Illustrative row batch shared by two fictional fixtures. A matching semantic id is only as meaningful as this note.' },
    { id: 'semantic.fixture.count', summary: 'Illustrative count. No unit and no validated definition.' },
  ],
  typeDocs: [
    { id: 'bytes', version: '1', name: 'bytes', summary: 'Opaque byte sequence.' },
    { id: 'moonwater.seq-stats.summary', version: '1', name: 'moonwater.seq-stats.summary', summary: 'Exact canonical JSON summary emitted by moonwater.seq-stats v0.1.0.' },
    { id: 'calibration.census', version: '1', name: 'calibration.census', summary: 'JSON object emitted by the calibration contract.' },
    { id: 'fixture.row-batch', version: '1', name: 'fixture.row-batch', summary: 'Fictional row batch used only by development fixtures.' },
    { id: 'fixture.count', version: '1', name: 'fixture.count', summary: 'Fictional count used only by development fixtures.' },
  ],
  commandDocs: [
    { id: 'doc.command.seq-stats-v1', markdown: 'Run locally with `cargo run -p moonwater-seq-stats -- --format fasta < input.fa` or verify against the independent Python oracle via `python3 validation/seq-stats/verify_reference.py`.' },
    { id: 'doc.command.calibration-v1', markdown: 'No shell command is published. The workbench calls the wasm export `execute`. Do not infer a Cargo, pip, R, or npm package name.' },
    { id: 'doc.command.none', markdown: 'No command exists for this fictional fixture.' },
  ],
  adapters: [
    { id: 'moonwater-abi-v1', supportedAbi: 'moonwater-abi-v1', supportedTargets: ['wasm32-browser'], summary: 'Reviewed site adapter for zero-import, dynamically allocated Moonwater v1 WASM microtools.' },
    { id: 'calibration-abi-v1', supportedAbi: 'calibration-abi-v1', supportedTargets: ['wasm32-browser'], summary: 'Reviewed site adapter for the calibration module only.' },
  ],
  recipes: [
    {
      ref: { id: 'fixture.linear-notes', version: '0.1.0' },
      name: 'Linear notes fixture',
      summary: 'Two fictional steps with matching port contracts. Composition compatibility is structural only.',
      maturity: 'experimental',
      steps: [
        { id: 'read', tool: planRef, config: {} },
        { id: 'count', tool: windowRef, config: { includeEmpty: false, window: { size: 1 } } },
      ],
      edges: [{ fromStep: 'read', fromPort: 'rows', toStep: 'count', toPort: 'rows' }],
      composition: 'compatible',
      compositionReason: 'The rows ports both use type fixture.row-batch version 1 and semantic contract semantic.fixture.rows. Matching names were not enough on their own; the semantic ids were compared. This is not a scientific validation.',
      scientificValidation: 'not-provided',
    },
  ],
  executionBudgets: [
    { exampleId: 'ex-census-cancel', timeoutMs: 8000 },
    { exampleId: 'ex-census-timeout', timeoutMs: 400 },
  ],
  scientificValidation: [
    { subject: seqStatsRef, state: 'not-provided' },
    { subject: census, state: 'not-provided' },
    { subject: censusOld, state: 'not-provided' },
    { subject: windowRef, state: 'not-provided' },
    { subject: planRef, state: 'not-provided' },
    { subject: { id: 'fixture.linear-notes', version: '0.1.0' }, state: 'not-provided' },
  ],
};

function doc(id, title, body) {
  return { id, title, ...body };
}

mkdirSync(join(outDir, 'assets'), { recursive: true });
for (const record of files.values()) {
  const destination = join(outDir, record.path);
  mkdirSync(dirname(destination), { recursive: true });
  writeFileSync(destination, record.body);
}
writeFileSync(join(outDir, 'snapshot.json'), `${JSON.stringify(snapshot, null, 2)}\n`);
writeFileSync(join(outDir, 'documents.json'), `${JSON.stringify(documents, null, 2)}\n`);
console.log(`Sealed ${snapshotId} with ${files.size} assets. calibration=${wasmAsset.bytes}B seq-stats=${seqStatsWasmAsset.bytes}B.`);

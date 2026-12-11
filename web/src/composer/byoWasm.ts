import { canonicalJson } from '../catalog/hash.ts';
import type { Artifact, Port, ToolVersion } from '../catalog/types.ts';
import {
  MoonwaterAbiV1Adapter,
  MoonwaterAbiV2Adapter,
  executeStream,
  readStreamPortOrder,
  supportsStreaming,
  type StreamInputSource,
} from '../workbench/adapter.ts';
import { resolveBrowserExecutionProfile } from '../workbench/environment.ts';
import { WorkbenchError } from '../workbench/errors.ts';
import { assertAssetBudget } from '../workbench/limits.ts';
import type { StreamDigest } from '../workbench/receipt.ts';
import {
  RECIPE_RUNNER_ABI,
  RECIPE_RUNNER_TARGET,
  RECIPE_RUNNER_V2_ABI,
  RecipeTimeoutError,
  materializeStreamSource,
  sourceByteLength,
  type StepExecutionInput,
  type StepExecutionOutput,
} from '../workbench/recipeRunner.ts';
import { IncrementalSha256 } from '../workbench/sha256.ts';
import type {
  ComposerStepNode,
  CustomWasmAbi,
  CustomWasmArtifactDescriptor,
} from './types.ts';

export const CUSTOM_WASM_BYTES_SEMANTIC = 'semantic.custom.user-wasm-bytes-v1';
export const CUSTOM_WASM_JSON_SEMANTIC = 'semantic.custom.user-wasm-json-v1';
export const BYO_WASM_ARTIFACT_PREFIX = 'byo-wasm:';

export type ByoWasmInspection = {
  filename: string;
  byteLength: number;
  sha256: string;
  abi: CustomWasmAbi;
  baseAbiVersion: 1 | 2;
  supportsStreaming: boolean;
  detectedPorts: string[];
  bytes: Uint8Array;
};

export type ByoWasmModule = ByoWasmInspection;

export type CustomRunReportArtifact = {
  stepId: string;
  toolId: string;
  sha256: string;
  abi: CustomWasmAbi;
  source: 'user-local';
};

export type CustomRunReport = {
  provenance: 'browser-byo-wasm';
  unverifiedByCatalog: true;
  recipe: {
    id: string;
    version: string;
    sha256: string;
  };
  customArtifacts: CustomRunReportArtifact[];
  inputs: Record<string, StreamDigest>;
  output: StreamDigest;
};

const REQUIRED_MEMORY_EXPORTS: readonly {
  name: string;
  kind: WebAssembly.ImportExportKind;
}[] = [
  { name: 'memory', kind: 'memory' },
  { name: 'mw_alloc', kind: 'function' },
  { name: 'mw_dealloc', kind: 'function' },
  { name: 'mw_output_ptr', kind: 'function' },
  { name: 'mw_output_len', kind: 'function' },
];

function copyBytesToArrayBuffer(bytes: Uint8Array): Uint8Array<ArrayBuffer> {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy;
}

/**
 * Fail-closed inspection of a local user-supplied `.wasm` binary.
 *
 * Enforces:
 * 1. Valid WebAssembly binary compilation.
 * 2. Strict zero-host-imports gate (`WebAssembly.Module.imports(mod).length === 0`).
 * 3. Required Moonwater linear-memory exports (`memory`, `mw_alloc`, `mw_dealloc`,
 *    `mw_output_ptr`, `mw_output_len`).
 * 4. Supported Moonwater ABI (`moonwater-stream-v1`, `moonwater-abi-v2`, or
 *    `moonwater-abi-v1`), instantiated with `{}` (zero imports).
 * 5. Exact 64-char lowercase hex SHA-256 via `IncrementalSha256`.
 */
export async function inspectByoWasmModule(
  bytes: Uint8Array,
  filename: string,
): Promise<ByoWasmInspection> {
  const safeName = filename.trim() || 'custom.wasm';
  const copy = copyBytesToArrayBuffer(bytes);
  if (copy.byteLength === 0) {
    throw new Error(
      `Rejected: "${safeName}" is empty (0 bytes). Select a compiled .wasm module.`,
    );
  }

  let compiled: WebAssembly.Module;
  try {
    compiled = await WebAssembly.compile(copy.buffer);
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new Error(
      `Rejected: "${safeName}" is not a valid WebAssembly binary (${detail}).`,
    );
  }

  // STRICT ZERO-HOST-IMPORTS GATE
  const imports = WebAssembly.Module.imports(compiled);
  if (imports.length > 0) {
    const listed = imports
      .slice(0, 8)
      .map((imp) => `${imp.module}.${imp.name}`)
      .join(', ');
    const extra = imports.length > 8 ? `, +${imports.length - 8} more` : '';
    throw new Error(
      `Rejected: user-supplied WASM module requires ${imports.length} host import(s) (${listed}${extra}). Moonwater BYO-WASM steps must have zero host imports for offline deterministic isolation.`,
    );
  }

  // Check required linear-memory exports before instantiation.
  const declaredExports = WebAssembly.Module.exports(compiled);
  const exportKindByName = new Map<string, WebAssembly.ImportExportKind>(
    declaredExports.map((exp) => [exp.name, exp.kind]),
  );
  const missingExports = REQUIRED_MEMORY_EXPORTS.filter(
    (req) => exportKindByName.get(req.name) !== req.kind,
  ).map((req) => `${req.name} (${req.kind})`);
  if (missingExports.length > 0) {
    throw new Error(
      `Rejected: "${safeName}" is missing required Moonwater linear-memory export(s): ${missingExports.join(', ')}.`,
    );
  }

  let instance: WebAssembly.Instance;
  try {
    instance = await WebAssembly.instantiate(compiled, {});
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new Error(
      `Rejected: "${safeName}" failed to instantiate with zero host imports (${detail}).`,
    );
  }

  const exportsObj = instance.exports as Record<string, unknown>;

  let rawAbiVersion: number | null = null;
  if (typeof exportsObj.mw_abi_version === 'function') {
    try {
      const value = (exportsObj.mw_abi_version as () => unknown)();
      if (typeof value === 'number' && Number.isInteger(value)) {
        rawAbiVersion = value;
      }
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      throw new Error(
        `Rejected: mw_abi_version() trapped in "${safeName}" (${detail}).`,
      );
    }
  }

  const streaming = supportsStreaming(instance.exports);
  let detectedPorts: string[] = [];
  if (supportsStreaming(instance.exports)) {
    try {
      detectedPorts = readStreamPortOrder(instance.exports);
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      throw new Error(
        `Rejected: "${safeName}" declares moonwater-stream-v1 but mw_stream_port_order() failed (${detail}).`,
      );
    }
  }

  let abi: CustomWasmAbi;
  let baseAbiVersion: 1 | 2;
  if (streaming) {
    abi = 'moonwater-stream-v1';
    if (rawAbiVersion === 1 || rawAbiVersion === 2) {
      baseAbiVersion = rawAbiVersion;
    } else if (rawAbiVersion !== null) {
      throw new Error(
        `Rejected: "${safeName}" returned unsupported mw_abi_version()=${rawAbiVersion} (expected 1 or 2).`,
      );
    } else {
      baseAbiVersion = detectedPorts.length > 1 ? 2 : 1;
    }
  } else {
    if (typeof exportsObj.mw_execute !== 'function') {
      throw new Error(
        `Rejected: "${safeName}" does not support moonwater-stream-v1 and is missing required export "mw_execute".`,
      );
    }
    if (rawAbiVersion === 2) {
      abi = 'moonwater-abi-v2';
      baseAbiVersion = 2;
    } else if (rawAbiVersion === 1) {
      abi = 'moonwater-abi-v1';
      baseAbiVersion = 1;
    } else {
      throw new Error(
        `Rejected: "${safeName}" does not implement a supported Moonwater ABI (expected moonwater-stream-v1, moonwater-abi-v2, or moonwater-abi-v1; observed mw_abi_version=${String(rawAbiVersion)}).`,
      );
    }
  }

  const sha256 = new IncrementalSha256().update(copy).digestHex();

  return {
    filename: safeName,
    byteLength: copy.byteLength,
    sha256,
    abi,
    baseAbiVersion,
    supportsStreaming: streaming,
    detectedPorts,
    bytes: copy,
  };
}

/**
 * Inspect a local `.wasm` binary and verify fail-closed that its SHA-256
 * matches an imported recipe's pinned `customArtifact.sha256`.
 */
export async function verifyByoWasmAttachment(
  bytes: Uint8Array,
  filename: string,
  expectedSha256: string,
): Promise<ByoWasmInspection> {
  const inspected = await inspectByoWasmModule(bytes, filename);
  if (inspected.sha256 !== expectedSha256) {
    throw new Error(
      `SHA-256 mismatch for "${inspected.filename}": expected ${expectedSha256}, observed ${inspected.sha256}. Select the exact .wasm module pinned by this recipe.`,
    );
  }
  return inspected;
}

/**
 * Sanitize a `.wasm` filename stem into a valid catalog-style `custom.<stem>` suffix.
 */
export function sanitizeCustomToolStem(filename: string): string {
  const base = filename.split(/[\\/]/).pop() ?? filename;
  const stem = base
    .replace(/\.wasm$/i, '')
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-+|-+$/g, '');
  const trimmed = stem.slice(0, 60).replace(/-+$/g, '');
  return trimmed || 'wasm-step';
}

export function defaultInputPortsForInspection(
  inspection: Pick<ByoWasmInspection, 'supportsStreaming' | 'detectedPorts' | 'baseAbiVersion'>,
): string[] {
  if (inspection.supportsStreaming && inspection.detectedPorts.length > 0) {
    return [...inspection.detectedPorts];
  }
  return inspection.baseAbiVersion === 2 ? ['a', 'b'] : ['input'];
}

export function customArtifactStorageId(stepId: string, sha256: string): string {
  return `${BYO_WASM_ARTIFACT_PREFIX}${stepId}:${sha256}`;
}

export function isByoWasmArtifactId(artifactId: string): boolean {
  return artifactId.startsWith(BYO_WASM_ARTIFACT_PREFIX);
}

/**
 * Construct a synthetic `ToolVersion` descriptor for a BYO-WASM step node so
 * graph layout, port anchors, edge compatibility, and the DAG runner can handle
 * catalog and custom steps uniformly while keeping provenance strictly separated.
 */
export function syntheticToolForCustomStep(step: ComposerStepNode): ToolVersion {
  const custom = step.customArtifact;
  const inputPortNames = custom?.inputPorts ?? ['input'];
  const outputPortName = custom?.outputPort ?? 'output';
  const outputKind = custom?.outputKind ?? 'bytes';

  const inputs: Port[] = inputPortNames.map((name) => ({
    name,
    type: { id: 'bytes', version: '1' },
    required: true,
    semanticContractRef: CUSTOM_WASM_BYTES_SEMANTIC,
  }));

  const outputs: Port[] = [
    {
      name: outputPortName,
      type: outputKind === 'json' ? { id: 'json', version: '1' } : { id: 'bytes', version: '1' },
      required: true,
      semanticContractRef:
        outputKind === 'json' ? CUSTOM_WASM_JSON_SEMANTIC : CUSTOM_WASM_BYTES_SEMANTIC,
    },
  ];

  return {
    ref: { id: step.toolRef.id, version: step.toolRef.version },
    name: custom?.filename ? `${step.toolRef.id} (${custom.filename})` : step.toolRef.id,
    summary: 'User-supplied local WebAssembly module (unverified by the Moonwater catalog).',
    domain: 'custom',
    kind: outputKind === 'json' ? 'reducer' : 'transform',
    maturity: 'experimental',
    tags: ['byo-wasm', 'user-local', 'unverified'],
    inputs,
    outputs,
    documentationRef: '',
    configSchemaRef: '',
    resolvedDefaults: {},
    exampleIds: [],
    evidenceIds: [],
    benchmarkIds: [],
    artifactIds: custom ? [customArtifactStorageId(step.id, custom.sha256)] : [],
  };
}

/**
 * Construct a synthetic `Artifact` descriptor for executing a BYO-WASM step inside
 * `runRecipePipeline`. Never points to a network URL.
 */
export function syntheticArtifactForCustomStep(
  step: ComposerStepNode,
  descriptor: CustomWasmArtifactDescriptor,
  module: ByoWasmModule,
): Artifact {
  const usesV2Envelope =
    descriptor.abi === 'moonwater-abi-v2'
    || descriptor.inputPorts.length > 1
    || module.baseAbiVersion === 2;
  const runtimeInterface = usesV2Envelope ? RECIPE_RUNNER_V2_ABI : RECIPE_RUNNER_ABI;

  return {
    id: customArtifactStorageId(step.id, descriptor.sha256),
    subject: { id: step.toolRef.id, version: step.toolRef.version },
    target: RECIPE_RUNNER_TARGET,
    interface: runtimeInterface,
    demoAdapterId: runtimeInterface,
    buildManifestRef: 'user-local-byo-wasm',
    asset: {
      path: `local://${module.filename}`,
      sha256: descriptor.sha256,
      bytes: module.byteLength,
      mediaType: 'application/wasm',
      redistribution: 'restricted',
    },
  };
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) {
    throw new DOMException('The recipe run was canceled.', 'AbortError');
  }
}

/**
 * Execute a single zero-import user-supplied `.wasm` step locally in memory.
 *
 * Re-verifies the zero-host-imports invariant before instantiating, then executes
 * via `executeStream` when `moonwater-stream-v1` is supported, or via
 * `MoonwaterAbiV2Adapter` / `MoonwaterAbiV1Adapter` otherwise.
 */
export async function executeByoWasmStep(
  input: StepExecutionInput,
): Promise<StepExecutionOutput> {
  const {
    step,
    moduleBytes,
    inputBytes,
    inputPorts,
    inputSource,
    inputPortSources,
    config,
    streamProfile,
    chunkBytes,
    totalModuleBytes,
    timeoutMs,
    signal,
    onStreamProgress,
  } = input;

  throwIfAborted(signal);
  if (timeoutMs <= 0) {
    throw new RecipeTimeoutError(`Timed out before custom step "${step.stepId}".`);
  }

  const copy = copyBytesToArrayBuffer(moduleBytes);
  let compiled: WebAssembly.Module;
  try {
    compiled = await WebAssembly.compile(copy.buffer);
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new WorkbenchError(
      'preparation',
      `Custom WASM module for step "${step.stepId}" failed to compile: ${detail}`,
    );
  }

  // Defense-in-depth zero-host-imports gate prior to instantiation.
  const imports = WebAssembly.Module.imports(compiled);
  if (imports.length > 0) {
    throw new WorkbenchError(
      'preparation',
      `Custom WASM module for step "${step.stepId}" requires ${imports.length} host import(s) and was refused.`,
    );
  }

  let instance: WebAssembly.Instance;
  try {
    instance = await WebAssembly.instantiate(compiled, {});
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    throw new WorkbenchError(
      'preparation',
      `Custom WASM module for step "${step.stepId}" failed to instantiate with zero imports: ${detail}`,
    );
  }
  throwIfAborted(signal);

  const isMultiPort =
    step.artifact.interface === RECIPE_RUNNER_V2_ABI
    || inputPorts !== undefined
    || inputPortSources !== undefined;

  if (supportsStreaming(instance.exports)) {
    const portOrder = readStreamPortOrder(instance.exports);
    const streamInputs: Record<string, StreamInputSource> = {};
    if (isMultiPort) {
      const sources = inputPortSources ?? inputPorts ?? {};
      for (const [portName, src] of Object.entries(sources)) {
        streamInputs[portName] = src;
      }
      if (Object.keys(streamInputs).length === 0 && portOrder.length === 1) {
        streamInputs[portOrder[0]] = inputSource ?? inputBytes;
      }
    } else {
      streamInputs[portOrder[0]] = inputSource ?? inputBytes;
    }

    const profile = streamProfile ?? resolveBrowserExecutionProfile();
    const result = await executeStream(instance.exports, {
      inputs: streamInputs,
      config,
      meta: { maxDecompressedBytes: profile.maxDecompressedBytes },
      chunkBytes: chunkBytes ?? profile.chunkBytes,
      onProgress: onStreamProgress,
    });
    throwIfAborted(signal);
    return {
      outputBytes: result.outputBytes ?? new Uint8Array(0),
      outputBytesOmitted: result.outputBytes === undefined,
      outputBlob: result.outputBlob,
      previewBytes: result.previewBytes,
      inputDigests: result.inputDigests,
      outputDigest: result.outputDigest,
      portOrder: result.portOrder,
      streamed: true,
      chunkBytes: result.chunkBytes,
      warnings: result.warnings,
    };
  }

  // Non-streaming path: enforce browser memory budget before materializing any Blob.
  const configBytes = new TextEncoder().encode(canonicalJson(config));
  const stepTotalInputBytes = isMultiPort
    ? Object.values(inputPortSources ?? inputPorts ?? {}).reduce(
        (sum, src) => sum + sourceByteLength(src),
        0,
      )
    : sourceByteLength(inputSource ?? inputBytes);
  assertAssetBudget({
    inputBytes: stepTotalInputBytes,
    moduleBytes: totalModuleBytes ?? copy.byteLength,
    expectedBytes: 0,
    configBytes: configBytes.byteLength,
    adapterId: step.artifact.interface,
  });

  const exportsObj = instance.exports as Record<string, unknown>;
  const abiVersion =
    typeof exportsObj.mw_abi_version === 'function'
      ? (exportsObj.mw_abi_version as () => number)()
      : 1;

  if (abiVersion === 2) {
    const adapter = new MoonwaterAbiV2Adapter();
    try {
      await adapter.prepare(copy.buffer);
      throwIfAborted(signal);
      const portBuffers: Record<string, ArrayBuffer> = {};
      const sources = inputPortSources ?? inputPorts;
      if (sources && Object.keys(sources).length > 0) {
        for (const [portName, src] of Object.entries(sources)) {
          const raw = await materializeStreamSource(src);
          throwIfAborted(signal);
          portBuffers[portName] = copyBytesToArrayBuffer(raw).buffer;
        }
      } else {
        const singlePort = step.tool.inputs[0]?.name ?? 'input';
        const raw = inputSource ? await materializeStreamSource(inputSource) : inputBytes;
        throwIfAborted(signal);
        portBuffers[singlePort] = copyBytesToArrayBuffer(raw).buffer;
      }
      const result = await adapter.executeMulti(portBuffers, config);
      throwIfAborted(signal);
      return {
        outputBytes: new Uint8Array(result.outputBytes),
        streamed: false,
        warnings: result.warnings,
      };
    } finally {
      adapter.dispose();
    }
  }

  const adapter = new MoonwaterAbiV1Adapter();
  try {
    await adapter.prepare(copy.buffer);
    throwIfAborted(signal);
    const raw = inputSource ? await materializeStreamSource(inputSource) : inputBytes;
    throwIfAborted(signal);
    const result = await adapter.execute(copyBytesToArrayBuffer(raw).buffer, config);
    throwIfAborted(signal);
    return {
      outputBytes: new Uint8Array(result.outputBytes),
      streamed: false,
      warnings: result.warnings,
    };
  } finally {
    adapter.dispose();
  }
}

/**
 * Build an honest browser BYO-WASM run report (distinct from sealed catalog
 * ADR-0008 `schemaVersion: "1"` CLI receipts).
 */
export function buildCustomRunReport(params: {
  recipe: {
    id: string;
    version: string;
    sha256: string;
  };
  customArtifacts: CustomRunReportArtifact[];
  inputs: Record<string, StreamDigest>;
  output: StreamDigest;
}): string {
  const sortedInputs: Record<string, StreamDigest> = {};
  for (const key of Object.keys(params.inputs).sort()) {
    sortedInputs[key] = params.inputs[key];
  }
  const report: CustomRunReport = {
    provenance: 'browser-byo-wasm',
    unverifiedByCatalog: true,
    recipe: {
      id: params.recipe.id,
      version: params.recipe.version,
      sha256: params.recipe.sha256,
    },
    customArtifacts: params.customArtifacts.map((art) => ({
      stepId: art.stepId,
      toolId: art.toolId,
      sha256: art.sha256,
      abi: art.abi,
      source: 'user-local',
    })),
    inputs: sortedInputs,
    output: params.output,
  };
  return `${JSON.stringify(report, null, 2)}\n`;
}

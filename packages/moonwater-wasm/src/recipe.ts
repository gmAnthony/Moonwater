/**
 * Zero-dependency browser & Node 22+ DAG recipe runner for Project Moonwater.
 *
 * Validates acyclic topological order, streams zero-copy `Blob` outputs between
 * streaming steps, assembles canonical ADR-0009 multi-sink JSON bundles, and emits
 * CLI-identical ADR-0008 recipe provenance receipts.
 *
 * License: MIT OR Apache-2.0
 */

import {
  DEFAULT_PREVIEW_LIMIT_BYTES,
  MoonwaterWasmError,
  compileStreamingGzipModule,
  createMoonwaterStreamSession,
  inspectMoonwaterModule,
  runMoonwaterTool,
  type MoonwaterModuleInput,
  type MoonwaterModuleInspection,
  type MoonwaterStreamSession,
  type StreamExecutionMeta,
  type StreamInputSource,
} from './abi.js';
import { canonicalJson } from './canonical.js';
import {
  DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
  MAX_STREAM_CHUNK_BYTES,
  MIN_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
  clampStreamChunkBytes,
  formatByteCount,
  resolveBrowserExecutionProfile,
} from './environment.js';
import {
  buildRecipeReceipt,
  type ReceiptDecompressCodec,
  type ReceiptDigest,
} from './receipt.js';
import { IncrementalSha256, sha256Hex } from './sha256.js';
import type { StageCutStore, StageCutWriter, StreamOutputSink } from './sink.js';

export type RecipeToolRef = {
  id: string;
  version: string;
};

export type RecipeInputBinding = {
  name: string;
  toStep: string;
  toPort: string;
};

export type RecipeOutputBinding = {
  name: string;
  fromStep: string;
  fromPort: string;
};

export type RecipeInputValue = StreamInputSource | readonly StreamInputSource[];

export type RecipeStepSpec = {
  id: string;
  tool: RecipeToolRef;
  config?: Record<string, unknown>;
};

export type RecipeEdgeSpec = {
  fromStep: string;
  fromPort: string;
  toStep: string;
  toPort: string;
};

export type MoonwaterRecipe = {
  ref: RecipeToolRef;
  name?: string;
  summary?: string;
  maturity?: string;
  inputs?: RecipeInputBinding[];
  outputs?: RecipeOutputBinding[];
  steps: RecipeStepSpec[];
  edges: RecipeEdgeSpec[];
  composition?: string;
  compositionReason?: string;
  scientificValidation?: string;
  [key: string]: unknown;
};

export type RecipeTopology = 'linear' | 'fanout' | 'dag';

export type RecipeProgressEvent = {
  stepId: string;
  stepIndex: number;
  totalSteps: number;
  port: string;
  bytesProcessed: number;
  totalBytes: number;
  chunkBytes: number;
};

export type RecipeStepResult = {
  stepId: string;
  tool: RecipeToolRef;
  streamed: boolean;
  chunkBytes?: number;
  outputDigest: ReceiptDigest;
};

export type RecipeNamedOutputResult = {
  name: string;
  fromStep: string;
  fromPort: string;
  outputDigest: ReceiptDigest;
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputBlob: Blob;
  outputTextPreview?: string;
  outputStreamedToSink?: boolean;
};

export type DataFlowPortRole = 'stream-probe' | 'materialize-index' | 'materialize-all' | 'lockstep-stream';

export type DataFlowVolumeProfile = 'expanding' | 'preserving' | 'filtering' | 'fixed-summary';

export type DataFlowComputeWeight = 'light' | 'moderate' | 'heavy';

export type ToolDataFlowHint = {
  inputPorts?: { port: string; role: DataFlowPortRole }[];
  volumeProfile?: DataFlowVolumeProfile;
  computeWeight?: DataFlowComputeWeight;
};

export type RecipeEdgeFlowKind = 'stream-edge' | 'stage-cut';

export type RecipeWavePlan = {
  numWaves: number;
  waveByStepId: Record<string, number>;
  edgeKinds: RecipeEdgeFlowKind[];
};

export type RunMoonwaterRecipeOptions = {
  recipe: MoonwaterRecipe | string;
  resolveModule: (
    toolId: string,
    version: string,
  ) => Promise<MoonwaterModuleInput> | MoonwaterModuleInput;
  inputs: Record<string, RecipeInputValue>;
  chunkBytes?: number;
  meta?: StreamExecutionMeta;
  inlineOutputLimitBytes?: number;
  previewLimitBytes?: number;
  decompress?: ReceiptDecompressCodec;
  /**
   * Optional pre-loaded `moonwater.gzip-decompress` streaming module used when
   * `decompress` is set. When omitted, resolved via `resolveModule('moonwater.gzip-decompress', '1.0.0')`.
   */
  gzipDecompressModule?: MoonwaterModuleInput;
  moonwaterVersion?: string;
  toolDataFlow?: Record<string, ToolDataFlowHint>;
  /**
   * Optional streaming destination for single-output / JSON-bundle recipes.
   */
  outputSink?: StreamOutputSink;
  /**
   * Optional per-port streaming destinations for ADR-0026 recipes declaring
   * named `"outputs"` (e.g., `{ alignments: bamSink, index: baiSink }`).
   */
  outputSinks?: Record<string, StreamOutputSink>;
  /**
   * Optional persistent or disk-backed `StageCutStore` (e.g. `createOpfsStageStore`)
   * for streaming `StageCut` boundary intermediates out of JS heap RAM and
   * optionally resuming across crashes/reloads.
   */
  stageStore?: StageCutStore;
  /**
   * When `true` and `stageStore` implements `getCommitted(key)`, reuse verified
   * committed `StageCut` checkpoints instead of re-executing already-completed
   * earlier-wave steps. Default: `false`.
   */
  resumeFromCheckpoints?: boolean;
  onProgress?: (event: RecipeProgressEvent) => void;
};

export type RunMoonwaterRecipeResult = {
  recipe: { id: string; version: string; sha256: string };
  topology: RecipeTopology;
  wavePlan: RecipeWavePlan;
  stepOrder: string[];
  sinkStepIds: string[];
  steps: RecipeStepResult[];
  inputDigests: Record<string, ReceiptDigest>;
  outputDigest: ReceiptDigest;
  outputBytes?: Uint8Array<ArrayBuffer>;
  outputBlob: Blob;
  outputTextPreview?: string;
  outputStreamedToSink?: boolean;
  /** Named outputs populated when the recipe declares ADR-0026 `"outputs"`. */
  outputs?: Record<string, RecipeNamedOutputResult>;
  resumedStepIds?: string[];
  receiptJson: string;
};

type PlannedStep = {
  spec: RecipeStepSpec;
  inEdges: RecipeEdgeSpec[];
  extInputs: RecipeInputBinding[];
  outCount: number;
};

type RecipePlan = {
  orderedSteps: PlannedStep[];
  topology: RecipeTopology;
  sinkStepIds: string[];
  hasExplicitInputs: boolean;
  hasExplicitOutputs: boolean;
  outputs: RecipeOutputBinding[];
  requiredInputNames: string[];
  legacyRootStepId?: string;
};

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseRecipeInput(raw: MoonwaterRecipe | string): MoonwaterRecipe {
  let parsed: unknown;
  if (typeof raw === 'string') {
    try {
      parsed = JSON.parse(raw);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `Recipe JSON could not be parsed: ${detail}`,
      });
    }
  } else {
    parsed = raw;
  }

  if (!isPlainObject(parsed)) {
    throw new MoonwaterWasmError({
      kind: 'invalid_recipe',
      message: 'Recipe must be a JSON object.',
    });
  }
  const ref = parsed.ref;
  if (!isPlainObject(ref) || typeof ref.id !== 'string' || !ref.id || typeof ref.version !== 'string' || !ref.version) {
    throw new MoonwaterWasmError({
      kind: 'invalid_recipe',
      message: 'Recipe must include non-empty `ref.id` and `ref.version`.',
    });
  }
  if (typeof parsed.composition === 'string' && parsed.composition !== 'compatible') {
    throw new MoonwaterWasmError({
      kind: 'incompatible_recipe',
      message: `Recipe composition is "${parsed.composition}"; only "compatible" recipes can execute.`,
    });
  }
  if (!Array.isArray(parsed.steps) || parsed.steps.length === 0) {
    throw new MoonwaterWasmError({
      kind: 'invalid_recipe',
      message: 'Recipe must define at least one step.',
    });
  }
  if (!Array.isArray(parsed.edges)) {
    throw new MoonwaterWasmError({
      kind: 'invalid_recipe',
      message: 'Recipe must define an `edges` array.',
    });
  }
  return parsed as MoonwaterRecipe;
}

function planRecipeDag(recipe: MoonwaterRecipe): RecipePlan {
  const stepById = new Map<string, RecipeStepSpec>();
  const declIndex = new Map<string, number>();

  for (const [idx, step] of recipe.steps.entries()) {
    if (!step || typeof step.id !== 'string' || step.id.length === 0) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `steps[${idx}] has an empty or invalid id.`,
      });
    }
    if (stepById.has(step.id)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `Recipe contains duplicate step id "${step.id}".`,
      });
    }
    if (!step.tool || !step.tool.id || !step.tool.version) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `Step "${step.id}" must specify non-empty tool id and version.`,
      });
    }
    stepById.set(step.id, step);
    declIndex.set(step.id, idx);
  }

  const inEdgesByStep = new Map<string, RecipeEdgeSpec[]>();
  const outEdgesByStep = new Map<string, RecipeEdgeSpec[]>();
  const extInputsByStep = new Map<string, RecipeInputBinding[]>();
  const inDegree = new Map<string, number>();
  const boundTargetPorts = new Set<string>();

  for (const step of recipe.steps) {
    inEdgesByStep.set(step.id, []);
    outEdgesByStep.set(step.id, []);
    extInputsByStep.set(step.id, []);
    inDegree.set(step.id, 0);
  }

  for (const [idx, edge] of recipe.edges.entries()) {
    if (!stepById.has(edge.fromStep)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `edges[${idx}] references unknown fromStep "${edge.fromStep}".`,
      });
    }
    if (!stepById.has(edge.toStep)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `edges[${idx}] references unknown toStep "${edge.toStep}".`,
      });
    }
    if (edge.fromStep === edge.toStep) {
      throw new MoonwaterWasmError({
        kind: 'cycle_detected',
        message: `Step "${edge.fromStep}" cannot have a self-edge.`,
      });
    }
    if (!edge.fromPort || !edge.toPort) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `edges[${idx}] must specify non-empty fromPort and toPort.`,
      });
    }
    const targetKey = `${edge.toStep}\0${edge.toPort}`;
    if (boundTargetPorts.has(targetKey)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `Target port "${edge.toStep}.${edge.toPort}" has multiple bindings.`,
      });
    }
    boundTargetPorts.add(targetKey);
    inEdgesByStep.get(edge.toStep)!.push(edge);
    outEdgesByStep.get(edge.fromStep)!.push(edge);
    inDegree.set(edge.toStep, (inDegree.get(edge.toStep) ?? 0) + 1);
  }

  const explicitInputs = Array.isArray(recipe.inputs) ? recipe.inputs : [];
  const hasExplicitInputs = explicitInputs.length > 0;
  const requiredInputNamesSet = new Set<string>();

  for (const [idx, binding] of explicitInputs.entries()) {
    if (!binding || !binding.name || !binding.toStep || !binding.toPort) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `inputs[${idx}] must specify non-empty name, toStep, and toPort.`,
      });
    }
    if (!stepById.has(binding.toStep)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `inputs[${idx}] references unknown toStep "${binding.toStep}".`,
      });
    }
    const targetKey = `${binding.toStep}\0${binding.toPort}`;
    if (boundTargetPorts.has(targetKey)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `Target port "${binding.toStep}.${binding.toPort}" is bound more than once.`,
      });
    }
    boundTargetPorts.add(targetKey);
    extInputsByStep.get(binding.toStep)!.push(binding);
    requiredInputNamesSet.add(binding.name);
  }

  // Deterministic Kahn's topological sort (tie-breaking by recipe.steps declaration order).
  const ready: string[] = [];
  for (const step of recipe.steps) {
    if ((inDegree.get(step.id) ?? 0) === 0) {
      ready.push(step.id);
    }
  }
  const sortReady = () => ready.sort((a, b) => declIndex.get(a)! - declIndex.get(b)!);
  sortReady();

  const orderedIds: string[] = [];
  while (ready.length > 0) {
    const current = ready.shift()!;
    orderedIds.push(current);
    for (const edge of outEdgesByStep.get(current)!) {
      const nextDeg = (inDegree.get(edge.toStep) ?? 1) - 1;
      inDegree.set(edge.toStep, nextDeg);
      if (nextDeg === 0) {
        ready.push(edge.toStep);
        sortReady();
      }
    }
  }

  if (orderedIds.length !== recipe.steps.length) {
    throw new MoonwaterWasmError({
      kind: 'cycle_detected',
      message: 'Recipe contains a cycle and cannot be topologically ordered.',
    });
  }

  const orderedSteps: PlannedStep[] = orderedIds.map((id) => ({
    spec: stepById.get(id)!,
    inEdges: inEdgesByStep.get(id)!,
    extInputs: extInputsByStep.get(id)!,
    outCount: outEdgesByStep.get(id)!.length,
  }));

  const rootSteps = orderedSteps.filter((step) => step.inEdges.length === 0);
  let legacyRootStepId: string | undefined;
  if (!hasExplicitInputs) {
    if (rootSteps.length !== 1) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `Legacy single-input recipe (without \`inputs\`) must have exactly 1 root step; found ${rootSteps.length}.`,
      });
    }
    legacyRootStepId = rootSteps[0].spec.id;
  }

  const sinkStepIds = orderedSteps
    .filter((step) => step.outCount === 0)
    .map((step) => step.spec.id);
  if (sinkStepIds.length === 0) {
    throw new MoonwaterWasmError({
      kind: 'invalid_recipe',
      message: 'Recipe has no terminal sink steps.',
    });
  }

  const explicitOutputs = Array.isArray(recipe.outputs) ? recipe.outputs : [];
  if (recipe.outputs !== undefined && (!Array.isArray(recipe.outputs) || recipe.outputs.length === 0)) {
    throw new MoonwaterWasmError({
      kind: 'invalid_recipe',
      message: 'Recipe `outputs` must be a non-empty array when present.',
    });
  }
  const hasExplicitOutputs = explicitOutputs.length > 0;
  const seenOutputNames = new Set<string>();
  const boundOutputSteps = new Set<string>();
  for (const [idx, binding] of explicitOutputs.entries()) {
    if (!binding || !binding.name || !binding.fromStep || !binding.fromPort) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `outputs[${idx}] must specify non-empty name, fromStep, and fromPort.`,
      });
    }
    if (seenOutputNames.has(binding.name)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `Duplicate recipe output name "${binding.name}".`,
      });
    }
    if (!stepById.has(binding.fromStep)) {
      throw new MoonwaterWasmError({
        kind: 'invalid_recipe',
        message: `outputs[${idx}] references unknown fromStep "${binding.fromStep}".`,
      });
    }
    seenOutputNames.add(binding.name);
    boundOutputSteps.add(binding.fromStep);
  }
  if (hasExplicitOutputs) {
    for (const sinkId of sinkStepIds) {
      if (!boundOutputSteps.has(sinkId)) {
        throw new MoonwaterWasmError({
          kind: 'invalid_recipe',
          message: `Terminal sink step "${sinkId}" is not bound by any entry in recipe \`outputs\`.`,
        });
      }
    }
  }

  const hasFanIn = orderedSteps.some((step) => step.inEdges.length + step.extInputs.length > 1);
  const hasFanOut = orderedSteps.some((step) => step.outCount > 1);
  let topology: RecipeTopology;
  if (hasExplicitInputs || hasExplicitOutputs || hasFanIn) {
    topology = 'dag';
  } else if (hasFanOut || sinkStepIds.length > 1) {
    topology = 'fanout';
  } else {
    topology = 'linear';
  }

  const requiredInputNames = hasExplicitInputs
    ? [...requiredInputNamesSet].sort()
    : ['input'];

  return {
    orderedSteps,
    topology,
    sinkStepIds,
    hasExplicitInputs,
    hasExplicitOutputs,
    outputs: explicitOutputs,
    requiredInputNames,
    legacyRootStepId,
  };
}

function isSourceArray(value: RecipeInputValue): value is readonly StreamInputSource[] {
  return Array.isArray(value);
}

function variadicPortDigest(itemDigests: readonly ReceiptDigest[]): ReceiptDigest {
  let totalBytes = 0;
  for (const item of itemDigests) {
    totalBytes += item.bytes;
  }
  const canonical = canonicalJson(itemDigests.map((d) => ({ bytes: d.bytes, sha256: d.sha256 })));
  return {
    bytes: totalBytes,
    sha256: sha256Hex(new TextEncoder().encode(canonical)),
  };
}

async function hashSourceIncrementally(
  source: StreamInputSource,
  chunkBytes: number,
): Promise<ReceiptDigest> {
  const hasher = new IncrementalSha256();
  if (source instanceof Uint8Array) {
    hasher.update(source);
    return { bytes: hasher.totalBytes(), sha256: hasher.digestHex() };
  }
  const step = Math.max(1, Math.min(chunkBytes, MAX_STREAM_CHUNK_BYTES));
  for (let offset = 0; offset < source.size; offset += step) {
    const end = Math.min(source.size, offset + step);
    const chunk = new Uint8Array(await source.slice(offset, end).arrayBuffer());
    hasher.update(chunk);
  }
  return { bytes: hasher.totalBytes(), sha256: hasher.digestHex() };
}

async function hashRecipeInputIncrementally(
  value: RecipeInputValue,
  chunkBytes: number,
): Promise<ReceiptDigest> {
  if (isSourceArray(value)) {
    const itemDigests: ReceiptDigest[] = [];
    for (const item of value) {
      itemDigests.push(await hashSourceIncrementally(item, chunkBytes));
    }
    return variadicPortDigest(itemDigests);
  }
  return hashSourceIncrementally(value, chunkBytes);
}

type CachedModuleInfo = {
  compiled: WebAssembly.Module;
  inspection: MoonwaterModuleInspection;
};

async function compileCachedModuleInfo(raw: MoonwaterModuleInput): Promise<CachedModuleInfo> {
  let compiled: WebAssembly.Module;
  if (raw instanceof WebAssembly.Module) {
    compiled = raw;
  } else {
    const copy = new Uint8Array(raw.byteLength);
    copy.set(raw instanceof Uint8Array ? raw : new Uint8Array(raw));
    compiled = await WebAssembly.compile(copy);
  }
  const inspection = await inspectMoonwaterModule(compiled);
  return { compiled, inspection };
}

const DEFAULT_EXPANDING_TOOLS = new Set([
  'moonwater.gzip-decompress',
  'moonwater.bed-slop',
  'moonwater.bed-windows',
]);

const DEFAULT_FILTERING_TOOLS = new Set([
  'moonwater.seq-filter',
  'moonwater.vcf-filter',
  'moonwater.vcf-bed-intersect',
  'moonwater.bed-sample',
]);

function resolveToolHint(
  step: RecipeStepSpec,
  toolDataFlow?: Record<string, ToolDataFlowHint>,
): ToolDataFlowHint | undefined {
  if (!toolDataFlow) return undefined;
  return (
    toolDataFlow[step.id]
    ?? toolDataFlow[`${step.tool.id}@${step.tool.version}`]
    ?? toolDataFlow[step.tool.id]
  );
}

function resolvePortRole(
  step: RecipeStepSpec,
  portName: string,
  inspection: MoonwaterModuleInspection,
  toolDataFlow?: Record<string, ToolDataFlowHint>,
): DataFlowPortRole {
  if (!inspection.supportsStreaming || !inspection.streamPortOrder?.length) {
    return 'materialize-all';
  }
  const hint = resolveToolHint(step, toolDataFlow);
  if (hint?.inputPorts) {
    const found = hint.inputPorts.find((p) => p.port === portName);
    if (found) return found.role;
  }
  const order = inspection.streamPortOrder;
  return order[order.length - 1] === portName ? 'stream-probe' : 'materialize-index';
}

function resolveVolumeProfile(
  step: RecipeStepSpec,
  toolDataFlow?: Record<string, ToolDataFlowHint>,
): DataFlowVolumeProfile {
  const hint = resolveToolHint(step, toolDataFlow);
  if (hint?.volumeProfile) return hint.volumeProfile;
  if (DEFAULT_EXPANDING_TOOLS.has(step.tool.id)) return 'expanding';
  if (DEFAULT_FILTERING_TOOLS.has(step.tool.id)) return 'filtering';
  return 'preserving';
}

function chooseComponentChunkBytes(
  explicitChunkBytes: number | undefined,
  defaultChunkBytes: number,
  rootStep: RecipeStepSpec,
  feedsStreamEdge: boolean,
  toolDataFlow?: Record<string, ToolDataFlowHint>,
): number {
  if (explicitChunkBytes !== undefined) {
    if (!Number.isSafeInteger(explicitChunkBytes) || explicitChunkBytes <= 0) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: 'Streaming `chunkBytes` must be a positive safe integer.',
      });
    }
    if (explicitChunkBytes > MAX_STREAM_CHUNK_BYTES) {
      throw new MoonwaterWasmError({
        kind: 'limit',
        status: 4,
        message: `Streaming chunkBytes (${explicitChunkBytes}) exceeds the ${MAX_STREAM_CHUNK_BYTES}-byte safe ceiling.`,
      });
    }
    return explicitChunkBytes;
  }

  const vol = resolveVolumeProfile(rootStep, toolDataFlow);
  let target = defaultChunkBytes;
  if (vol === 'expanding') {
    target = feedsStreamEdge ? 128 * 1024 : 256 * 1024;
  } else if (vol === 'filtering') {
    target = Math.max(defaultChunkBytes, 512 * 1024);
  }
  return clampStreamChunkBytes(Math.max(MIN_STREAM_CHUNK_BYTES, target));
}

function planRecipeWaves(
  recipe: MoonwaterRecipe,
  plan: RecipePlan,
  moduleByStepId: Map<string, CachedModuleInfo>,
  toolDataFlow?: Record<string, ToolDataFlowHint>,
): RecipeWavePlan {
  const n = plan.orderedSteps.length;
  const stepIndexById = new Map<string, number>();
  for (let i = 0; i < n; i += 1) {
    stepIndexById.set(plan.orderedSteps[i].spec.id, i);
  }

  const incomingByStep: number[][] = Array.from({ length: n }, () => []);
  const outgoingByStep: number[][] = Array.from({ length: n }, () => []);
  for (let eIdx = 0; eIdx < recipe.edges.length; eIdx += 1) {
    const edge = recipe.edges[eIdx];
    incomingByStep[stepIndexById.get(edge.toStep)!].push(eIdx);
    outgoingByStep[stepIndexById.get(edge.fromStep)!].push(eIdx);
  }

  const edgeKinds: RecipeEdgeFlowKind[] = new Array(recipe.edges.length).fill('stage-cut');

  // Step 1: Tentatively select at most one incoming stream-probe StreamEdge per step
  // when both producer and consumer export moonwater-stream-v1 and the target port
  // is the final ingestion port (so any prior materialize-index ports are already closed).
  for (let toIdx = 0; toIdx < n; toIdx += 1) {
    const toStep = plan.orderedSteps[toIdx].spec;
    const toInfo = moduleByStepId.get(toStep.id)!.inspection;
    if (!toInfo.supportsStreaming || !toInfo.streamPortOrder?.length) continue;
    const probePort = toInfo.streamPortOrder[toInfo.streamPortOrder.length - 1];

    let chosenStream = false;
    for (const eIdx of incomingByStep[toIdx]) {
      const edge = recipe.edges[eIdx];
      const fromInfo = moduleByStepId.get(edge.fromStep)!.inspection;
      const role = resolvePortRole(toStep, edge.toPort, toInfo, toolDataFlow);
      if (!chosenStream && fromInfo.supportsStreaming && role === 'stream-probe' && edge.toPort === probePort) {
        edgeKinds[eIdx] = 'stream-edge';
        chosenStream = true;
      }
    }
  }

  // Step 2: Fixed-point wave assignment + mixed-output normalization + demand pull.
  const waveOfStep = new Array<number>(n).fill(0);
  for (let pass = 0; pass <= recipe.edges.length; pass += 1) {
    let mixedDemoted = false;
    for (const outList of outgoingByStep) {
      const hasCut = outList.some((ei) => edgeKinds[ei] === 'stage-cut');
      const hasStream = outList.some((ei) => edgeKinds[ei] === 'stream-edge');
      if (hasCut && hasStream) {
        for (const ei of outList) edgeKinds[ei] = 'stage-cut';
        mixedDemoted = true;
      }
    }

    waveOfStep.fill(0);
    for (let idx = 0; idx < n; idx += 1) {
      let w = 0;
      for (const ei of incomingByStep[idx]) {
        const parentW = waveOfStep[stepIndexById.get(recipe.edges[ei].fromStep)!];
        w = Math.max(w, edgeKinds[ei] === 'stage-cut' ? parentW + 1 : parentW);
      }
      waveOfStep[idx] = w;
    }

    for (let u = n - 1; u >= 0; u -= 1) {
      const outList = outgoingByStep[u];
      if (outList.length > 0 && outList.every((ei) => edgeKinds[ei] === 'stream-edge')) {
        let minChildWave = Number.POSITIVE_INFINITY;
        for (const ei of outList) {
          const toIdx = stepIndexById.get(recipe.edges[ei].toStep)!;
          if (waveOfStep[toIdx] < minChildWave) minChildWave = waveOfStep[toIdx];
        }
        if (Number.isFinite(minChildWave) && minChildWave > waveOfStep[u]) {
          waveOfStep[u] = minChildWave;
        }
      }
    }

    let crossWaveDemoted = false;
    for (let ei = 0; ei < recipe.edges.length; ei += 1) {
      if (edgeKinds[ei] === 'stream-edge') {
        const edge = recipe.edges[ei];
        const fromW = waveOfStep[stepIndexById.get(edge.fromStep)!];
        const toW = waveOfStep[stepIndexById.get(edge.toStep)!];
        if (fromW !== toW) {
          edgeKinds[ei] = 'stage-cut';
          crossWaveDemoted = true;
        }
      }
    }

    if (!mixedDemoted && !crossWaveDemoted) break;
  }

  let maxWave = 0;
  const waveByStepId: Record<string, number> = {};
  for (let i = 0; i < n; i += 1) {
    waveByStepId[plan.orderedSteps[i].spec.id] = waveOfStep[i];
    if (waveOfStep[i] > maxWave) maxWave = waveOfStep[i];
  }

  return {
    numWaves: maxWave + 1,
    waveByStepId,
    edgeKinds,
  };
}

function concatOwnedChunks(chunks: Uint8Array<ArrayBuffer>[], totalBytes: number): Uint8Array<ArrayBuffer> {
  if (totalBytes === 0 || chunks.length === 0) return new Uint8Array(0);
  if (chunks.length === 1 && chunks[0].byteLength === totalBytes) return chunks[0].slice();
  const out = new Uint8Array(totalBytes);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.byteLength;
  }
  return out;
}

function computeStageCutCheckpointKey(params: {
  recipeSha256: string;
  stepId: string;
  tool: RecipeToolRef;
  config: Record<string, unknown>;
  inputDigestsOfStep: Record<string, ReceiptDigest>;
}): string {
  return sha256Hex(
    new TextEncoder().encode(
      canonicalJson({
        recipeSha256: params.recipeSha256,
        stepId: params.stepId,
        tool: { id: params.tool.id, version: params.tool.version },
        config: params.config,
        inputDigestsOfStep: params.inputDigestsOfStep,
      }),
    ),
  );
}

function stepPortForbidsGzipDecompress(toolId: string, portName: string): boolean {
  if (toolId === 'moonwater.gzip-decompress' || toolId === 'moonwater.bcf-to-vcf') {
    return true;
  }
  if (toolId === 'moonwater.mlp-infer' && portName === 'model') {
    return true;
  }
  if (
    (toolId === 'moonwater.bam-depth'
      || toolId === 'moonwater.bam-allele-counts'
      || toolId === 'moonwater.bam-chimeric')
    && portName === 'alignments'
  ) {
    return true;
  }
  return (
    toolId === 'moonwater.bam-stats'
    || toolId === 'moonwater.bam-umi-stats'
    || toolId === 'moonwater.bam-mod-pileup'
    || toolId === 'moonwater.bam-redact'
    || toolId === 'moonwater.bam-cat'
    || toolId === 'moonwater.bam-filter'
    || toolId === 'moonwater.bam-index'
  );
}

async function pumpSourceIntoSessionPort(
  session: MoonwaterStreamSession,
  port: string,
  source: StreamInputSource,
  chunkBytes: number,
  portHasher: IncrementalSha256 | undefined,
  onEmit: (view: Uint8Array) => void,
  onProgress?: (bytesProcessed: number, totalBytes: number) => void,
  afterStep?: () => Promise<void>,
  skipHash = false,
  gzSession?: MoonwaterStreamSession,
): Promise<void> {
  const activeHasher = skipHash ? undefined : portHasher;
  const forwardDecompressed = (decompressedView: Uint8Array) => {
    if (decompressedView.byteLength === 0) return;
    session.push(port, decompressedView, onEmit);
  };
  try {
    if (source instanceof Uint8Array) {
      const totalBytes = source.byteLength;
      if (totalBytes === 0) {
        onProgress?.(0, 0);
      } else {
        for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
          const end = Math.min(totalBytes, offset + chunkBytes);
          const slice = source.subarray(offset, end);
          activeHasher?.update(slice);
          if (gzSession) {
            gzSession.push('compressed', slice, forwardDecompressed);
          } else {
            session.push(port, slice, onEmit);
          }
          if (afterStep) await afterStep();
          onProgress?.(end, totalBytes);
        }
      }
    } else {
      const totalBytes = source.size;
      if (totalBytes === 0) {
        onProgress?.(0, 0);
      } else {
        for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
          const end = Math.min(totalBytes, offset + chunkBytes);
          const chunk = new Uint8Array(await source.slice(offset, end).arrayBuffer());
          activeHasher?.update(chunk);
          if (gzSession) {
            gzSession.push('compressed', chunk, forwardDecompressed);
          } else {
            session.push(port, chunk, onEmit);
          }
          if (afterStep) await afterStep();
          onProgress?.(end, totalBytes);
        }
      }
    }
    if (gzSession) {
      gzSession.endPort('compressed', forwardDecompressed);
      if (afterStep) await afterStep();
      gzSession.finish(forwardDecompressed);
      if (afterStep) await afterStep();
    }
  } finally {
    gzSession?.dispose();
  }
  session.endPort(port, onEmit);
  if (afterStep) await afterStep();
}

async function pumpVariadicIntoSessionPort(
  session: MoonwaterStreamSession,
  port: string,
  sources: readonly StreamInputSource[],
  chunkBytes: number,
  onEmit: (view: Uint8Array) => void,
  onProgress?: (bytesProcessed: number, totalBytes: number) => void,
  afterStep?: () => Promise<void>,
): Promise<ReceiptDigest> {
  if (!session.endItem) {
    throw new MoonwaterWasmError({
      kind: 'unsupported_abi',
      message: `Variadic port "${port}" requires a moonwater-stream-v2 module exporting mw_stream_end_item.`,
    });
  }
  const totalBytesAll = sources.reduce(
    (sum, src) => sum + (src instanceof Uint8Array ? src.byteLength : src.size),
    0,
  );
  let processedAll = 0;
  const itemDigests: ReceiptDigest[] = [];

  for (const src of sources) {
    const itemHasher = new IncrementalSha256();
    if (src instanceof Uint8Array) {
      const len = src.byteLength;
      for (let offset = 0; offset < len; offset += chunkBytes) {
        const end = Math.min(len, offset + chunkBytes);
        const slice = src.subarray(offset, end);
        itemHasher.update(slice);
        session.push(port, slice, onEmit);
        if (afterStep) await afterStep();
        processedAll += slice.byteLength;
        onProgress?.(processedAll, totalBytesAll);
      }
    } else {
      const len = src.size;
      for (let offset = 0; offset < len; offset += chunkBytes) {
        const end = Math.min(len, offset + chunkBytes);
        const chunk = new Uint8Array(await src.slice(offset, end).arrayBuffer());
        itemHasher.update(chunk);
        session.push(port, chunk, onEmit);
        if (afterStep) await afterStep();
        processedAll += chunk.byteLength;
        onProgress?.(processedAll, totalBytesAll);
      }
    }
    session.endItem(port, onEmit);
    if (afterStep) await afterStep();
    itemDigests.push({
      bytes: itemHasher.totalBytes(),
      sha256: itemHasher.digestHex(),
    });
  }

  session.endPort(port, onEmit);
  if (afterStep) await afterStep();
  return variadicPortDigest(itemDigests);
}

/**
 * Execute a Moonwater recipe DAG in browser or Node 22+.
 *
 * Uses placement-aware wave decomposition and lockstep multi-instance
 * `moonwater-stream-v1`/`v2` trees within each wave (avoiding intermediate `Blob`
 * materializations across compatible streaming edges), supports ADR-0026 variadic
 * inputs and single-pass named binary outputs (`outputSinks`), falls back cleanly at
 * `StageCut` boundaries and for legacy `abi-v1`/`abi-v2` steps, supports
 * streaming final outputs to `outputSink` and spilling/resuming `StageCut`
 * intermediates through `stageStore` (e.g. OPFS), assembles canonical ADR-0009
 * multi-sink JSON bundles, and emits CLI-identical ADR-0008 receipts.
 */
export async function runMoonwaterRecipe(
  options: RunMoonwaterRecipeOptions,
): Promise<RunMoonwaterRecipeResult> {
  const finalSink = options.outputSink;
  const namedSinks = options.outputSinks;
  let finalSinkHandled = false;
  const finishedNamedSinks = new Set<string>();
  const abortFinalSinkSafely = async (reason: unknown) => {
    if (finalSink && !finalSinkHandled) {
      finalSinkHandled = true;
      try {
        await finalSink.abort?.(reason);
      } catch {
        // Preserve the original failure reason.
      }
    }
    if (namedSinks) {
      for (const [name, sink] of Object.entries(namedSinks)) {
        if (finishedNamedSinks.has(name)) continue;
        finishedNamedSinks.add(name);
        try {
          await sink.abort?.(reason);
        } catch {
          // Preserve the original failure reason.
        }
      }
    }
  };

  try {
    const recipe = parseRecipeInput(options.recipe);
    const plan = planRecipeDag(recipe);
    const recipeSha256 = sha256Hex(new TextEncoder().encode(canonicalJson(recipe)));

    // Validate outputSink vs outputSinks against recipe output contract.
    if (finalSink !== undefined && namedSinks !== undefined) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: 'Cannot specify both `outputSink` and `outputSinks`.',
      });
    }
    if (plan.hasExplicitOutputs && finalSink !== undefined) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: `Recipe "${recipe.ref.id}@${recipe.ref.version}" declares named \`outputs\`; pass \`outputSinks\` keyed by output name instead of \`outputSink\`.`,
      });
    }
    if (!plan.hasExplicitOutputs && namedSinks !== undefined) {
      throw new MoonwaterWasmError({
        kind: 'config',
        status: 3,
        message: `Recipe "${recipe.ref.id}@${recipe.ref.version}" does not declare named \`outputs\`; pass \`outputSink\` instead of \`outputSinks\`.`,
      });
    }
    if (namedSinks !== undefined) {
      const declaredOutNames = new Set(plan.outputs.map((b) => b.name));
      for (const sinkName of Object.keys(namedSinks)) {
        if (!declaredOutNames.has(sinkName)) {
          throw new MoonwaterWasmError({
            kind: 'config',
            status: 3,
            message: `Unknown output sink "${sinkName}" for recipe "${recipe.ref.id}@${recipe.ref.version}".`,
          });
        }
      }
    }

    // Validate supplied external inputs match the recipe contract.
    const requiredSet = new Set(plan.requiredInputNames);
    for (const name of plan.requiredInputNames) {
      if (!Object.prototype.hasOwnProperty.call(options.inputs, name)) {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: `Missing required recipe input "${name}".`,
        });
      }
    }
    for (const suppliedName of Object.keys(options.inputs)) {
      if (!requiredSet.has(suppliedName)) {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: `Unexpected recipe input "${suppliedName}".`,
        });
      }
    }

    const profile = resolveBrowserExecutionProfile();
    const defaultChunkBytes = options.chunkBytes ?? profile.chunkBytes;
    const inlineOutputLimitBytes =
      options.inlineOutputLimitBytes !== undefined
        ? Math.max(0, Math.floor(options.inlineOutputLimitBytes))
        : STREAM_INLINE_OUTPUT_LIMIT_BYTES;
    const previewLimitBytes =
      options.previewLimitBytes !== undefined
        ? Math.max(0, Math.floor(options.previewLimitBytes))
        : DEFAULT_PREVIEW_LIMIT_BYTES;

    // Cache compiled + inspected zero-import WebAssembly.Module per tool@version.
    const moduleCache = new Map<string, CachedModuleInfo>();
    async function getModuleInfo(tool: RecipeToolRef): Promise<CachedModuleInfo> {
      const key = `${tool.id}@${tool.version}`;
      const existing = moduleCache.get(key);
      if (existing) return existing;
      const raw = await options.resolveModule(tool.id, tool.version);
      const info = await compileCachedModuleInfo(raw);
      moduleCache.set(key, info);
      return info;
    }

    const moduleByStepId = new Map<string, CachedModuleInfo>();
    for (const planned of plan.orderedSteps) {
      moduleByStepId.set(planned.spec.id, await getModuleInfo(planned.spec.tool));
    }

    // Validate explicit opt-in decompression policy (ADR-0008).
    const decompressExtSet = new Set<string>();
    let normalizedDecompress: ReceiptDecompressCodec = null;
    if (options.decompress !== undefined && options.decompress !== null) {
      if (options.decompress === 'gzip') {
        if (plan.hasExplicitInputs) {
          throw new MoonwaterWasmError({
            kind: 'config',
            status: 3,
            message: `Global \`decompress: "gzip"\` is not supported for multi-input recipe "${recipe.ref.id}@${recipe.ref.version}" (pass a port map).`,
          });
        }
        decompressExtSet.add('input');
        normalizedDecompress = 'gzip';
      } else if (isPlainObject(options.decompress)) {
        const keys = Object.keys(options.decompress).sort();
        if (keys.length === 0) {
          throw new MoonwaterWasmError({
            kind: 'config',
            status: 3,
            message: 'Option `decompress` port map must be non-empty (pass `null` or omit when no ports are decompressed).',
          });
        }
        const normalizedMap: Record<string, 'gzip'> = {};
        for (const extName of keys) {
          if (!requiredSet.has(extName)) {
            throw new MoonwaterWasmError({
              kind: 'config',
              status: 3,
              message: `Option \`decompress\` references unknown recipe input "${extName}" (expected one of [${plan.requiredInputNames.join(', ')}]).`,
            });
          }
          const codec = options.decompress[extName];
          if (codec !== 'gzip') {
            throw new MoonwaterWasmError({
              kind: 'config',
              status: 3,
              message: `Unsupported decompress codec "${String(codec)}" for recipe input "${extName}" (expected "gzip").`,
            });
          }
          decompressExtSet.add(extName);
          normalizedMap[extName] = 'gzip';
        }
        normalizedDecompress = plan.hasExplicitInputs ? normalizedMap : 'gzip';
      } else {
        throw new MoonwaterWasmError({
          kind: 'config',
          status: 3,
          message: 'Option `decompress` must be `"gzip"`, a port-to-`"gzip"` map, or `null`.',
        });
      }

      for (const extName of decompressExtSet) {
        if (isSourceArray(options.inputs[extName])) {
          throw new MoonwaterWasmError({
            kind: 'config',
            status: 3,
            message: `Cannot combine gzip decompression with variadic recipe input "${extName}".`,
          });
        }
        if (!plan.hasExplicitInputs) {
          const rootStep = plan.orderedSteps.find((p) => p.spec.id === plan.legacyRootStepId);
          if (rootStep) {
            const info = moduleByStepId.get(rootStep.spec.id)!;
            const toPort = info.inspection.streamPortOrder?.[0] ?? 'input';
            const spec = info.inspection.streamPortSpecs?.find((s) => s.name === toPort);
            if (spec?.variadic) {
              throw new MoonwaterWasmError({
                kind: 'config',
                status: 3,
                message: `Cannot combine gzip decompression with variadic port "${toPort}" on ${rootStep.spec.tool.id}.`,
              });
            }
            if (stepPortForbidsGzipDecompress(rootStep.spec.tool.id, toPort)) {
              throw new MoonwaterWasmError({
                kind: 'config',
                status: 3,
                message: `Cannot combine gzip decompression with binary/BGZF port "${toPort}" on ${rootStep.spec.tool.id}.`,
              });
            }
          }
        } else {
          for (const planned of plan.orderedSteps) {
            const info = moduleByStepId.get(planned.spec.id)!;
            for (const ext of planned.extInputs) {
              if (ext.name !== extName) continue;
              const spec = info.inspection.streamPortSpecs?.find((s) => s.name === ext.toPort);
              if (spec?.variadic) {
                throw new MoonwaterWasmError({
                  kind: 'config',
                  status: 3,
                  message: `Cannot combine gzip decompression with variadic port "${ext.toPort}" on ${planned.spec.tool.id}.`,
                });
              }
              if (stepPortForbidsGzipDecompress(planned.spec.tool.id, ext.toPort)) {
                throw new MoonwaterWasmError({
                  kind: 'config',
                  status: 3,
                  message: `Cannot combine gzip decompression with binary/BGZF port "${ext.toPort}" on ${planned.spec.tool.id}.`,
                });
              }
            }
          }
        }
      }
    }

    const gzCompiled =
      decompressExtSet.size > 0
        ? await compileStreamingGzipModule(
            options.gzipDecompressModule
              ?? (await options.resolveModule('moonwater.gzip-decompress', '1.0.0')),
          )
        : null;

    const wavePlan = planRecipeWaves(recipe, plan, moduleByStepId, options.toolDataFlow);

    // Map StreamEdge parent/children relationships, StageCut consumers, and named outputs cleanly.
    const stepIndexById = new Map<string, number>();
    const plannedById = new Map<string, PlannedStep>();
    for (const [idx, planned] of plan.orderedSteps.entries()) {
      stepIndexById.set(planned.spec.id, idx);
      plannedById.set(planned.spec.id, planned);
    }

    const streamInByStep = new Map<string, RecipeEdgeSpec>();
    const streamChildrenByStep = new Map<string, RecipeEdgeSpec[]>();
    const stageCutInByStep = new Map<string, RecipeEdgeSpec[]>();
    const stageCutRemaining = new Map<string, number>();
    const namedOutputsByStep = new Map<string, RecipeOutputBinding[]>();

    for (const planned of plan.orderedSteps) {
      streamChildrenByStep.set(planned.spec.id, []);
      stageCutInByStep.set(planned.spec.id, []);
      stageCutRemaining.set(planned.spec.id, 0);
      namedOutputsByStep.set(planned.spec.id, []);
    }

    for (const binding of plan.outputs) {
      namedOutputsByStep.get(binding.fromStep)!.push(binding);
    }

    for (let ei = 0; ei < recipe.edges.length; ei += 1) {
      const edge = recipe.edges[ei];
      if (wavePlan.edgeKinds[ei] === 'stream-edge') {
        streamInByStep.set(edge.toStep, edge);
        streamChildrenByStep.get(edge.fromStep)!.push(edge);
      } else {
        stageCutInByStep.get(edge.toStep)!.push(edge);
        stageCutRemaining.set(edge.fromStep, (stageCutRemaining.get(edge.fromStep) ?? 0) + 1);
      }
    }

    type StepBuffer = {
      source: StreamInputSource;
      blob: Blob;
      bytes?: Uint8Array<ArrayBuffer>;
      textPreview?: string;
      digest: ReceiptDigest;
    };

    const outputsByStepId = new Map<string, StepBuffer>();
    const namedOutputResults = new Map<string, RecipeNamedOutputResult>();
    const externalInputDigests = new Map<string, ReceiptDigest>();
    const stepResultsById = new Map<string, RecipeStepResult>();
    const stageCutKeyByStepId = new Map<string, string>();
    const resumedStepIds: string[] = [];
    let finalOutputStreamedToSink = false;

    const totalSteps = plan.orderedSteps.length;
    const resolvedMeta: StreamExecutionMeta = {
      maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
      ...options.meta,
    };

    const getExternalInputDigest = async (name: string): Promise<ReceiptDigest> => {
      const existing = externalInputDigests.get(name);
      if (existing) return existing;
      const computed = await hashRecipeInputIncrementally(options.inputs[name], defaultChunkBytes);
      externalInputDigests.set(name, computed);
      return computed;
    };

    const releaseUpstreamStageCuts = async (edges: RecipeEdgeSpec[]): Promise<void> => {
      for (const edge of edges) {
        const remaining = (stageCutRemaining.get(edge.fromStep) ?? 1) - 1;
        if (remaining <= 0) {
          stageCutRemaining.set(edge.fromStep, 0);
          outputsByStepId.delete(edge.fromStep);
          const key = stageCutKeyByStepId.get(edge.fromStep);
          if (key !== undefined && options.stageStore) {
            stageCutKeyByStepId.delete(edge.fromStep);
            await options.stageStore.release(key);
          }
        } else {
          stageCutRemaining.set(edge.fromStep, remaining);
        }
      }
    };

    const runSingleStep = async (planned: PlannedStep, componentChunkBytes: number) => {
      const { spec, inEdges, extInputs } = planned;
      const stepIndex = stepIndexById.get(spec.id)!;
      const info = moduleByStepId.get(spec.id)!;
      const isLegacyRoot = !plan.hasExplicitInputs && spec.id === plan.legacyRootStepId;
      const stepNamedOutputs = namedOutputsByStep.get(spec.id)!;
      const isFinalSingleSink =
        !plan.hasExplicitOutputs && plan.sinkStepIds.length === 1 && plan.sinkStepIds[0] === spec.id;
      const isStageCutProducer = (stageCutRemaining.get(spec.id) ?? 0) > 0;
      const singleDirectNamedOut =
        !isStageCutProducer && stepNamedOutputs.length === 1 && namedSinks?.[stepNamedOutputs[0].name] !== undefined
          ? stepNamedOutputs[0]
          : undefined;
      const useFinalSink = isFinalSingleSink && finalSink !== undefined;
      const useStageStore =
        !useFinalSink && !singleDirectNamedOut && isStageCutProducer && options.stageStore !== undefined;

      let stageCutKey: string | undefined;
      let stageWriter: StageCutWriter | undefined;

      if (useStageStore && options.stageStore) {
        const inputDigestsOfStep: Record<string, ReceiptDigest> = {};
        if (isLegacyRoot) {
          const portName = info.inspection.streamPortOrder?.[0] ?? 'input';
          inputDigestsOfStep[portName] = await getExternalInputDigest('input');
        } else {
          for (const ext of extInputs) {
            inputDigestsOfStep[ext.toPort] = await getExternalInputDigest(ext.name);
          }
          for (const edge of inEdges) {
            const upstream = outputsByStepId.get(edge.fromStep);
            if (!upstream) {
              throw new MoonwaterWasmError({
                kind: 'preparation',
                message: `Missing upstream output from step "${edge.fromStep}" for "${spec.id}.${edge.toPort}".`,
              });
            }
            inputDigestsOfStep[edge.toPort] = upstream.digest;
          }
        }

        stageCutKey = computeStageCutCheckpointKey({
          recipeSha256,
          stepId: spec.id,
          tool: spec.tool,
          config: spec.config ?? {},
          inputDigestsOfStep,
        });

        if (options.resumeFromCheckpoints && typeof options.stageStore.getCommitted === 'function') {
          const committed = await options.stageStore.getCommitted(stageCutKey);
          if (committed) {
            resumedStepIds.push(spec.id);
            stageCutKeyByStepId.set(spec.id, stageCutKey);
            outputsByStepId.set(spec.id, {
              source: committed.source,
              blob:
                committed.source instanceof Blob
                  ? committed.source
                  : new Blob([], { type: 'application/octet-stream' }),
              digest: committed.digest,
            });
            stepResultsById.set(spec.id, {
              stepId: spec.id,
              tool: spec.tool,
              streamed: info.inspection.supportsStreaming,
              ...(info.inspection.supportsStreaming ? { chunkBytes: componentChunkBytes } : {}),
              outputDigest: committed.digest,
            });
            await releaseUpstreamStageCuts(inEdges);
            return;
          }
        }

        stageWriter = await options.stageStore.openWriter(stageCutKey);
      }

      const progressHandler = options.onProgress
        ? (event: { port: string; bytesProcessed: number; totalBytes: number; chunkBytes: number }) => {
            options.onProgress!({
              stepId: spec.id,
              stepIndex,
              totalSteps,
              port: event.port,
              bytesProcessed: event.bytesProcessed,
              totalBytes: event.totalBytes,
              chunkBytes: event.chunkBytes,
            });
          }
        : undefined;

      const stepOutputSink = useFinalSink
        ? finalSink
        : singleDirectNamedOut
          ? namedSinks![singleDirectNamedOut.name]
          : stageWriter?.sink;
      if (useFinalSink) {
        finalSinkHandled = true;
      }

      let toolResult;
      try {
        if (isLegacyRoot) {
          const legacyInput = options.inputs.input;
          if (isSourceArray(legacyInput)) {
            throw new MoonwaterWasmError({
              kind: 'config',
              status: 3,
              message: 'Legacy single-input recipe does not accept an array of input sources.',
            });
          }
          toolResult = await runMoonwaterTool({
            module: info.compiled,
            tool: spec.tool,
            input: legacyInput,
            config: spec.config ?? {},
            meta: options.meta,
            chunkBytes: componentChunkBytes,
            inlineOutputLimitBytes,
            previewLimitBytes,
            ...(decompressExtSet.has('input') && gzCompiled !== null
              ? { decompress: 'gzip' as const, gzipDecompressModule: gzCompiled }
              : {}),
            ...(stepOutputSink !== undefined ? { outputSink: stepOutputSink } : {}),
            onProgress: progressHandler,
          });

          if (!externalInputDigests.has('input')) {
            const portName = toolResult.portOrder?.[0] ?? Object.keys(toolResult.inputDigests)[0];
            if (portName && toolResult.inputDigests[portName]) {
              externalInputDigests.set('input', toolResult.inputDigests[portName]);
            }
          }
        } else {
          const stepInputs: Record<string, StreamInputSource | StreamInputSource[]> = {};
          const stepDecompress: Record<string, 'gzip'> = {};
          for (const ext of extInputs) {
            const val = options.inputs[ext.name];
            stepInputs[ext.toPort] = isSourceArray(val) ? [...val] : val;
            if (decompressExtSet.has(ext.name)) {
              stepDecompress[ext.toPort] = 'gzip';
            }
          }
          for (const edge of inEdges) {
            const upstream = outputsByStepId.get(edge.fromStep);
            if (!upstream) {
              throw new MoonwaterWasmError({
                kind: 'preparation',
                message: `Missing upstream output from step "${edge.fromStep}" for "${spec.id}.${edge.toPort}".`,
              });
            }
            stepInputs[edge.toPort] = upstream.source;
          }

          toolResult = await runMoonwaterTool({
            module: info.compiled,
            tool: spec.tool,
            inputs: stepInputs,
            config: spec.config ?? {},
            meta: options.meta,
            chunkBytes: componentChunkBytes,
            inlineOutputLimitBytes,
            previewLimitBytes,
            ...(Object.keys(stepDecompress).length > 0 && gzCompiled !== null
              ? { decompress: stepDecompress, gzipDecompressModule: gzCompiled }
              : {}),
            ...(stepOutputSink !== undefined ? { outputSink: stepOutputSink } : {}),
            onProgress: progressHandler,
          });

          for (const ext of extInputs) {
            if (!externalInputDigests.has(ext.name)) {
              const digest = toolResult.inputDigests[ext.toPort];
              if (digest) externalInputDigests.set(ext.name, digest);
            }
          }
        }
      } catch (error) {
        if (stageWriter) {
          try {
            await stageWriter.discard();
          } catch {
            // Preserve the original failure reason.
          }
        }
        throw error;
      }

      if (useFinalSink) {
        finalOutputStreamedToSink = true;
      }
      if (singleDirectNamedOut) {
        finishedNamedSinks.add(singleDirectNamedOut.name);
        namedOutputResults.set(singleDirectNamedOut.name, {
          name: singleDirectNamedOut.name,
          fromStep: singleDirectNamedOut.fromStep,
          fromPort: singleDirectNamedOut.fromPort,
          outputDigest: toolResult.outputDigest,
          outputBlob: new Blob([], { type: 'application/octet-stream' }),
          outputTextPreview: toolResult.outputTextPreview,
          outputStreamedToSink: true,
        });
      } else if (stepNamedOutputs.length > 0) {
        for (const binding of stepNamedOutputs) {
          const sink = namedSinks?.[binding.name];
          if (sink) {
            const blobBytes =
              toolResult.outputBytes ?? new Uint8Array(await toolResult.outputBlob.arrayBuffer());
            if (blobBytes.byteLength > 0) {
              await sink.write(blobBytes);
            }
            finishedNamedSinks.add(binding.name);
            await sink.finish?.();
            namedOutputResults.set(binding.name, {
              name: binding.name,
              fromStep: binding.fromStep,
              fromPort: binding.fromPort,
              outputDigest: toolResult.outputDigest,
              outputBlob: new Blob([], { type: 'application/octet-stream' }),
              outputTextPreview: toolResult.outputTextPreview,
              outputStreamedToSink: true,
            });
          } else {
            namedOutputResults.set(binding.name, {
              name: binding.name,
              fromStep: binding.fromStep,
              fromPort: binding.fromPort,
              outputDigest: toolResult.outputDigest,
              outputBytes: toolResult.outputBytes,
              outputBlob: toolResult.outputBlob,
              outputTextPreview: toolResult.outputTextPreview,
            });
          }
        }
      }

      if (stageWriter && stageCutKey !== undefined) {
        const entry = await stageWriter.commit(toolResult.outputDigest);
        stageCutKeyByStepId.set(spec.id, stageCutKey);
        outputsByStepId.set(spec.id, {
          source: entry.source,
          blob:
            entry.source instanceof Blob
              ? entry.source
              : new Blob([], { type: 'application/octet-stream' }),
          textPreview: toolResult.outputTextPreview,
          digest: toolResult.outputDigest,
        });
      } else {
        outputsByStepId.set(spec.id, {
          source: toolResult.outputBlob,
          blob: toolResult.outputBlob,
          bytes: toolResult.outputBytes,
          textPreview: toolResult.outputTextPreview,
          digest: toolResult.outputDigest,
        });
      }

      stepResultsById.set(spec.id, {
        stepId: spec.id,
        tool: spec.tool,
        streamed: toolResult.streamed,
        ...(toolResult.chunkBytes !== undefined ? { chunkBytes: toolResult.chunkBytes } : {}),
        outputDigest: toolResult.outputDigest,
      });

      await releaseUpstreamStageCuts(inEdges);
    };

    for (let waveIdx = 0; waveIdx < wavePlan.numWaves; waveIdx += 1) {
      const waveSteps = plan.orderedSteps.filter(
        (planned) => wavePlan.waveByStepId[planned.spec.id] === waveIdx,
      );
      const waveRoots = waveSteps.filter((planned) => !streamInByStep.has(planned.spec.id));

      for (const rootPlanned of waveRoots) {
        const treeOrder: PlannedStep[] = [];
        const collectTree = (stepId: string) => {
          treeOrder.push(plannedById.get(stepId)!);
          for (const childEdge of streamChildrenByStep.get(stepId)!) {
            collectTree(childEdge.toStep);
          }
        };
        collectTree(rootPlanned.spec.id);

        const rootFeedsStream = streamChildrenByStep.get(rootPlanned.spec.id)!.length > 0;
        const componentChunkBytes = chooseComponentChunkBytes(
          options.chunkBytes,
          defaultChunkBytes,
          rootPlanned.spec,
          rootFeedsStream,
          options.toolDataFlow,
        );

        if (treeOrder.length === 1) {
          await runSingleStep(rootPlanned, componentChunkBytes);
          continue;
        }

        // Multi-step lockstep streaming tree inside this wave (supports both
        // moonwater-stream-v1 and moonwater-stream-v2 variadic roots + single-pass
        // named output teeing on intermediate or leaf steps).
        const sessions = new Map<string, MoonwaterStreamSession>();
        const outHashers = new Map<string, IncrementalSha256>();
        const outChunksByStep = new Map<string, Uint8Array<ArrayBuffer>[]>();
        const outTotalByStep = new Map<string, number>();
        const previewChunksByStep = new Map<string, Uint8Array<ArrayBuffer>[]>();
        const previewLenByStep = new Map<string, number>();
        const namedChunksByOutput = new Map<string, Uint8Array<ArrayBuffer>[]>();
        const namedTotalByOutput = new Map<string, number>();
        const namedPreviewChunksByOutput = new Map<string, Uint8Array<ArrayBuffer>[]>();
        const namedPreviewLenByOutput = new Map<string, number>();
        const portSourceByNode = new Map<string, Map<string, { source: RecipeInputValue; extName?: string }>>();
        const leafSinkByStep = new Map<string, StreamOutputSink>();
        const stageWritersByStep = new Map<string, { key: string; writer: StageCutWriter }>();
        const pendingSinkWrites: Array<{ sink: StreamOutputSink; chunk: Uint8Array<ArrayBuffer> }> = [];
        const provenanceKeyByStep = new Map<string, string>();
        let finalSinkLeafStepId: string | undefined;
        let hasAnySink = false;

        const discardOpenStageWriters = async () => {
          for (const { writer } of stageWritersByStep.values()) {
            try {
              await writer.discard();
            } catch {
              // Preserve the original failure reason.
            }
          }
          stageWritersByStep.clear();
        };

        const flushPendingSinkWrites = async (): Promise<void> => {
          if (pendingSinkWrites.length === 0) return;
          const batch = pendingSinkWrites.splice(0, pendingSinkWrites.length);
          for (const item of batch) {
            await item.sink.write(item.chunk);
          }
        };

        try {
          const treeHasStageCutLeaf =
            options.stageStore !== undefined
            && treeOrder.some(
              (node) =>
                streamChildrenByStep.get(node.spec.id)!.length === 0
                && (stageCutRemaining.get(node.spec.id) ?? 0) > 0,
            );

          for (const node of treeOrder) {
            const info = moduleByStepId.get(node.spec.id)!;
            const session = await createMoonwaterStreamSession(info.compiled, {
              config: node.spec.config ?? {},
              meta: resolvedMeta,
              chunkCapacityBytes: componentChunkBytes,
            });
            sessions.set(node.spec.id, session);
            outHashers.set(node.spec.id, new IncrementalSha256());

            const nodePorts = new Map<string, { source: RecipeInputValue; extName?: string }>();
            const isLegacyRoot = !plan.hasExplicitInputs && node.spec.id === plan.legacyRootStepId;
            if (isLegacyRoot) {
              if (session.portOrder.length !== 1) {
                throw new MoonwaterWasmError({
                  kind: 'config',
                  status: 3,
                  message: `Multi-port module requires named \`inputs\` for ports [${session.portOrder.join(', ')}].`,
                });
              }
              nodePorts.set(session.portOrder[0], { source: options.inputs.input, extName: 'input' });
            } else {
              for (const ext of node.extInputs) {
                nodePorts.set(ext.toPort, { source: options.inputs[ext.name], extName: ext.name });
              }
              for (const edge of stageCutInByStep.get(node.spec.id)!) {
                const upstream = outputsByStepId.get(edge.fromStep);
                if (!upstream) {
                  throw new MoonwaterWasmError({
                    kind: 'preparation',
                    message: `Missing upstream StageCut output from "${edge.fromStep}" for "${node.spec.id}.${edge.toPort}".`,
                  });
                }
                nodePorts.set(edge.toPort, { source: upstream.source });
              }
            }
            portSourceByNode.set(node.spec.id, nodePorts);

            // Verify every declared streaming port is accounted for before emitting any bytes.
            const streamInEdge = streamInByStep.get(node.spec.id);
            for (const port of session.portOrder) {
              const suppliedByStream = streamInEdge?.toPort === port;
              if (!suppliedByStream && !nodePorts.has(port)) {
                throw new MoonwaterWasmError({
                  kind: 'config',
                  status: 3,
                  message: `Missing required streaming input port "${port}" on step "${node.spec.id}".`,
                });
              }
            }

            if (treeHasStageCutLeaf) {
              const inputDigestsOfStep: Record<string, ReceiptDigest> = {};
              if (isLegacyRoot) {
                inputDigestsOfStep[session.portOrder[0]] = await getExternalInputDigest('input');
              } else {
                for (const ext of node.extInputs) {
                  inputDigestsOfStep[ext.toPort] = await getExternalInputDigest(ext.name);
                }
                for (const edge of stageCutInByStep.get(node.spec.id)!) {
                  inputDigestsOfStep[edge.toPort] = outputsByStepId.get(edge.fromStep)!.digest;
                }
                if (streamInEdge) {
                  inputDigestsOfStep[streamInEdge.toPort] = {
                    bytes: 0,
                    sha256: provenanceKeyByStep.get(streamInEdge.fromStep)!,
                  };
                }
              }
              provenanceKeyByStep.set(
                node.spec.id,
                computeStageCutCheckpointKey({
                  recipeSha256,
                  stepId: node.spec.id,
                  tool: node.spec.tool,
                  config: node.spec.config ?? {},
                  inputDigestsOfStep,
                }),
              );
            }

            for (const binding of namedOutputsByStep.get(node.spec.id)!) {
              namedPreviewChunksByOutput.set(binding.name, []);
              namedPreviewLenByOutput.set(binding.name, 0);
              if (namedSinks?.[binding.name]) {
                hasAnySink = true;
              } else {
                namedChunksByOutput.set(binding.name, []);
                namedTotalByOutput.set(binding.name, 0);
              }
            }

            const isTreeSink = streamChildrenByStep.get(node.spec.id)!.length === 0;
            const isStageCutProducer = (stageCutRemaining.get(node.spec.id) ?? 0) > 0;
            if (isTreeSink && (!plan.hasExplicitOutputs || isStageCutProducer)) {
              previewChunksByStep.set(node.spec.id, []);
              previewLenByStep.set(node.spec.id, 0);

              const isFinalSingleSink =
                !plan.hasExplicitOutputs && plan.sinkStepIds.length === 1 && plan.sinkStepIds[0] === node.spec.id;

              if (isFinalSingleSink && finalSink) {
                leafSinkByStep.set(node.spec.id, finalSink);
                finalSinkLeafStepId = node.spec.id;
                hasAnySink = true;
              } else if (isStageCutProducer && options.stageStore) {
                const key = provenanceKeyByStep.get(node.spec.id)!;
                const writer = await options.stageStore.openWriter(key);
                stageWritersByStep.set(node.spec.id, { key, writer });
                leafSinkByStep.set(node.spec.id, writer.sink);
                hasAnySink = true;
              } else {
                outChunksByStep.set(node.spec.id, []);
                outTotalByStep.set(node.spec.id, 0);
              }
            }
          }

          const emitFromStep = (stepId: string, view: Uint8Array): void => {
            if (view.byteLength === 0) return;
            outHashers.get(stepId)!.update(view);

            // Tee emitted bytes to any named recipe outputs bound to this step (intermediate or leaf).
            const stepNamed = namedOutputsByStep.get(stepId)!;
            let ownedForStep: Uint8Array<ArrayBuffer> | undefined;
            if (stepNamed.length > 0) {
              ownedForStep = new Uint8Array(view);
              for (const binding of stepNamed) {
                const sink = namedSinks?.[binding.name];
                if (sink) {
                  pendingSinkWrites.push({ sink, chunk: ownedForStep });
                } else {
                  namedChunksByOutput.get(binding.name)!.push(ownedForStep);
                  namedTotalByOutput.set(
                    binding.name,
                    namedTotalByOutput.get(binding.name)! + ownedForStep.byteLength,
                  );
                }
                const prevLen = namedPreviewLenByOutput.get(binding.name)!;
                if (prevLen < previewLimitBytes) {
                  const rem = previewLimitBytes - prevLen;
                  const take = ownedForStep.byteLength <= rem ? ownedForStep : ownedForStep.slice(0, rem);
                  namedPreviewChunksByOutput.get(binding.name)!.push(take);
                  namedPreviewLenByOutput.set(binding.name, prevLen + take.byteLength);
                }
              }
            }

            const children = streamChildrenByStep.get(stepId)!;
            if (children.length === 0) {
              const leafSink = leafSinkByStep.get(stepId);
              const outChunks = outChunksByStep.get(stepId);
              if (leafSink || outChunks) {
                const owned = ownedForStep ?? new Uint8Array(view);
                if (leafSink) {
                  pendingSinkWrites.push({ sink: leafSink, chunk: owned });
                } else if (outChunks) {
                  outChunks.push(owned);
                  outTotalByStep.set(stepId, outTotalByStep.get(stepId)! + owned.byteLength);
                }
                const prevLen = previewLenByStep.get(stepId)!;
                if (prevLen < previewLimitBytes) {
                  const rem = previewLimitBytes - prevLen;
                  const take = owned.byteLength <= rem ? owned : owned.slice(0, rem);
                  previewChunksByStep.get(stepId)!.push(take);
                  previewLenByStep.set(stepId, prevLen + take.byteLength);
                }
              }
              return;
            }

            for (const edge of children) {
              const childSession = sessions.get(edge.toStep)!;
              childSession.push(edge.toPort, view, (childView) => emitFromStep(edge.toStep, childView));
            }
          };

          // Step A: Prime all materialize-index / non-probe ports across all tree nodes BEFORE streaming.
          for (const node of treeOrder) {
            const session = sessions.get(node.spec.id)!;
            const nodePorts = portSourceByNode.get(node.spec.id)!;
            const probePort = session.portOrder[session.portOrder.length - 1];
            const nodeIndex = stepIndexById.get(node.spec.id)!;

            for (const port of session.portOrder) {
              if (port === probePort) break;
              const binding = nodePorts.get(port);
              if (!binding) continue;
              if (isSourceArray(binding.source)) {
                throw new MoonwaterWasmError({
                  kind: 'config',
                  status: 3,
                  message: `Non-variadic port "${port}" on step "${node.spec.id}" expects a single input source.`,
                });
              }
              const needHash = Boolean(
                binding.extName && !externalInputDigests.has(binding.extName),
              );
              const portHasher = needHash ? new IncrementalSha256() : undefined;
              const gzSession =
                binding.extName && decompressExtSet.has(binding.extName) && gzCompiled !== null
                  ? await createMoonwaterStreamSession(gzCompiled, {
                      config: {},
                      meta: resolvedMeta,
                      chunkCapacityBytes: componentChunkBytes,
                    })
                  : undefined;
              await pumpSourceIntoSessionPort(
                session,
                port,
                binding.source,
                componentChunkBytes,
                portHasher,
                (view) => emitFromStep(node.spec.id, view),
                options.onProgress
                  ? (bytesProcessed, totalBytes) => {
                      options.onProgress!({
                        stepId: node.spec.id,
                        stepIndex: nodeIndex,
                        totalSteps,
                        port,
                        bytesProcessed,
                        totalBytes,
                        chunkBytes: componentChunkBytes,
                      });
                    }
                  : undefined,
                hasAnySink ? flushPendingSinkWrites : undefined,
                !needHash,
                gzSession,
              );
              if (binding.extName && portHasher && !externalInputDigests.has(binding.extName)) {
                externalInputDigests.set(binding.extName, {
                  bytes: portHasher.totalBytes(),
                  sha256: portHasher.digestHex(),
                });
              }
            }
          }

          // Step B: Stream root probe port (single-stream or variadic moonwater-stream-v2)
          // in lockstep recursively through the entire wave tree.
          const rootSession = sessions.get(rootPlanned.spec.id)!;
          const rootProbePort = rootSession.portOrder[rootSession.portOrder.length - 1];
          const rootBinding = portSourceByNode.get(rootPlanned.spec.id)!.get(rootProbePort)!;
          const rootStepIdx = stepIndexById.get(rootPlanned.spec.id)!;
          const rootPortSpec = rootSession.portSpecs?.find((s) => s.name === rootProbePort);
          const rootProgress = options.onProgress
            ? (bytesProcessed: number, totalBytes: number) => {
                options.onProgress!({
                  stepId: rootPlanned.spec.id,
                  stepIndex: rootStepIdx,
                  totalSteps,
                  port: rootProbePort,
                  bytesProcessed,
                  totalBytes,
                  chunkBytes: componentChunkBytes,
                });
              }
            : undefined;

          if (rootPortSpec?.variadic) {
            const items = isSourceArray(rootBinding.source)
              ? rootBinding.source
              : [rootBinding.source];
            if (items.length < rootPortSpec.minItems) {
              throw new MoonwaterWasmError({
                kind: 'config',
                status: 3,
                message: `Variadic input port "${rootProbePort}" on step "${rootPlanned.spec.id}" requires at least ${rootPortSpec.minItems} item(s).`,
              });
            }
            const variadicDigest = await pumpVariadicIntoSessionPort(
              rootSession,
              rootProbePort,
              items,
              componentChunkBytes,
              (view) => emitFromStep(rootPlanned.spec.id, view),
              rootProgress,
              hasAnySink ? flushPendingSinkWrites : undefined,
            );
            if (rootBinding.extName && !externalInputDigests.has(rootBinding.extName)) {
              externalInputDigests.set(rootBinding.extName, variadicDigest);
            }
          } else {
            if (isSourceArray(rootBinding.source)) {
              throw new MoonwaterWasmError({
                kind: 'config',
                status: 3,
                message: `Non-variadic port "${rootProbePort}" on step "${rootPlanned.spec.id}" expects a single input source.`,
              });
            }
            const needRootHash = Boolean(
              rootBinding.extName && !externalInputDigests.has(rootBinding.extName),
            );
            const rootHasher = needRootHash ? new IncrementalSha256() : undefined;
            const rootGzSession =
              rootBinding.extName && decompressExtSet.has(rootBinding.extName) && gzCompiled !== null
                ? await createMoonwaterStreamSession(gzCompiled, {
                    config: {},
                    meta: resolvedMeta,
                    chunkCapacityBytes: componentChunkBytes,
                  })
                : undefined;
            await pumpSourceIntoSessionPort(
              rootSession,
              rootProbePort,
              rootBinding.source,
              componentChunkBytes,
              rootHasher,
              (view) => emitFromStep(rootPlanned.spec.id, view),
              rootProgress,
              hasAnySink ? flushPendingSinkWrites : undefined,
              !needRootHash,
              rootGzSession,
            );
            if (rootBinding.extName && rootHasher && !externalInputDigests.has(rootBinding.extName)) {
              externalInputDigests.set(rootBinding.extName, {
                bytes: rootHasher.totalBytes(),
                sha256: rootHasher.digestHex(),
              });
            }
          }
          rootSession.finish((view) => emitFromStep(rootPlanned.spec.id, view));
          await flushPendingSinkWrites();

          // Step C: Propagate EOF and finish downstream tree nodes in DFS parent-before-child order.
          for (let i = 1; i < treeOrder.length; i += 1) {
            const node = treeOrder[i];
            const session = sessions.get(node.spec.id)!;
            const streamInEdge = streamInByStep.get(node.spec.id)!;
            session.endPort(streamInEdge.toPort, (view) => emitFromStep(node.spec.id, view));
            await flushPendingSinkWrites();
            session.finish((view) => emitFromStep(node.spec.id, view));
            await flushPendingSinkWrites();
          }
        } catch (error) {
          await discardOpenStageWriters();
          throw error;
        } finally {
          for (const session of sessions.values()) {
            session.dispose();
          }
        }

        // Record per-step digests, finalize named outputs & tree leaf outputs,
        // and release consumed earlier-wave StageCut buffers.
        for (const node of treeOrder) {
          const outHasher = outHashers.get(node.spec.id)!;
          const outputDigest: ReceiptDigest = {
            bytes: outHasher.totalBytes(),
            sha256: outHasher.digestHex(),
          };
          stepResultsById.set(node.spec.id, {
            stepId: node.spec.id,
            tool: node.spec.tool,
            streamed: true,
            chunkBytes: componentChunkBytes,
            outputDigest,
          });

          for (const binding of namedOutputsByStep.get(node.spec.id)!) {
            const prevChunks = namedPreviewChunksByOutput.get(binding.name)!;
            const prevLen = namedPreviewLenByOutput.get(binding.name)!;
            const previewBytes = concatOwnedChunks(prevChunks, prevLen);
            const textPreview = new TextDecoder('utf-8', { fatal: false }).decode(previewBytes);
            const sink = namedSinks?.[binding.name];
            if (sink) {
              finishedNamedSinks.add(binding.name);
              await sink.finish?.();
              namedOutputResults.set(binding.name, {
                name: binding.name,
                fromStep: binding.fromStep,
                fromPort: binding.fromPort,
                outputDigest,
                outputBlob: new Blob([], { type: 'application/octet-stream' }),
                outputTextPreview: textPreview,
                outputStreamedToSink: true,
              });
            } else {
              const chunks = namedChunksByOutput.get(binding.name)!;
              const total = namedTotalByOutput.get(binding.name)!;
              const outputBlob = new Blob(chunks, { type: 'application/octet-stream' });
              const outputBytes =
                total <= inlineOutputLimitBytes ? concatOwnedChunks(chunks, total) : undefined;
              namedOutputResults.set(binding.name, {
                name: binding.name,
                fromStep: binding.fromStep,
                fromPort: binding.fromPort,
                outputDigest,
                outputBytes,
                outputBlob,
                outputTextPreview: textPreview,
              });
            }
          }

          const isTreeSink = streamChildrenByStep.get(node.spec.id)!.length === 0;
          const isStageCutProducer = (stageCutRemaining.get(node.spec.id) ?? 0) > 0;
          if (isTreeSink && (!plan.hasExplicitOutputs || isStageCutProducer)) {
            const prevChunks = previewChunksByStep.get(node.spec.id)!;
            const prevLen = previewLenByStep.get(node.spec.id)!;
            const previewBytes = concatOwnedChunks(prevChunks, prevLen);
            const textPreview = new TextDecoder('utf-8', { fatal: false }).decode(previewBytes);

            if (finalSinkLeafStepId === node.spec.id && finalSink) {
              finalSinkHandled = true;
              await finalSink.finish?.();
              finalOutputStreamedToSink = true;
              const emptyBlob = new Blob([], { type: 'application/octet-stream' });
              outputsByStepId.set(node.spec.id, {
                source: emptyBlob,
                blob: emptyBlob,
                bytes: undefined,
                textPreview,
                digest: outputDigest,
              });
            } else if (stageWritersByStep.has(node.spec.id)) {
              const { key, writer } = stageWritersByStep.get(node.spec.id)!;
              stageWritersByStep.delete(node.spec.id);
              const entry = await writer.commit(outputDigest);
              stageCutKeyByStepId.set(node.spec.id, key);
              outputsByStepId.set(node.spec.id, {
                source: entry.source,
                blob:
                  entry.source instanceof Blob
                    ? entry.source
                    : new Blob([], { type: 'application/octet-stream' }),
                textPreview,
                digest: outputDigest,
              });
            } else {
              const outChunks = outChunksByStep.get(node.spec.id)!;
              const outTotal = outTotalByStep.get(node.spec.id)!;
              const outputBlob = new Blob(outChunks, { type: 'application/octet-stream' });
              const outputBytes =
                outTotal <= inlineOutputLimitBytes ? concatOwnedChunks(outChunks, outTotal) : undefined;
              outputsByStepId.set(node.spec.id, {
                source: outputBlob,
                blob: outputBlob,
                bytes: outputBytes,
                textPreview,
                digest: outputDigest,
              });
            }
          }

          await releaseUpstreamStageCuts(stageCutInByStep.get(node.spec.id)!);
        }
      }
    }

    const stepResults = plan.orderedSteps.map((planned) => stepResultsById.get(planned.spec.id)!);

    // Ensure every required external input has an exact ADR-0008 digest.
    const normalizedInputDigests: Record<string, ReceiptDigest> = {};
    for (const name of [...plan.requiredInputNames].sort()) {
      normalizedInputDigests[name] = await getExternalInputDigest(name);
    }

    if (plan.hasExplicitOutputs) {
      const sortedOutNames = [...plan.outputs.map((b) => b.name)].sort();
      const outputsRecord: Record<string, RecipeNamedOutputResult> = {};
      const outputDigestsRecord: Record<string, ReceiptDigest> = {};
      for (const name of sortedOutNames) {
        const res = namedOutputResults.get(name);
        if (!res) {
          throw new MoonwaterWasmError({
            kind: 'preparation',
            message: `Missing named output "${name}" after recipe execution.`,
          });
        }
        outputsRecord[name] = res;
        outputDigestsRecord[name] = res.outputDigest;
      }

      const receiptJson = buildRecipeReceipt({
        recipe: {
          id: recipe.ref.id,
          version: recipe.ref.version,
          sha256: recipeSha256,
        },
        decompress: normalizedDecompress,
        inputs: normalizedInputDigests,
        outputs: outputDigestsRecord,
        moonwaterVersion: options.moonwaterVersion,
      });

      const primary = outputsRecord[plan.outputs[0].name];
      const allStreamed = sortedOutNames.every((n) => outputsRecord[n].outputStreamedToSink);

      return {
        recipe: {
          id: recipe.ref.id,
          version: recipe.ref.version,
          sha256: recipeSha256,
        },
        topology: plan.topology,
        wavePlan,
        stepOrder: plan.orderedSteps.map((step) => step.spec.id),
        sinkStepIds: plan.sinkStepIds,
        steps: stepResults,
        inputDigests: normalizedInputDigests,
        outputDigest: primary.outputDigest,
        outputBytes: primary.outputBytes,
        outputBlob: primary.outputBlob,
        outputTextPreview: primary.outputTextPreview,
        ...(allStreamed ? { outputStreamedToSink: true } : {}),
        outputs: outputsRecord,
        ...(resumedStepIds.length > 0 || options.resumeFromCheckpoints ? { resumedStepIds } : {}),
        receiptJson,
      };
    }

    let finalOutputBytes: Uint8Array<ArrayBuffer> | undefined;
    let finalOutputBlob: Blob;
    let finalOutputDigest: ReceiptDigest;
    let finalOutputTextPreview: string | undefined;

    if (plan.sinkStepIds.length === 1) {
      const sinkBuf = outputsByStepId.get(plan.sinkStepIds[0])!;
      finalOutputBytes = sinkBuf.bytes;
      finalOutputBlob = sinkBuf.blob;
      finalOutputDigest = sinkBuf.digest;
      finalOutputTextPreview = sinkBuf.textPreview;
    } else {
      // ADR-0009 deterministic multi-sink canonical JSON bundle:
      // {"outputs":{...},"recipe":{"id":"...","version":"..."},"schemaVersion":"1"}\n
      const sortedSinks = [...plan.sinkStepIds].sort((left, right) =>
        left < right ? -1 : left > right ? 1 : 0,
      );
      const outputs: Record<string, unknown> = {};
      const decoder = new TextDecoder('utf-8', { fatal: true });
      for (const sinkId of sortedSinks) {
        const sinkBuf = outputsByStepId.get(sinkId);
        if (!sinkBuf) {
          throw new MoonwaterWasmError({
            kind: 'preparation',
            message: `Missing output for multi-sink step "${sinkId}".`,
          });
        }
        if (!sinkBuf.bytes && sinkBuf.digest.bytes > STREAM_INLINE_OUTPUT_LIMIT_BYTES) {
          throw new MoonwaterWasmError({
            kind: 'limit',
            status: 4,
            message: `Multi-sink step "${sinkId}" output (${formatByteCount(sinkBuf.digest.bytes)}) exceeds the ${formatByteCount(STREAM_INLINE_OUTPUT_LIMIT_BYTES)} inline JSON bundle limit.`,
          });
        }
        const sinkBytes = sinkBuf.bytes ?? new Uint8Array(await sinkBuf.blob.arrayBuffer());
        try {
          outputs[sinkId] = JSON.parse(decoder.decode(sinkBytes)) as unknown;
        } catch (error) {
          const detail = error instanceof Error ? error.message : String(error);
          throw new MoonwaterWasmError({
            kind: 'invalid_sink_output',
            message: `Multi-sink step "${sinkId}" did not emit valid UTF-8 JSON: ${detail}`,
          });
        }
      }

      const bundleText = `${canonicalJson({
        outputs,
        recipe: { id: recipe.ref.id, version: recipe.ref.version },
        schemaVersion: '1',
      })}\n`;
      const encoded = new TextEncoder().encode(bundleText);
      const bundleBytes = new Uint8Array(encoded.byteLength);
      bundleBytes.set(encoded);

      finalOutputDigest = {
        bytes: bundleBytes.byteLength,
        sha256: sha256Hex(bundleBytes),
      };
      const previewSlice =
        bundleBytes.byteLength <= previewLimitBytes
          ? bundleBytes
          : bundleBytes.subarray(0, previewLimitBytes);
      finalOutputTextPreview = new TextDecoder('utf-8', { fatal: false }).decode(previewSlice);

      if (finalSink) {
        if (bundleBytes.byteLength > 0) {
          await finalSink.write(bundleBytes);
        }
        finalSinkHandled = true;
        await finalSink.finish?.();
        finalOutputStreamedToSink = true;
        finalOutputBytes = undefined;
        finalOutputBlob = new Blob([], { type: 'application/octet-stream' });
      } else {
        finalOutputBytes = bundleBytes.byteLength <= inlineOutputLimitBytes ? bundleBytes : undefined;
        finalOutputBlob = new Blob([bundleBytes], { type: 'application/json' });
      }
    }

    const receiptJson = buildRecipeReceipt({
      recipe: {
        id: recipe.ref.id,
        version: recipe.ref.version,
        sha256: recipeSha256,
      },
      decompress: normalizedDecompress,
      inputs: normalizedInputDigests,
      output: finalOutputDigest,
      moonwaterVersion: options.moonwaterVersion,
    });

    return {
      recipe: {
        id: recipe.ref.id,
        version: recipe.ref.version,
        sha256: recipeSha256,
      },
      topology: plan.topology,
      wavePlan,
      stepOrder: plan.orderedSteps.map((step) => step.spec.id),
      sinkStepIds: plan.sinkStepIds,
      steps: stepResults,
      inputDigests: normalizedInputDigests,
      outputDigest: finalOutputDigest,
      outputBytes: finalOutputBytes,
      outputBlob: finalOutputBlob,
      outputTextPreview: finalOutputTextPreview,
      ...(finalOutputStreamedToSink ? { outputStreamedToSink: true } : {}),
      ...(resumedStepIds.length > 0 || options.resumeFromCheckpoints ? { resumedStepIds } : {}),
      receiptJson,
    };
  } catch (error) {
    await abortFinalSinkSafely(error);
    throw error;
  }
}

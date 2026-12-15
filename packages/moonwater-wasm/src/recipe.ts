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

export type RecipeToolRef = {
  id: string;
  version: string;
};

export type RecipeInputBinding = {
  name: string;
  toStep: string;
  toPort: string;
};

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
  inputs: Record<string, StreamInputSource>;
  chunkBytes?: number;
  meta?: StreamExecutionMeta;
  inlineOutputLimitBytes?: number;
  previewLimitBytes?: number;
  decompress?: ReceiptDecompressCodec;
  moonwaterVersion?: string;
  toolDataFlow?: Record<string, ToolDataFlowHint>;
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

  const hasFanIn = orderedSteps.some((step) => step.inEdges.length + step.extInputs.length > 1);
  const hasFanOut = orderedSteps.some((step) => step.outCount > 1);
  let topology: RecipeTopology;
  if (hasExplicitInputs || hasFanIn) {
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
    requiredInputNames,
    legacyRootStepId,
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

async function pumpSourceIntoSessionPort(
  session: MoonwaterStreamSession,
  port: string,
  source: StreamInputSource,
  chunkBytes: number,
  portHasher: IncrementalSha256,
  onEmit: (view: Uint8Array) => void,
  onProgress?: (bytesProcessed: number, totalBytes: number) => void,
): Promise<void> {
  if (source instanceof Uint8Array) {
    const totalBytes = source.byteLength;
    if (totalBytes === 0) {
      onProgress?.(0, 0);
    } else {
      for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
        const end = Math.min(totalBytes, offset + chunkBytes);
        const slice = source.subarray(offset, end);
        portHasher.update(slice);
        session.push(port, slice, onEmit);
        onProgress?.(end, totalBytes);
      }
    }
    session.endPort(port, onEmit);
    return;
  }

  const totalBytes = source.size;
  if (totalBytes === 0) {
    onProgress?.(0, 0);
  } else {
    for (let offset = 0; offset < totalBytes; offset += chunkBytes) {
      const end = Math.min(totalBytes, offset + chunkBytes);
      const chunk = new Uint8Array(await source.slice(offset, end).arrayBuffer());
      portHasher.update(chunk);
      session.push(port, chunk, onEmit);
      onProgress?.(end, totalBytes);
    }
  }
  session.endPort(port, onEmit);
}

/**
 * Execute a Moonwater recipe DAG in browser or Node 22+.
 *
 * Uses placement-aware wave decomposition and lockstep multi-instance
 * `moonwater-stream-v1` trees within each wave (avoiding intermediate `Blob`
 * materializations across compatible streaming edges), falls back cleanly at
 * `StageCut` boundaries and for legacy `abi-v1`/`abi-v2` steps, assembles
 * canonical ADR-0009 multi-sink JSON bundles, and emits CLI-identical ADR-0008
 * receipts.
 */
export async function runMoonwaterRecipe(
  options: RunMoonwaterRecipeOptions,
): Promise<RunMoonwaterRecipeResult> {
  const recipe = parseRecipeInput(options.recipe);
  const plan = planRecipeDag(recipe);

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

  const wavePlan = planRecipeWaves(recipe, plan, moduleByStepId, options.toolDataFlow);

  // Map StreamEdge parent/children relationships & StageCut consumers cleanly.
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

  for (const planned of plan.orderedSteps) {
    streamChildrenByStep.set(planned.spec.id, []);
    stageCutInByStep.set(planned.spec.id, []);
    stageCutRemaining.set(planned.spec.id, 0);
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
    blob: Blob;
    bytes?: Uint8Array<ArrayBuffer>;
    textPreview?: string;
    digest: ReceiptDigest;
  };

  const outputsByStepId = new Map<string, StepBuffer>();
  const externalInputDigests = new Map<string, ReceiptDigest>();
  const stepResultsById = new Map<string, RecipeStepResult>();
  const totalSteps = plan.orderedSteps.length;
  const resolvedMeta: StreamExecutionMeta = {
    maxDecompressedBytes: profile.maxDecompressedBytes ?? DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
    ...options.meta,
  };

  const runSingleStep = async (planned: PlannedStep, componentChunkBytes: number) => {
    const { spec, inEdges, extInputs } = planned;
    const stepIndex = stepIndexById.get(spec.id)!;
    const info = moduleByStepId.get(spec.id)!;
    const isLegacyRoot = !plan.hasExplicitInputs && spec.id === plan.legacyRootStepId;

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

    let toolResult;
    if (isLegacyRoot) {
      toolResult = await runMoonwaterTool({
        module: info.compiled,
        tool: spec.tool,
        input: options.inputs.input,
        config: spec.config ?? {},
        meta: options.meta,
        chunkBytes: componentChunkBytes,
        inlineOutputLimitBytes,
        previewLimitBytes,
        onProgress: progressHandler,
      });

      if (!externalInputDigests.has('input')) {
        const portName = toolResult.portOrder?.[0] ?? Object.keys(toolResult.inputDigests)[0];
        if (portName && toolResult.inputDigests[portName]) {
          externalInputDigests.set('input', toolResult.inputDigests[portName]);
        }
      }
    } else {
      const stepInputs: Record<string, StreamInputSource> = {};
      for (const ext of extInputs) {
        stepInputs[ext.toPort] = options.inputs[ext.name];
      }
      for (const edge of inEdges) {
        const upstream = outputsByStepId.get(edge.fromStep);
        if (!upstream) {
          throw new MoonwaterWasmError({
            kind: 'preparation',
            message: `Missing upstream output from step "${edge.fromStep}" for "${spec.id}.${edge.toPort}".`,
          });
        }
        stepInputs[edge.toPort] = upstream.blob;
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
        onProgress: progressHandler,
      });

      for (const ext of extInputs) {
        if (!externalInputDigests.has(ext.name)) {
          const digest = toolResult.inputDigests[ext.toPort];
          if (digest) externalInputDigests.set(ext.name, digest);
        }
      }
    }

    outputsByStepId.set(spec.id, {
      blob: toolResult.outputBlob,
      bytes: toolResult.outputBytes,
      textPreview: toolResult.outputTextPreview,
      digest: toolResult.outputDigest,
    });

    stepResultsById.set(spec.id, {
      stepId: spec.id,
      tool: spec.tool,
      streamed: toolResult.streamed,
      ...(toolResult.chunkBytes !== undefined ? { chunkBytes: toolResult.chunkBytes } : {}),
      outputDigest: toolResult.outputDigest,
    });

    for (const edge of inEdges) {
      const remaining = (stageCutRemaining.get(edge.fromStep) ?? 1) - 1;
      if (remaining <= 0) {
        outputsByStepId.delete(edge.fromStep);
      } else {
        stageCutRemaining.set(edge.fromStep, remaining);
      }
    }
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

      // Multi-step lockstep streaming tree inside this wave.
      const sessions = new Map<string, MoonwaterStreamSession>();
      const outHashers = new Map<string, IncrementalSha256>();
      const outChunksByStep = new Map<string, Uint8Array<ArrayBuffer>[]>();
      const outTotalByStep = new Map<string, number>();
      const previewChunksByStep = new Map<string, Uint8Array<ArrayBuffer>[]>();
      const previewLenByStep = new Map<string, number>();
      const portSourceByNode = new Map<string, Map<string, { source: StreamInputSource; extName?: string }>>();

      try {
        for (const node of treeOrder) {
          const info = moduleByStepId.get(node.spec.id)!;
          const session = await createMoonwaterStreamSession(info.compiled, {
            config: node.spec.config ?? {},
            meta: resolvedMeta,
            chunkCapacityBytes: componentChunkBytes,
          });
          sessions.set(node.spec.id, session);
          outHashers.set(node.spec.id, new IncrementalSha256());

          const isTreeSink = streamChildrenByStep.get(node.spec.id)!.length === 0;
          if (isTreeSink) {
            outChunksByStep.set(node.spec.id, []);
            outTotalByStep.set(node.spec.id, 0);
            previewChunksByStep.set(node.spec.id, []);
            previewLenByStep.set(node.spec.id, 0);
          }

          const nodePorts = new Map<string, { source: StreamInputSource; extName?: string }>();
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
              nodePorts.set(edge.toPort, { source: upstream.blob });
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
        }

        const emitFromStep = (stepId: string, view: Uint8Array): void => {
          if (view.byteLength === 0) return;
          outHashers.get(stepId)!.update(view);
          const children = streamChildrenByStep.get(stepId)!;
          if (children.length === 0) {
            const owned = new Uint8Array(view);
            outChunksByStep.get(stepId)!.push(owned);
            outTotalByStep.set(stepId, outTotalByStep.get(stepId)! + owned.byteLength);
            const prevLen = previewLenByStep.get(stepId)!;
            if (prevLen < previewLimitBytes) {
              const rem = previewLimitBytes - prevLen;
              const take = owned.byteLength <= rem ? owned : owned.slice(0, rem);
              previewChunksByStep.get(stepId)!.push(take);
              previewLenByStep.set(stepId, prevLen + take.byteLength);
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
            const portHasher = new IncrementalSha256();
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
            );
            if (binding.extName && !externalInputDigests.has(binding.extName)) {
              externalInputDigests.set(binding.extName, {
                bytes: portHasher.totalBytes(),
                sha256: portHasher.digestHex(),
              });
            }
          }
        }

        // Step B: Stream root probe port in lockstep recursively through the entire wave tree.
        const rootSession = sessions.get(rootPlanned.spec.id)!;
        const rootProbePort = rootSession.portOrder[rootSession.portOrder.length - 1];
        const rootBinding = portSourceByNode.get(rootPlanned.spec.id)!.get(rootProbePort)!;
        const rootHasher = new IncrementalSha256();
        const rootStepIdx = stepIndexById.get(rootPlanned.spec.id)!;

        await pumpSourceIntoSessionPort(
          rootSession,
          rootProbePort,
          rootBinding.source,
          componentChunkBytes,
          rootHasher,
          (view) => emitFromStep(rootPlanned.spec.id, view),
          options.onProgress
            ? (bytesProcessed, totalBytes) => {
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
            : undefined,
        );
        if (rootBinding.extName && !externalInputDigests.has(rootBinding.extName)) {
          externalInputDigests.set(rootBinding.extName, {
            bytes: rootHasher.totalBytes(),
            sha256: rootHasher.digestHex(),
          });
        }
        rootSession.finish((view) => emitFromStep(rootPlanned.spec.id, view));

        // Step C: Propagate EOF and finish downstream tree nodes in DFS parent-before-child order.
        for (let i = 1; i < treeOrder.length; i += 1) {
          const node = treeOrder[i];
          const session = sessions.get(node.spec.id)!;
          const streamInEdge = streamInByStep.get(node.spec.id)!;
          session.endPort(streamInEdge.toPort, (view) => emitFromStep(node.spec.id, view));
          session.finish((view) => emitFromStep(node.spec.id, view));
        }
      } finally {
        for (const session of sessions.values()) {
          session.dispose();
        }
      }

      // Record per-step digests, materialize ONLY tree leaf outputs (sink or next-wave StageCut),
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

        const isTreeSink = streamChildrenByStep.get(node.spec.id)!.length === 0;
        if (isTreeSink) {
          const outChunks = outChunksByStep.get(node.spec.id)!;
          const outTotal = outTotalByStep.get(node.spec.id)!;
          const prevChunks = previewChunksByStep.get(node.spec.id)!;
          const prevLen = previewLenByStep.get(node.spec.id)!;
          const outputBlob = new Blob(outChunks, { type: 'application/octet-stream' });
          const outputBytes =
            outTotal <= inlineOutputLimitBytes ? concatOwnedChunks(outChunks, outTotal) : undefined;
          const previewBytes = concatOwnedChunks(prevChunks, prevLen);
          const textPreview = new TextDecoder('utf-8', { fatal: false }).decode(previewBytes);
          outputsByStepId.set(node.spec.id, {
            blob: outputBlob,
            bytes: outputBytes,
            textPreview,
            digest: outputDigest,
          });
        }

        for (const edge of stageCutInByStep.get(node.spec.id)!) {
          const remaining = (stageCutRemaining.get(edge.fromStep) ?? 1) - 1;
          if (remaining <= 0) {
            outputsByStepId.delete(edge.fromStep);
          } else {
            stageCutRemaining.set(edge.fromStep, remaining);
          }
        }
      }
    }
  }

  const stepResults = plan.orderedSteps.map((planned) => stepResultsById.get(planned.spec.id)!);

  // Ensure every required external input has an exact ADR-0008 digest.
  const normalizedInputDigests: Record<string, ReceiptDigest> = {};
  for (const name of [...plan.requiredInputNames].sort()) {
    const existing = externalInputDigests.get(name);
    if (existing) {
      normalizedInputDigests[name] = existing;
    } else {
      normalizedInputDigests[name] = await hashSourceIncrementally(
        options.inputs[name],
        defaultChunkBytes,
      );
    }
  }

  const recipeSha256 = sha256Hex(new TextEncoder().encode(canonicalJson(recipe)));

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

    finalOutputBytes = bundleBytes.byteLength <= inlineOutputLimitBytes ? bundleBytes : undefined;
    finalOutputBlob = new Blob([bundleBytes], { type: 'application/json' });
    finalOutputDigest = {
      bytes: bundleBytes.byteLength,
      sha256: sha256Hex(bundleBytes),
    };
    const previewSlice =
      bundleBytes.byteLength <= previewLimitBytes
        ? bundleBytes
        : bundleBytes.subarray(0, previewLimitBytes);
    finalOutputTextPreview = new TextDecoder('utf-8', { fatal: false }).decode(previewSlice);
  }

  const receiptJson = buildRecipeReceipt({
    recipe: {
      id: recipe.ref.id,
      version: recipe.ref.version,
      sha256: recipeSha256,
    },
    decompress: options.decompress ?? null,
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
    receiptJson,
  };
}

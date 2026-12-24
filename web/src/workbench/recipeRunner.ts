import { configErrors } from '../catalog/config.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import { findTool, refKey } from '../catalog/model.ts';
import type {
  Artifact,
  Asset,
  Catalog,
  DataFlowProfile,
  Port,
  Recipe,
  RecipeOutputBinding,
  Ref,
  ToolVersion,
} from '../catalog/types.ts';
import {
  runMoonwaterRecipe,
  type MoonwaterRecipe,
  type ToolDataFlowHint,
} from '../../../packages/moonwater-wasm/src/recipe.ts';
import type { StreamOutputSink } from '../../../packages/moonwater-wasm/src/sink.ts';
import {
  MoonwaterAbiV1Adapter,
  MoonwaterAbiV2Adapter,
  tryCreateBrowserStreamSession,
  type BrowserStreamSession,
  type StreamInputSource,
  type StreamProgressEvent,
} from './adapter.ts';
import { previewOutput } from './compare.ts';
import {
  MAX_STREAM_CHUNK_BYTES,
  MIN_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
  clampStreamChunkBytes,
  resolveBrowserExecutionProfile,
  type BrowserExecutionProfile,
  type BrowserExecutionProfileOptions,
  type ExecutionMemoryTier,
} from './environment.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import { GZIP_DECOMPRESS_TOOL_ID, type GzipDecompressionSummary } from './gzipBoundary.ts';
import { assertAssetBudget } from './limits.ts';
import { capTimeout, sitePolicy } from './policy.ts';
import type { StreamDigest } from './receipt.ts';
import {
  computeBrowserStageCutKey,
  type StageCutEntry,
  type StageCutStore,
  type StageCutWriter,
} from './opfsStageStore.ts';
import { IncrementalSha256 } from './sha256.ts';

export const RECIPE_RUNNER_ABI = 'moonwater-abi-v1';
export const RECIPE_RUNNER_V2_ABI = 'moonwater-abi-v2';
export const RECIPE_RUNNER_STREAM_V2_ABI = 'moonwater-stream-v2';
export const RECIPE_RUNNER_TARGET = 'wasm32-browser';

export class RecipeTimeoutError extends Error {
  constructor(message = 'Timed out. The execution worker was terminated.') {
    super(message);
    this.name = 'RecipeTimeoutError';
  }
}

export type RecipeTopology = 'linear' | 'fanout' | 'dag';

export type ResolvedRecipeEdge = {
  fromPort: string;
  toStep: string;
  toPort: string;
};

export type ResolvedIncomingEdge = {
  fromStep: string;
  fromPort: string;
  toPort: string;
};

export type ResolvedRecipeInput = {
  name: string;
  toStep: string;
  toPort: string;
  tool: ToolVersion;
  port: Port;
  /** True when synthesized implicitly for a legacy single-input recipe (omitting `"inputs"`). */
  implicit: boolean;
};

export type ResolvedRecipeOutput = {
  name: string;
  fromStep: string;
  fromPort: string;
  tool: ToolVersion;
  port: Port;
};

export type BrowserNamedRecipeOutput = {
  name: string;
  fromStep: string;
  fromPort: string;
  bytes?: Uint8Array;
  blob?: Blob;
  byteLength: number;
  sha256: string;
  preview?: string;
  previewTruncated?: boolean;
  streamedToSink?: boolean;
};

export type ResolvedRecipeStep = {
  index: number;
  stepId: string;
  tool: ToolVersion;
  artifact: Artifact;
  config: Record<string, unknown>;
  dataFlow?: DataFlowProfile;
  incomingEdge?: ResolvedIncomingEdge;
  incomingEdges?: ResolvedIncomingEdge[];
  externalInputs?: { name: string; toPort: string }[];
  outgoingEdge?: ResolvedRecipeEdge;
  outgoingEdges?: ResolvedRecipeEdge[];
  isSink?: boolean;
  recipeRef?: Ref;
};

export type BrowserEdgeFlowKind = 'stream-edge' | 'stage-cut';

export type BrowserWavePlan = {
  numWaves: number;
  waveByStepId: Record<string, number>;
  edgeKindByKey: Record<string, BrowserEdgeFlowKind>;
};

export type RecipePlanResult =
  | {
      ok: true;
      steps: ResolvedRecipeStep[];
      topology: RecipeTopology;
      sinkStepIds: string[];
      recipeRef: Ref;
      recipeInputs: ResolvedRecipeInput[];
      hasExplicitInputs: boolean;
      recipeOutputs?: ResolvedRecipeOutput[];
      hasExplicitOutputs?: boolean;
      hasVariadicInputs?: boolean;
    }
  | { ok: false; reason: string };

export type RecipeInputPreset = {
  exampleId: string;
  label: string;
  asset: Asset;
  /** Ordered multi-file assets when the example targets a variadic input port (ADR-0026). */
  assets?: Asset[];
  matchesFirstStepFormat: boolean;
  exampleFormat?: string;
  hasExpectedOutput: boolean;
};

export type StepStatus = 'idle' | 'running' | 'ok' | 'error';

export type RecipeStreamingProgress = {
  stepId: string;
  port: string;
  bytesProcessed: number;
  totalBytes: number;
  chunkBytes: number;
  tier: ExecutionMemoryTier;
  note: string;
  active: boolean;
};

export type RecipeStepTrace = {
  stepId: string;
  toolRef: Ref;
  toolName: string;
  artifactId: string;
  artifactSha256: string;
  config: Record<string, unknown>;
  status: StepStatus;
  streamed?: boolean;
  resumedFromCheckpoint?: boolean;
  elapsedMs?: number;
  inputBytes?: number;
  outputBytes?: number;
  outputSha256?: string;
  preview?: string;
  previewTruncated?: boolean;
  warnings: string[];
  failure?: FailureKind;
  errorMessage?: string;
};

export type RecipeRunPhase =
  | 'idle'
  | 'preparing'
  | 'running'
  | 'completed'
  | 'failed'
  | 'canceled'
  | 'timed-out';

export type RecipeRunState = {
  phase: RecipeRunPhase;
  summary: string;
  steps: RecipeStepTrace[];
  decompression?: GzipDecompressionSummary;
  streaming?: RecipeStreamingProgress;
  streamingStepIds: string[];
  resumedStepIds?: string[];
  checkpointCount?: number;
  streamedToSink?: boolean;
  activeStepIndex?: number;
  totalElapsedMs?: number;
  inputBytes?: number;
  inputSha256?: string;
  inputDigests?: Record<string, StreamDigest>;
  finalOutputBytes?: Uint8Array;
  finalOutputBlob?: Blob;
  finalOutputByteLength?: number;
  finalOutputSha256?: string;
  finalPreview?: string;
  finalPreviewTruncated?: boolean;
  /** Named binary/text outputs when the recipe declares ADR-0026 `"outputs"`. */
  namedOutputs?: Record<string, BrowserNamedRecipeOutput>;
  failure?: FailureKind;
  failedStepId?: string;
};

export type RecipeInitialInputValue = StreamInputSource | readonly StreamInputSource[];
export type RecipeInitialInput = StreamInputSource | Record<string, RecipeInitialInputValue>;

export type StepExecutionInput = {
  step: ResolvedRecipeStep;
  moduleBytes: Uint8Array;
  inputBytes: Uint8Array;
  inputPorts?: Record<string, Uint8Array>;
  inputSource?: StreamInputSource;
  inputPortSources?: Record<string, StreamInputSource>;
  config: Record<string, unknown>;
  streamProfile?: BrowserExecutionProfile;
  chunkBytes?: number;
  totalModuleBytes?: number;
  timeoutMs: number;
  signal?: AbortSignal;
  onStreamProgress?: (event: StreamProgressEvent) => void;
  onOutputChunk?: (chunk: Uint8Array) => void | Promise<void>;
};

export type StepExecutionOutput = {
  outputBytes: Uint8Array;
  outputBytesOmitted?: boolean;
  outputBlob?: Blob;
  previewBytes?: Uint8Array;
  inputDigests?: Record<string, StreamDigest>;
  outputDigest?: StreamDigest;
  portOrder?: string[];
  streamed?: boolean;
  streamedToSink?: boolean;
  chunkBytes?: number;
  warnings: string[];
};

export type StreamSessionFactory = (params: {
  step: ResolvedRecipeStep;
  moduleBytes: Uint8Array;
  config: Record<string, unknown>;
  meta?: { maxDecompressedBytes?: number };
  chunkCapacityBytes?: number;
}) => Promise<BrowserStreamSession | null>;

export type RecipeStepExecutor = ((input: StepExecutionInput) => Promise<StepExecutionOutput>) & {
  /** True when the executor can detect and run `moonwater-stream-v1` modules directly on `Blob`/`File` sources. */
  readonly supportsStreaming?: boolean;
  /** Optional lockstep session factory used to stream chains/fan-out trees without materializing intermediate Blobs. */
  readonly createStreamSession?: StreamSessionFactory;
};
export type ModuleBytesLoader = (artifact: Artifact, signal?: AbortSignal) => Promise<Uint8Array>;

export type RunRecipeOptions = {
  loadModule: ModuleBytesLoader;
  executeStep: RecipeStepExecutor;
  recipeRef?: Ref;
  /** Named output bindings declared by ADR-0026 recipes (e.g. `alignments` + `index`). */
  recipeOutputs?: readonly RecipeOutputBinding[];
  gzipDecompressArtifact?: Artifact;
  timeoutMs?: number;
  previewBudgetBytes?: number;
  executionProfileOptions?: BrowserExecutionProfileOptions;
  chunkBytes?: number;
  signal?: AbortSignal;
  now?: () => number;
  onUpdate?: (state: RecipeRunState) => void;
  /** Stream final output chunks incrementally to disk without retaining terminal output chunks in JS heap RAM. */
  onOutputChunk?: (chunk: Uint8Array) => void | Promise<void>;
  /** Stream named output chunks incrementally to per-port disk sinks (ADR-0026). */
  onNamedOutputChunk?: (port: string, chunk: Uint8Array) => void | Promise<void>;
  /** Explicit list of named output ports backed by `onNamedOutputChunk` disk sinks. */
  outputSinkNames?: readonly string[];
  /** Explicit flag indicating `onOutputChunk` acts as the terminal disk sink. */
  streamToSink?: boolean;
  /** Optional OPFS / in-memory StageCut checkpoint store for crash-resumable multi-wave DAG recipes. */
  stageCutStore?: StageCutStore;
  /** When `true` and `stageCutStore` provides `getCommitted`, skip verified StageCut-producing waves. */
  resumeFromCheckpoints?: boolean;
};

function resolveDynamicSemantic(
  semantic: string,
  config: Record<string, unknown>,
): string {
  if (semantic === 'semantic.genomics.plain-text-record-v1') {
    const fmt = typeof config.format === 'string' ? config.format : undefined;
    if (fmt === 'bed') return 'semantic.intervals.plain-text-bed3';
    if (fmt === 'vcf') return 'semantic.variants.plain-text-vcf4';
    if (fmt === 'gff') return 'semantic.annotations.gff3-or-gtf';
    if (fmt === 'chrom_sizes') return 'semantic.genomics.chrom-sizes';
  }
  if (semantic === 'semantic.inference.feature-table-v1' && config.format === 'bed_values') {
    return 'semantic.intervals.plain-text-bed3';
  }
  return semantic;
}

function compatibleSemanticContract(
  fromSemantic: string,
  fromConfig: Record<string, unknown>,
  toSemantic: string,
  toConfig: Record<string, unknown>,
): boolean {
  const fromResolved = resolveDynamicSemantic(fromSemantic, fromConfig);
  const toResolved = resolveDynamicSemantic(toSemantic, toConfig);
  if (fromResolved === toResolved) return true;
  if (toResolved === 'semantic.io.raw-bytes') return true;
  if (
    fromResolved === 'semantic.sequence.plain-text-fasta-or-fastq'
    && toResolved === 'semantic.sequence.plain-text-fastq'
  ) {
    return fromConfig.format === 'fastq';
  }
  return false;
}

export function resolveRecipePipeline(catalog: Catalog, recipe: Recipe): RecipePlanResult {
  if (recipe.composition !== 'compatible') {
    return {
      ok: false,
      reason: `Recipe composition is "${recipe.composition}". Only recipes declared "compatible" can be run in the browser.`,
    };
  }
  if (recipe.steps.length === 0) {
    return { ok: false, reason: 'Recipe defines no steps.' };
  }

  const stepById = new Map<string, Recipe['steps'][number]>();
  const stepDeclOrder = new Map<string, number>();
  const toolByStepId = new Map<string, ToolVersion>();
  const configByStepId = new Map<string, Record<string, unknown>>();
  const artifactByStepId = new Map<string, Artifact>();

  for (const [idx, step] of recipe.steps.entries()) {
    if (!step.id) {
      return { ok: false, reason: `steps[${idx}] has an empty step id.` };
    }
    if (stepById.has(step.id)) {
      return { ok: false, reason: `Recipe contains duplicate step id "${step.id}".` };
    }
    stepById.set(step.id, step);
    stepDeclOrder.set(step.id, idx);

    const tool = findTool(catalog, step.tool.id, step.tool.version);
    if (!tool) {
      return {
        ok: false,
        reason: `Step "${step.id}" references ${refKey(step.tool)}, which is not present in this catalog snapshot.`,
      };
    }
    toolByStepId.set(step.id, tool);

    const hasVariadicInput = tool.inputs.some((port) => port.variadic === true);
    const requiredAbi = hasVariadicInput
      ? RECIPE_RUNNER_STREAM_V2_ABI
      : tool.inputs.length > 1
        ? RECIPE_RUNNER_V2_ABI
        : RECIPE_RUNNER_ABI;
    const matchingArtifacts = catalog.snapshot.artifacts.filter(
      (artifact) =>
        tool.artifactIds.includes(artifact.id)
        && refKey(artifact.subject) === refKey(tool.ref)
        && artifact.interface === requiredAbi
        && artifact.demoAdapterId === requiredAbi
        && artifact.target === RECIPE_RUNNER_TARGET
        && artifact.asset.redistribution === 'allowed',
    );
    if (matchingArtifacts.length === 0) {
      return {
        ok: false,
        reason: `Step "${step.id}" (${refKey(tool.ref)}) has no redistributable ${requiredAbi} browser WASM artifact in this catalog.`,
      };
    }
    if (matchingArtifacts.length > 1) {
      return {
        ok: false,
        reason: `Step "${step.id}" (${refKey(tool.ref)}) has multiple matching ${requiredAbi} browser WASM artifacts and cannot be resolved unambiguously.`,
      };
    }
    artifactByStepId.set(step.id, matchingArtifacts[0]);

    const config = { ...tool.resolvedDefaults, ...step.config };
    configByStepId.set(step.id, config);
    const schema = catalog.documents.configSchemas.find((item) => item.id === tool.configSchemaRef);
    if (schema) {
      const errors = configErrors(schema, config);
      if (errors.length > 0) {
        return {
          ok: false,
          reason: `Step "${step.id}" has invalid configuration: ${errors[0]}`,
        };
      }
    }
  }

  // Validate optional ADR-0011 external `"inputs"` bindings.
  const hasExplicitInputs = recipe.inputs !== undefined;
  const resolvedInputs: ResolvedRecipeInput[] = [];
  const externalByStep = new Map<string, { name: string; toPort: string }[]>();
  const boundInputPorts = new Map<string, string>();

  if (recipe.inputs !== undefined) {
    if (!Array.isArray(recipe.inputs) || recipe.inputs.length === 0) {
      return {
        ok: false,
        reason: 'Recipe `inputs` array must declare at least one external input binding when present.',
      };
    }
    const inputContracts = new Map<string, { typeKey: string; semantic: string }>();
    for (const binding of recipe.inputs) {
      if (!binding.name) {
        return { ok: false, reason: 'Recipe external input name must be non-empty.' };
      }
      const targetTool = toolByStepId.get(binding.toStep);
      if (!targetTool) {
        return {
          ok: false,
          reason: `Recipe input "${binding.name}" references unknown step "${binding.toStep}".`,
        };
      }
      const targetPort = targetTool.inputs.find((port) => port.name === binding.toPort);
      if (!targetPort) {
        return {
          ok: false,
          reason: `Recipe input "${binding.name}" targets unknown port "${binding.toPort}" on step "${binding.toStep}".`,
        };
      }
      const targetConfig = configByStepId.get(binding.toStep) ?? {};
      const typeKey = refKey(targetPort.type);
      const semantic = resolveDynamicSemantic(targetPort.semanticContractRef, targetConfig);
      const prevContract = inputContracts.get(binding.name);
      if (prevContract) {
        if (prevContract.typeKey !== typeKey || prevContract.semantic !== semantic) {
          return {
            ok: false,
            reason: `Recipe external input "${binding.name}" fans out to incompatible target ports (${prevContract.typeKey}/${prevContract.semantic} vs ${typeKey}/${semantic}).`,
          };
        }
      } else {
        inputContracts.set(binding.name, { typeKey, semantic });
        resolvedInputs.push({
          name: binding.name,
          toStep: binding.toStep,
          toPort: binding.toPort,
          tool: targetTool,
          port: targetPort,
          implicit: false,
        });
      }
      const portKey = `${binding.toStep}.${binding.toPort}`;
      const existing = boundInputPorts.get(portKey);
      if (existing) {
        return {
          ok: false,
          reason: `Step "${binding.toStep}" port "${binding.toPort}" is bound multiple times (by ${existing} and input "${binding.name}").`,
        };
      }
      boundInputPorts.set(portKey, `input "${binding.name}"`);
      const list = externalByStep.get(binding.toStep);
      if (list) list.push({ name: binding.name, toPort: binding.toPort });
      else externalByStep.set(binding.toStep, [{ name: binding.name, toPort: binding.toPort }]);
    }
  }

  const outgoing = new Map<string, Recipe['edges'][number][]>();
  const incomingList = new Map<string, Recipe['edges'][number][]>();
  const inDegree = new Map<string, number>();
  for (const step of recipe.steps) {
    inDegree.set(step.id, 0);
  }

  for (const edge of recipe.edges) {
    if (!stepById.has(edge.fromStep)) {
      return { ok: false, reason: `Edge references unknown source step "${edge.fromStep}".` };
    }
    if (!stepById.has(edge.toStep)) {
      return { ok: false, reason: `Edge references unknown target step "${edge.toStep}".` };
    }
    if (edge.fromStep === edge.toStep) {
      return { ok: false, reason: `Edge forms a self-loop on step "${edge.fromStep}".` };
    }
    const existingOut = outgoing.get(edge.fromStep);
    if (existingOut && existingOut.length > 0 && existingOut[0].fromPort !== edge.fromPort) {
      return {
        ok: false,
        reason: `Step "${edge.fromStep}" fans out from multiple distinct output ports ("${existingOut[0].fromPort}" and "${edge.fromPort}"), which is not supported.`,
      };
    }

    const fromTool = toolByStepId.get(edge.fromStep)!;
    const toTool = toolByStepId.get(edge.toStep)!;
    const fromConfig = configByStepId.get(edge.fromStep) ?? {};
    const toConfig = configByStepId.get(edge.toStep) ?? {};
    const fromPort = fromTool.outputs.find((port) => port.name === edge.fromPort);
    const toPort = toTool.inputs.find((port) => port.name === edge.toPort);
    if (!fromPort || !toPort) {
      return {
        ok: false,
        reason: `Connection ${edge.fromStep}.${edge.fromPort} -> ${edge.toStep}.${edge.toPort} does not match declared tool ports.`,
      };
    }
    const compatiblePort =
      fromPort.type.id === toPort.type.id
      && fromPort.type.version === toPort.type.version
      && compatibleSemanticContract(
        fromPort.semanticContractRef,
        fromConfig,
        toPort.semanticContractRef,
        toConfig,
      );
    if (!compatiblePort) {
      return {
        ok: false,
        reason: `Connection ${edge.fromStep}.${edge.fromPort} -> ${edge.toStep}.${edge.toPort} has mismatched port type or semantic contract.`,
      };
    }

    const portKey = `${edge.toStep}.${edge.toPort}`;
    const edgeLabel = `edge "${edge.fromStep}.${edge.fromPort}"`;
    const prev = boundInputPorts.get(portKey);
    if (prev) {
      return {
        ok: false,
        reason: `Step "${edge.toStep}" port "${edge.toPort}" is bound multiple times (by ${prev} and ${edgeLabel}).`,
      };
    }
    boundInputPorts.set(portKey, edgeLabel);

    if (existingOut) existingOut.push(edge);
    else outgoing.set(edge.fromStep, [edge]);

    const prevIn = incomingList.get(edge.toStep);
    if (prevIn) prevIn.push(edge);
    else incomingList.set(edge.toStep, [edge]);

    inDegree.set(edge.toStep, (inDegree.get(edge.toStep) ?? 0) + 1);
  }

  // Legacy single-input recipes omitting `"inputs"` must have a unique root step
  // (`inDegree === 0`) whose tool takes exactly 1 input port.
  if (!hasExplicitInputs) {
    const entrySteps = recipe.steps.filter((step) => (inDegree.get(step.id) ?? 0) === 0);
    if (entrySteps.length === 0) {
      return { ok: false, reason: 'Recipe contains a cycle and has no entry step.' };
    }
    if (entrySteps.length > 1) {
      const names = entrySteps.map((step) => step.id).join(', ');
      return {
        ok: false,
        reason: `Recipe has multiple disconnected entry steps (${names}). Multi-input recipes must declare explicit \`inputs\` bindings (ADR-0011).`,
      };
    }
    const rootStep = entrySteps[0];
    const rootTool = toolByStepId.get(rootStep.id)!;
    if (rootTool.inputs.length !== 1) {
      return {
        ok: false,
        reason: `Root step "${rootStep.id}" (${refKey(rootTool.ref)}) declares ${rootTool.inputs.length} input ports; multi-input recipes must declare explicit \`inputs\` bindings (ADR-0011).`,
      };
    }
    const rootPort = rootTool.inputs[0];
    boundInputPorts.set(`${rootStep.id}.${rootPort.name}`, 'implicit recipe input');
    resolvedInputs.push({
      name: 'input',
      toStep: rootStep.id,
      toPort: rootPort.name,
      tool: rootTool,
      port: rootPort,
      implicit: true,
    });
    externalByStep.set(rootStep.id, [{ name: 'input', toPort: rootPort.name }]);
  }

  // Exact single-binding invariant: every declared input port of every step
  // must be bound across `inputs` (or implicit root) ∪ `edges`.
  for (const step of recipe.steps) {
    const tool = toolByStepId.get(step.id)!;
    for (const port of tool.inputs) {
      const portKey = `${step.id}.${port.name}`;
      if (!boundInputPorts.has(portKey)) {
        return {
          ok: false,
          reason: `Step "${step.id}" (${refKey(tool.ref)}) has unbound input port "${port.name}".`,
        };
      }
    }
  }

  const hasFanIn = [...inDegree.values()].some((deg) => deg >= 2);
  const isLegacyTree = !hasExplicitInputs && !hasFanIn;

  // Topological sort + cycle check.
  const orderedRaw: Recipe['steps'][number][] = [];
  if (isLegacyTree) {
    const rootStep = recipe.steps.find((step) => (inDegree.get(step.id) ?? 0) === 0)!;
    const visited = new Set<string>();
    const queue: Recipe['steps'][number][] = [rootStep];
    while (queue.length > 0) {
      const cursor = queue.shift()!;
      if (visited.has(cursor.id)) {
        return { ok: false, reason: `Recipe contains a cycle involving step "${cursor.id}".` };
      }
      visited.add(cursor.id);
      orderedRaw.push(cursor);
      const outEdges = outgoing.get(cursor.id);
      if (outEdges) {
        const sortedEdges = [...outEdges].sort(
          (left, right) => (stepDeclOrder.get(left.toStep) ?? 0) - (stepDeclOrder.get(right.toStep) ?? 0),
        );
        for (const edge of sortedEdges) {
          const nextStep = stepById.get(edge.toStep);
          if (nextStep) queue.push(nextStep);
        }
      }
    }
    if (orderedRaw.length !== recipe.steps.length) {
      return { ok: false, reason: 'Recipe steps do not form a single connected pipeline or fan-out tree.' };
    }
  } else {
    // Kahn's topological sort with deterministic lexicographic tie-breaking on step ID (ADR-0011).
    const remainingInDeg = new Map(inDegree);
    const ready: string[] = [...remainingInDeg.entries()]
      .filter(([, deg]) => deg === 0)
      .map(([id]) => id)
      .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));

    while (ready.length > 0) {
      const stepId = ready.shift()!;
      orderedRaw.push(stepById.get(stepId)!);
      const outEdges = outgoing.get(stepId) ?? [];
      for (const edge of outEdges) {
        const nextDeg = (remainingInDeg.get(edge.toStep) ?? 0) - 1;
        remainingInDeg.set(edge.toStep, nextDeg);
        if (nextDeg === 0) {
          ready.push(edge.toStep);
          ready.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
        }
      }
    }
    if (orderedRaw.length !== recipe.steps.length) {
      return { ok: false, reason: 'Recipe contains a cycle.' };
    }
  }

  const docById = new Map((catalog.documents?.documentation ?? []).map((doc) => [doc.id, doc]));
  const resolvedSteps: ResolvedRecipeStep[] = orderedRaw.map((step, index) => {
    const tool = toolByStepId.get(step.id)!;
    const artifact = artifactByStepId.get(step.id)!;
    const config = configByStepId.get(step.id)!;
    const dataFlow = docById.get(tool.documentationRef)?.dataFlow;
    const inEdgesRaw = incomingList.get(step.id) ?? [];
    const incomingEdges: ResolvedIncomingEdge[] = inEdgesRaw.map((edge) => ({
      fromStep: edge.fromStep,
      fromPort: edge.fromPort,
      toPort: edge.toPort,
    }));
    const outEdgesRaw = outgoing.get(step.id) ?? [];
    const sortedOutEdges = [...outEdgesRaw]
      .sort((left, right) => (stepDeclOrder.get(left.toStep) ?? 0) - (stepDeclOrder.get(right.toStep) ?? 0))
      .map((edge): ResolvedRecipeEdge => ({
        fromPort: edge.fromPort,
        toStep: edge.toStep,
        toPort: edge.toPort,
      }));
    const extInputs = externalByStep.get(step.id) ?? [];
    return {
      index,
      stepId: step.id,
      tool,
      artifact,
      config,
      ...(dataFlow ? { dataFlow } : {}),
      incomingEdge: incomingEdges.length === 1 ? incomingEdges[0] : undefined,
      incomingEdges,
      externalInputs: extInputs,
      outgoingEdge: sortedOutEdges.length === 1 ? sortedOutEdges[0] : undefined,
      outgoingEdges: sortedOutEdges,
      isSink: sortedOutEdges.length === 0,
      recipeRef: recipe.ref,
    };
  });

  const sinkSteps = resolvedSteps.filter((step) => step.isSink);
  const hasExplicitOutputs = recipe.outputs !== undefined;
  const resolvedOutputs: ResolvedRecipeOutput[] = [];
  if (recipe.outputs !== undefined) {
    if (!Array.isArray(recipe.outputs) || recipe.outputs.length === 0) {
      return {
        ok: false,
        reason: 'Recipe `outputs` array must declare at least one named output binding when present.',
      };
    }
    const seenOutputNames = new Set<string>();
    const boundOutputSteps = new Set<string>();
    for (const binding of recipe.outputs) {
      if (!binding.name) {
        return { ok: false, reason: 'Recipe named output must have a non-empty name.' };
      }
      if (seenOutputNames.has(binding.name)) {
        return { ok: false, reason: `Recipe declares duplicate output name "${binding.name}".` };
      }
      seenOutputNames.add(binding.name);
      const sourceTool = toolByStepId.get(binding.fromStep);
      if (!sourceTool) {
        return {
          ok: false,
          reason: `Recipe output "${binding.name}" references unknown step "${binding.fromStep}".`,
        };
      }
      const sourcePort = sourceTool.outputs.find((port) => port.name === binding.fromPort);
      if (!sourcePort) {
        return {
          ok: false,
          reason: `Recipe output "${binding.name}" references unknown port "${binding.fromPort}" on step "${binding.fromStep}".`,
        };
      }
      boundOutputSteps.add(binding.fromStep);
      resolvedOutputs.push({
        name: binding.name,
        fromStep: binding.fromStep,
        fromPort: binding.fromPort,
        tool: sourceTool,
        port: sourcePort,
      });
    }
    for (const sink of sinkSteps) {
      if (!boundOutputSteps.has(sink.stepId)) {
        return {
          ok: false,
          reason: `Terminal sink step "${sink.stepId}" is not bound in recipe \`outputs\`.`,
        };
      }
    }
  } else if (sinkSteps.length >= 2) {
    for (const sink of sinkSteps) {
      const emitsJson = sink.tool.outputs.length === 1 && sink.tool.outputs.every((port) => port.type.id !== 'bytes');
      if (!emitsJson) {
        return {
          ok: false,
          reason: `Fan-out terminal sink "${sink.stepId}" (${refKey(sink.tool.ref)}) emits raw bytes; multi-sink recipes require JSON-output terminal sinks (ADR-0009) or explicit named \`outputs\` (ADR-0026).`,
        };
      }
    }
  }

  const hasVariadicInputs = resolvedInputs.some((binding) => binding.port.variadic === true);
  const topology: RecipeTopology =
    hasExplicitInputs || hasFanIn ? 'dag' : sinkSteps.length >= 2 ? 'fanout' : 'linear';

  return {
    ok: true,
    steps: resolvedSteps,
    topology,
    sinkStepIds: sinkSteps.map((step) => step.stepId),
    recipeRef: recipe.ref,
    recipeInputs: resolvedInputs,
    hasExplicitInputs,
    ...(hasExplicitOutputs ? { recipeOutputs: resolvedOutputs, hasExplicitOutputs: true } : {}),
    ...(hasVariadicInputs ? { hasVariadicInputs: true } : {}),
  };
}

export function recipeInputPresetsForPort(
  catalog: Catalog,
  targetStep: ResolvedRecipeStep | undefined,
  targetPortName?: string,
): RecipeInputPreset[] {
  if (!targetStep) return [];
  const stepFormat = typeof targetStep.config.format === 'string' ? targetStep.config.format : undefined;
  const presets: RecipeInputPreset[] = [];
  for (const example of catalog.snapshot.examples) {
    if (refKey(example.subject) !== refKey(targetStep.tool.ref)) continue;
    let asset: Asset | undefined;
    let assets: Asset[] | undefined;
    if (example.input && example.input.redistribution === 'allowed') {
      asset = example.input;
    } else if (targetPortName) {
      const portAsset = example.inputs?.[targetPortName];
      if (Array.isArray(portAsset)) {
        if (portAsset.length > 0 && portAsset.every((item) => item.redistribution === 'allowed')) {
          asset = portAsset[0];
          assets = portAsset;
        }
      } else if (portAsset && portAsset.redistribution === 'allowed') {
        asset = portAsset;
      }
    }
    if (!asset) continue;
    const exampleFormat = typeof example.config.format === 'string' ? example.config.format : undefined;
    presets.push({
      exampleId: example.id,
      label: example.label,
      asset,
      ...(assets ? { assets } : {}),
      matchesFirstStepFormat: stepFormat ? exampleFormat === stepFormat : true,
      exampleFormat,
      hasExpectedOutput: Boolean(example.expected),
    });
  }

  presets.sort((left, right) => {
    if (left.matchesFirstStepFormat !== right.matchesFirstStepFormat) {
      return left.matchesFirstStepFormat ? -1 : 1;
    }
    if (left.hasExpectedOutput !== right.hasExpectedOutput) {
      return left.hasExpectedOutput ? -1 : 1;
    }
    return 0;
  });
  return presets;
}

export function recipeInputPresets(
  catalog: Catalog,
  steps: readonly ResolvedRecipeStep[],
): RecipeInputPreset[] {
  const firstStep = steps[0];
  return recipeInputPresetsForPort(catalog, firstStep, firstStep?.tool.inputs[0]?.name);
}

export function createInitialStepTraces(steps: readonly ResolvedRecipeStep[]): RecipeStepTrace[] {
  return steps.map((step) => ({
    stepId: step.stepId,
    toolRef: step.tool.ref,
    toolName: step.tool.name,
    artifactId: step.artifact.id,
    artifactSha256: step.artifact.asset.sha256,
    config: step.config,
    status: 'idle',
    warnings: [],
  }));
}

type StepArtifactBuffer = {
  source: StreamInputSource;
  bytes?: Uint8Array;
  blob: Blob;
  digest: StreamDigest;
};

export function createIdleRecipeState(steps: readonly ResolvedRecipeStep[]): RecipeRunState {
  return {
    phase: 'idle',
    summary: 'Ready. Load a sample fixture, paste input, or select a local file to run.',
    steps: createInitialStepTraces(steps),
    streamingStepIds: [],
  };
}

function edgeFlowKey(fromStep: string, toStep: string, toPort: string): string {
  return `${fromStep}->${toStep}:${toPort}`;
}

function concatStepBytes(chunks: Uint8Array<ArrayBuffer>[], totalBytes: number): Uint8Array<ArrayBuffer> {
  if (totalBytes === 0 || chunks.length === 0) return new Uint8Array(0);
  if (chunks.length === 1 && chunks[0].byteLength === totalBytes) return chunks[0].slice();
  const out = new Uint8Array(totalBytes);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

function chooseBrowserComponentChunkBytes(
  explicitChunkBytes: number | undefined,
  defaultChunkBytes: number,
  rootStep: ResolvedRecipeStep,
  feedsStreamEdge: boolean,
): number {
  if (explicitChunkBytes !== undefined) return explicitChunkBytes;
  const vol = rootStep.dataFlow?.volumeProfile;
  let target = defaultChunkBytes;
  if (vol === 'expanding') {
    target = feedsStreamEdge ? 128 * 1024 : 256 * 1024;
  } else if (vol === 'filtering') {
    target = Math.max(defaultChunkBytes, 512 * 1024);
  }
  return clampStreamChunkBytes(Math.max(MIN_STREAM_CHUNK_BYTES, target));
}

export function planBrowserRecipeWaves(steps: readonly ResolvedRecipeStep[]): BrowserWavePlan {
  const n = steps.length;
  const stepIndexById = new Map<string, number>();
  for (let i = 0; i < n; i += 1) {
    stepIndexById.set(steps[i].stepId, i);
  }

  type InternalEdge = { key: string; fromIdx: number; toIdx: number; toPort: string };
  const allEdges: InternalEdge[] = [];
  const incomingByStep: number[][] = Array.from({ length: n }, () => []);
  const outgoingByStep: number[][] = Array.from({ length: n }, () => []);

  for (let toIdx = 0; toIdx < n; toIdx += 1) {
    const step = steps[toIdx];
    const inEdges = step.incomingEdges ?? (step.incomingEdge ? [step.incomingEdge] : []);
    for (const edge of inEdges) {
      const fromIdx = stepIndexById.get(edge.fromStep);
      if (fromIdx === undefined) continue;
      const eIdx = allEdges.length;
      allEdges.push({
        key: edgeFlowKey(edge.fromStep, step.stepId, edge.toPort),
        fromIdx,
        toIdx,
        toPort: edge.toPort,
      });
      incomingByStep[toIdx].push(eIdx);
      outgoingByStep[fromIdx].push(eIdx);
    }
  }

  const isStreamCandidate = (step: ResolvedRecipeStep, toPort: string): boolean => {
    if (step.dataFlow) {
      const matched = step.dataFlow.inputPorts.find((p) => p.port === toPort);
      if (matched) return matched.role === 'stream-probe';
      return !step.dataFlow.pipelineBreaker;
    }
    return step.tool.inputs.length <= 1 || step.tool.inputs[step.tool.inputs.length - 1]?.name === toPort;
  };

  const edgeKinds: BrowserEdgeFlowKind[] = new Array(allEdges.length).fill('stage-cut');
  for (let toIdx = 0; toIdx < n; toIdx += 1) {
    const step = steps[toIdx];
    let chosenStream = false;
    for (const eIdx of incomingByStep[toIdx]) {
      const edge = allEdges[eIdx];
      if (!chosenStream && isStreamCandidate(step, edge.toPort)) {
        edgeKinds[eIdx] = 'stream-edge';
        chosenStream = true;
      }
    }
  }

  const waveOfStep = new Array<number>(n).fill(0);
  for (let pass = 0; pass <= allEdges.length; pass += 1) {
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
        const parentW = waveOfStep[allEdges[ei].fromIdx];
        w = Math.max(w, edgeKinds[ei] === 'stage-cut' ? parentW + 1 : parentW);
      }
      waveOfStep[idx] = w;
    }

    for (let u = n - 1; u >= 0; u -= 1) {
      const outList = outgoingByStep[u];
      if (outList.length > 0 && outList.every((ei) => edgeKinds[ei] === 'stream-edge')) {
        let minChildWave = Number.POSITIVE_INFINITY;
        for (const ei of outList) {
          const toW = waveOfStep[allEdges[ei].toIdx];
          if (toW < minChildWave) minChildWave = toW;
        }
        if (Number.isFinite(minChildWave) && minChildWave > waveOfStep[u]) {
          waveOfStep[u] = minChildWave;
        }
      }
    }

    let crossWaveDemoted = false;
    for (let ei = 0; ei < allEdges.length; ei += 1) {
      if (edgeKinds[ei] === 'stream-edge') {
        const e = allEdges[ei];
        if (waveOfStep[e.fromIdx] !== waveOfStep[e.toIdx]) {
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
    waveByStepId[steps[i].stepId] = waveOfStep[i];
    if (waveOfStep[i] > maxWave) maxWave = waveOfStep[i];
  }
  const edgeKindByKey: Record<string, BrowserEdgeFlowKind> = {};
  for (let ei = 0; ei < allEdges.length; ei += 1) {
    edgeKindByKey[allEdges[ei].key] = edgeKinds[ei];
  }
  return { numWaves: maxWave + 1, waveByStepId, edgeKindByKey };
}

export async function runRecipePipeline(
  steps: readonly ResolvedRecipeStep[],
  initialInput: RecipeInitialInput,
  options: RunRecipeOptions,
): Promise<RecipeRunState> {
  const now = options.now ?? (() => performance.now());
  const timeoutMs = capTimeout(options.timeoutMs);
  const previewBudget = options.previewBudgetBytes ?? sitePolicy.previewBudgetBytes;
  const profile = resolveBrowserExecutionProfile(options.executionProfileOptions);
  const effectiveChunkBytes = options.chunkBytes ?? profile.chunkBytes;
  const executorSupportsStreaming = Boolean(options.executeStep.supportsStreaming);
  const traces = createInitialStepTraces(steps);

  const wantsOutputSink = Boolean(
    typeof options.onOutputChunk === 'function' && (options.streamToSink ?? true),
  );
  const stageCutStore = options.stageCutStore;
  const resumeFromCheckpoints = Boolean(
    options.resumeFromCheckpoints && stageCutStore && typeof stageCutStore.getCommitted === 'function',
  );
  const resumedStepIds: string[] = [];
  const stageCutKeyByStepId = new Map<string, string>();
  let checkpointCount = 0;
  let finalStreamedToSink = false;

  const emit = (state: RecipeRunState): RecipeRunState => {
    const snapshot: RecipeRunState = {
      ...state,
      streaming: state.streaming ? { ...state.streaming } : undefined,
      streamingStepIds: [...state.streamingStepIds],
      ...(resumedStepIds.length > 0 ? { resumedStepIds: [...resumedStepIds] } : {}),
      ...(checkpointCount > 0 ? { checkpointCount } : {}),
      ...(state.streamedToSink !== undefined ? { streamedToSink: state.streamedToSink } : {}),
      steps: state.steps.map((trace) => ({ ...trace, warnings: [...trace.warnings] })),
    };
    options.onUpdate?.(snapshot);
    return snapshot;
  };

  if (steps.length === 0) {
    return emit({
      phase: 'failed',
      summary: 'Recipe defines no steps. Execution was not started.',
      steps: traces,
      streamingStepIds: [],
      failure: 'preparation',
    });
  }

  const isMultiInput = !isStreamInputSource(initialInput);
  const totalInitialBytes = isMultiInput
    ? Object.values(initialInput).reduce((sum, src) => sum + inputValueByteLength(src), 0)
    : sourceByteLength(initialInput);

  const hasExplicitOutputs = Boolean(options.recipeOutputs && options.recipeOutputs.length > 0);
  const hasVariadicInitialInput =
    isMultiInput && Object.values(initialInput).some((value) => Array.isArray(value));
  const hasVariadicStepPort = steps.some((step) =>
    step.tool.inputs.some((port) => port.variadic === true),
  );
  if (hasExplicitOutputs || hasVariadicInitialInput || hasVariadicStepPort) {
    return runAdr0026RecipePipeline(steps, initialInput, options, {
      now,
      timeoutMs,
      previewBudget,
      profile,
      effectiveChunkBytes,
      traces,
      emit,
      totalInitialBytes,
    });
  }

  if (options.gzipDecompressArtifact) {
    if (isMultiInput) {
      return emit({
        phase: 'failed',
        summary: 'Opt-in gzip decompression is only supported for single-input recipes.',
        steps: traces,
        streamingStepIds: [],
        failure: 'config',
      });
    }
    if (steps[0].tool.ref.id === GZIP_DECOMPRESS_TOOL_ID) {
      return emit({
        phase: 'failed',
        summary: 'Cannot combine opt-in gzip decompression with a recipe starting with moonwater.gzip-decompress.',
        steps: traces,
        streamingStepIds: [],
        failure: 'config',
      });
    }
  }

  const uniqueArtifacts = new Map<string, Artifact>();
  if (options.gzipDecompressArtifact) {
    uniqueArtifacts.set(options.gzipDecompressArtifact.id, options.gzipDecompressArtifact);
  }
  for (const step of steps) {
    uniqueArtifacts.set(step.artifact.id, step.artifact);
  }
  const declaredModuleBytes = [...uniqueArtifacts.values()].reduce((sum, artifact) => sum + artifact.asset.bytes, 0);

  let activeStepIndex: number | undefined;
  let activeStepStart: number | undefined;
  let decompressing = false;
  let decompression: GzipDecompressionSummary | undefined;
  let inputSha256: string | undefined;
  let inputDigests: Record<string, StreamDigest> | undefined;
  let lastStreaming: RecipeStreamingProgress | undefined;
  const streamingStepIds: string[] = [];
  const runStart = now();
  let deadline = runStart + timeoutMs;

  const externalInputSources = new Map<string, StreamInputSource>();
  const externalInputDigests = new Map<string, StreamDigest>();

  const buildCurrentInputDigests = (): Record<string, StreamDigest> | undefined => {
    if (externalInputDigests.size === 0) return inputDigests;
    const out: Record<string, StreamDigest> = {};
    for (const key of [...externalInputDigests.keys()].sort()) {
      out[key] = externalInputDigests.get(key)!;
    }
    return out;
  };

  const getExternalInputDigest = async (name: string): Promise<StreamDigest> => {
    const cached = externalInputDigests.get(name);
    if (cached) return cached;
    const src = externalInputSources.get(name);
    if (!src) {
      throw new WorkbenchError('preparation', `Missing external recipe input "${name}" for checkpoint hashing.`);
    }
    const digest = await hashStreamSource(src, effectiveChunkBytes, options.signal);
    throwIfAborted(options.signal);
    externalInputDigests.set(name, digest);
    if (!isMultiInput && name === 'input') {
      inputSha256 = digest.sha256;
    }
    return digest;
  };

  const resolvedRecipeRef = options.recipeRef ?? steps[0]?.recipeRef;
  const recipeIdForKey = resolvedRecipeRef?.id ?? '';
  const recipeVersionForKey = resolvedRecipeRef?.version ?? '';

  const streamBytesToSink = async (
    source: StreamInputSource,
    chunkBytes: number,
  ): Promise<void> => {
    if (!options.onOutputChunk) return;
    const isBlob = !(source instanceof Uint8Array);
    const total = isBlob ? source.size : source.byteLength;
    if (total === 0) return;
    const step = Math.max(1, Math.min(chunkBytes, MAX_STREAM_CHUNK_BYTES));
    for (let offset = 0; offset < total; offset += step) {
      throwIfAborted(options.signal);
      if (now() > deadline) {
        throw new RecipeTimeoutError('Timed out while streaming output to disk sink. The execution worker was terminated.');
      }
      const end = Math.min(total, offset + step);
      const chunk = isBlob
        ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
        : source.subarray(offset, end);
      await options.onOutputChunk(chunk);
      deadline = Math.max(deadline, now() + timeoutMs);
    }
  };

  const writeSourceToStageWriter = async (
    writer: StageCutWriter,
    source: StreamInputSource,
    chunkBytes: number,
  ): Promise<void> => {
    const isBlob = !(source instanceof Uint8Array);
    const total = isBlob ? source.size : source.byteLength;
    if (total === 0) return;
    const step = Math.max(1, Math.min(chunkBytes, MAX_STREAM_CHUNK_BYTES));
    for (let offset = 0; offset < total; offset += step) {
      throwIfAborted(options.signal);
      const end = Math.min(total, offset + step);
      const chunk = isBlob
        ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
        : source.subarray(offset, end);
      await writer.sink.write(chunk);
    }
  };

  const buildPreviewFromSource = async (
    source: StreamInputSource,
    totalBytes: number,
  ): Promise<{ text: string; truncated: boolean }> => {
    const take = Math.min(totalBytes, previewBudget);
    const headBytes = source instanceof Uint8Array
      ? source.subarray(0, take)
      : new Uint8Array(await source.slice(0, take).arrayBuffer());
    if (totalBytes > previewBudget) {
      return {
        text: `${new TextDecoder().decode(headBytes)}\n… Preview truncated.`,
        truncated: true,
      };
    }
    return previewOutput(headBytes, previewBudget);
  };

  const normalizeStageCutSource = async (
    source: StageCutEntry['source'],
  ): Promise<StreamInputSource> => {
    if (source instanceof Uint8Array || source instanceof Blob) return source;
    const buf = typeof source.arrayBuffer === 'function'
      ? await source.arrayBuffer()
      : await source.slice(0, source.size).arrayBuffer();
    const raw = new Uint8Array(buf);
    return new Blob([raw.slice().buffer], { type: 'application/octet-stream' });
  };

  try {
    throwIfAborted(options.signal);
    if (executorSupportsStreaming) {
      assertAssetBudget({
        inputBytes: 0,
        moduleBytes: declaredModuleBytes,
        expectedBytes: 0,
        streaming: true,
      });
    } else {
      assertAssetBudget({
        inputBytes: totalInitialBytes,
        moduleBytes: declaredModuleBytes,
        expectedBytes: 0,
        adapterId: isMultiInput ? RECIPE_RUNNER_V2_ABI : RECIPE_RUNNER_ABI,
      });
    }

    emit({
      phase: 'preparing',
      summary: `Preparing ${uniqueArtifacts.size} verified WASM ${uniqueArtifacts.size === 1 ? 'module' : 'modules'}.`,
      steps: traces,
      streamingStepIds,
      inputBytes: totalInitialBytes,
    });

    const loadedEntries = await Promise.all(
      [...uniqueArtifacts.values()].map(async (artifact) => {
        const bytes = await options.loadModule(artifact, options.signal);
        return [artifact.id, bytes] as const;
      }),
    );
    throwIfAborted(options.signal);

    const moduleBytesById = new Map<string, Uint8Array>(loadedEntries);
    const actualModuleBytes = [...moduleBytesById.values()].reduce((sum, bytes) => sum + bytes.byteLength, 0);
    if (executorSupportsStreaming) {
      assertAssetBudget({
        inputBytes: 0,
        moduleBytes: actualModuleBytes,
        expectedBytes: 0,
        streaming: true,
      });
    } else {
      assertAssetBudget({
        inputBytes: totalInitialBytes,
        moduleBytes: actualModuleBytes,
        expectedBytes: 0,
        adapterId: isMultiInput ? RECIPE_RUNNER_V2_ABI : RECIPE_RUNNER_ABI,
      });
    }

    let rootInputSource: StreamInputSource | undefined;
    const namedInputSources = new Map<string, StreamInputSource>();

    if (isMultiInput) {
      for (const portName of Object.keys(initialInput).sort()) {
        const src = initialInput[portName];
        if (Array.isArray(src)) {
          throw new WorkbenchError(
            'preparation',
            `Unexpected variadic array input on non-variadic port "${portName}".`,
          );
        }
        const singleSource = src as StreamInputSource;
        externalInputSources.set(portName, singleSource);
        namedInputSources.set(portName, singleSource);
      }
      if (!executorSupportsStreaming) {
        const digests: Record<string, StreamDigest> = {};
        for (const [portName, src] of externalInputSources.entries()) {
          const digest = await hashStreamSource(src, effectiveChunkBytes, options.signal);
          throwIfAborted(options.signal);
          externalInputDigests.set(portName, digest);
          digests[portName] = digest;
        }
        inputDigests = digests;
      }
    } else {
      externalInputSources.set('input', initialInput);
      let currentSource: StreamInputSource = initialInput;

      if (!executorSupportsStreaming) {
        const digest = await hashStreamSource(initialInput, effectiveChunkBytes, options.signal);
        throwIfAborted(options.signal);
        externalInputDigests.set('input', digest);
        inputSha256 = digest.sha256;
        inputDigests = { input: digest };
      }

      if (options.gzipDecompressArtifact) {
        throwIfAborted(options.signal);
        const remainingMs = deadline - now();
        if (remainingMs <= 0) {
          decompressing = true;
          throw new RecipeTimeoutError('Timed out before gzip decompression. The execution worker was terminated.');
        }

        const gzipArtifact = options.gzipDecompressArtifact;
        const gzipModuleBytes = moduleBytesById.get(gzipArtifact.id);
        if (!gzipModuleBytes) {
          decompressing = true;
          throw new WorkbenchError('preparation', `WASM artifact "${gzipArtifact.id}" was not loaded.`);
        }

        decompressing = true;
        emit({
          phase: 'running',
          summary: `Decompressing gzip / BGZF input via ${GZIP_DECOMPRESS_TOOL_ID}.`,
          steps: traces,
          streaming: lastStreaming,
          streamingStepIds,
          inputBytes: totalInitialBytes,
          inputSha256,
          inputDigests: buildCurrentInputDigests(),
        });

        const decompressStep: ResolvedRecipeStep = {
          index: -1,
          stepId: 'gzip-decompress',
          tool: {
            ...steps[0].tool,
            ref: gzipArtifact.subject,
            name: 'Gzip / BGZF decompress',
          },
          artifact: gzipArtifact,
          config: {},
        };

        const decompressInputBytes = executorSupportsStreaming
          ? (currentSource instanceof Uint8Array ? currentSource : new Uint8Array(0))
          : await materializeStreamSource(currentSource);
        throwIfAborted(options.signal);

        const decompressStart = now();
        const decompressResult = await options.executeStep({
          step: decompressStep,
          moduleBytes: gzipModuleBytes,
          inputBytes: decompressInputBytes,
          inputSource: currentSource,
          config: {},
          streamProfile: profile,
          chunkBytes: effectiveChunkBytes,
          totalModuleBytes: actualModuleBytes,
          timeoutMs: remainingMs,
          signal: options.signal,
          onStreamProgress: (event) => {
            deadline = Math.max(deadline, now() + timeoutMs);
            lastStreaming = {
              stepId: 'gzip-decompress',
              port: event.port,
              bytesProcessed: event.bytesProcessed,
              totalBytes: event.totalBytes,
              chunkBytes: event.chunkBytes,
              tier: profile.tier,
              note: profile.note,
              active: true,
            };
            emit({
              phase: 'running',
              summary: `Decompressing gzip / BGZF input via ${GZIP_DECOMPRESS_TOOL_ID}.`,
              steps: traces,
              streaming: lastStreaming,
              streamingStepIds,
              inputBytes: totalInitialBytes,
              inputSha256,
              inputDigests: buildCurrentInputDigests(),
            });
          },
        });
        const decompressElapsedMs = Math.max(0, now() - decompressStart);
        throwIfAborted(options.signal);

        if (decompressResult.streamed && !streamingStepIds.includes('gzip-decompress')) {
          streamingStepIds.push('gzip-decompress');
        }

        // Record pre-decompression external input digest (ADR-0008 binds raw gzip bytes).
        if (!externalInputDigests.has('input')) {
          const streamPort = decompressResult.portOrder?.[0];
          const streamDigest = streamPort ? decompressResult.inputDigests?.[streamPort] : undefined;
          const rawDigest = streamDigest ?? (await hashStreamSource(initialInput, effectiveChunkBytes, options.signal));
          throwIfAborted(options.signal);
          externalInputDigests.set('input', rawDigest);
          inputSha256 = rawDigest.sha256;
          inputDigests = { input: rawDigest };
        }

        const decompressedDigest =
          decompressResult.outputDigest
          ?? {
            bytes: decompressResult.outputBytes.byteLength,
            sha256: await sha256Hex(decompressResult.outputBytes),
          };
        throwIfAborted(options.signal);

        decompression = {
          artifactId: gzipArtifact.id,
          artifactSha256: gzipArtifact.asset.sha256,
          inputBytes: sourceByteLength(currentSource),
          outputBytes: decompressedDigest.bytes,
          elapsedMs: decompressElapsedMs,
          decompressedSha256: decompressedDigest.sha256,
        };
        currentSource = decompressResult.outputBlob ?? decompressResult.outputBytes;
        decompressing = false;
      }

      rootInputSource = currentSource;
      namedInputSources.set('input', currentSource);
    }

    // Count total downstream edge consumers per upstream step for eager buffer release.
    const consumerCounts = new Map<string, number>();
    for (const step of steps) {
      const inEdges = step.incomingEdges ?? (step.incomingEdge ? [step.incomingEdge] : []);
      for (const edge of inEdges) {
        consumerCounts.set(edge.fromStep, (consumerCounts.get(edge.fromStep) ?? 0) + 1);
      }
    }
    const stageCutProducerIds = new Set<string>(consumerCounts.keys());
    const sinkSteps = steps.filter((step) => (step.isSink ?? !consumerCounts.has(step.stepId)));
    const finalSingleSinkStepId = sinkSteps.length === 1 ? sinkSteps[0].stepId : undefined;
    const outputsByStepId = new Map<string, StepArtifactBuffer>();

    const releaseUpstreamStageCuts = async (edges: readonly ResolvedIncomingEdge[]) => {
      for (const edge of edges) {
        const remaining = (consumerCounts.get(edge.fromStep) ?? 1) - 1;
        if (remaining <= 0) {
          consumerCounts.set(edge.fromStep, 0);
          outputsByStepId.delete(edge.fromStep);
          const storedKey = stageCutKeyByStepId.get(edge.fromStep);
          if (storedKey !== undefined && stageCutStore) {
            await stageCutStore.release(storedKey);
          }
        } else {
          consumerCounts.set(edge.fromStep, remaining);
        }
      }
    };

    const runIsolatedStep = async (step: ResolvedRecipeStep, chunkOverride?: number) => {
      const index = step.index;
      throwIfAborted(options.signal);
      const remainingMs = deadline - now();
      if (remainingMs <= 0) {
        activeStepIndex = index;
        activeStepStart = undefined;
        throw new RecipeTimeoutError(`Timed out before step "${step.stepId}". The execution worker was terminated.`);
      }

      const moduleBytes = moduleBytesById.get(step.artifact.id);
      if (!moduleBytes) {
        activeStepIndex = index;
        activeStepStart = undefined;
        throw new WorkbenchError('preparation', `WASM artifact "${step.artifact.id}" was not loaded.`);
      }

      const inEdges = step.incomingEdges ?? (step.incomingEdge ? [step.incomingEdge] : []);
      const extInputs = step.externalInputs ?? [];
      const isMultiPortStep = step.artifact.interface === RECIPE_RUNNER_V2_ABI || step.tool.inputs.length > 1;
      const stepChunkBytes = chunkOverride ?? effectiveChunkBytes;
      const useFinalSink = wantsOutputSink && finalSingleSinkStepId === step.stepId;
      const useStageStore = !useFinalSink && stageCutStore !== undefined && stageCutProducerIds.has(step.stepId);

      let stepInputSource: StreamInputSource | undefined;
      let stepInputPortSources: Record<string, StreamInputSource> | undefined;
      let stepTotalInputBytes = 0;

      if (isMultiPortStep) {
        stepInputPortSources = {};
        for (const ext of extInputs) {
          const src = namedInputSources.get(ext.name);
          if (!src) {
            activeStepIndex = index;
            activeStepStart = undefined;
            throw new WorkbenchError(
              'preparation',
              `Missing recipe input "${ext.name}" for step "${step.stepId}" port "${ext.toPort}".`,
            );
          }
          stepInputPortSources[ext.toPort] = src;
          stepTotalInputBytes += sourceByteLength(src);
        }
        for (const edge of inEdges) {
          const upstream = outputsByStepId.get(edge.fromStep);
          if (!upstream) {
            activeStepIndex = index;
            activeStepStart = undefined;
            throw new WorkbenchError(
              'preparation',
              `Missing upstream output bytes from step "${edge.fromStep}" for step "${step.stepId}" port "${edge.toPort}".`,
            );
          }
          stepInputPortSources[edge.toPort] = upstream.source;
          stepTotalInputBytes += sourceByteLength(upstream.source);
        }
      } else {
        let resolved: StreamInputSource | undefined;
        if (extInputs.length > 0) {
          resolved = namedInputSources.get(extInputs[0].name);
        } else if (inEdges.length > 0) {
          resolved = outputsByStepId.get(inEdges[0].fromStep)?.source;
        } else {
          resolved = rootInputSource;
        }
        if (!resolved) {
          activeStepIndex = index;
          activeStepStart = undefined;
          const missingSrc = extInputs[0]?.name ?? inEdges[0]?.fromStep ?? 'input';
          throw new WorkbenchError(
            'preparation',
            `Missing upstream output bytes from step "${missingSrc}" for step "${step.stepId}".`,
          );
        }
        stepInputSource = resolved;
        stepTotalInputBytes = sourceByteLength(resolved);
      }

      let stageCutKey: string | undefined;
      let stageWriter: StageCutWriter | undefined;

      if (useStageStore && stageCutStore) {
        const upstreamDigests: Record<string, StreamDigest> = {};
        if (extInputs.length > 0) {
          for (const ext of extInputs) {
            upstreamDigests[ext.toPort] = !isMultiInput && ext.name === 'input' && decompression
              ? { bytes: decompression.outputBytes, sha256: decompression.decompressedSha256 }
              : await getExternalInputDigest(ext.name);
          }
        } else if (!isMultiInput && inEdges.length === 0) {
          upstreamDigests.input = decompression
            ? { bytes: decompression.outputBytes, sha256: decompression.decompressedSha256 }
            : await getExternalInputDigest('input');
        }
        for (const edge of inEdges) {
          const upstream = outputsByStepId.get(edge.fromStep);
          if (!upstream) {
            activeStepIndex = index;
            throw new WorkbenchError(
              'preparation',
              `Missing upstream output digest from step "${edge.fromStep}" for step "${step.stepId}" port "${edge.toPort}".`,
            );
          }
          upstreamDigests[edge.toPort] = upstream.digest;
        }

        stageCutKey = computeBrowserStageCutKey({
          recipeId: recipeIdForKey,
          recipeVersion: recipeVersionForKey,
          stepId: step.stepId,
          toolId: step.tool.ref.id,
          toolVersion: step.tool.ref.version,
          config: step.config,
          upstreamDigests,
        });

        if (resumeFromCheckpoints && typeof stageCutStore.getCommitted === 'function') {
          const verifyStart = now();
          const committed = await stageCutStore.getCommitted(stageCutKey);
          throwIfAborted(options.signal);
          if (committed) {
            const verifyElapsedMs = Math.max(0, now() - verifyStart);
            stageCutKeyByStepId.set(step.stepId, stageCutKey);
            if (!resumedStepIds.includes(step.stepId)) {
              resumedStepIds.push(step.stepId);
            }
            checkpointCount += 1;
            const normalizedSource = await normalizeStageCutSource(committed.source);
            const preview = await buildPreviewFromSource(normalizedSource, committed.digest.bytes);
            const resumedBlob = normalizedSource instanceof Blob
              ? normalizedSource
              : new Blob([normalizedSource.slice().buffer], { type: 'application/octet-stream' });
            outputsByStepId.set(step.stepId, {
              source: normalizedSource,
              bytes: undefined,
              blob: resumedBlob,
              digest: committed.digest,
            });
            traces[index] = {
              ...traces[index],
              status: 'ok',
              streamed: false,
              resumedFromCheckpoint: true,
              elapsedMs: verifyElapsedMs,
              inputBytes: stepTotalInputBytes,
              outputBytes: committed.digest.bytes,
              outputSha256: committed.digest.sha256,
              preview: preview.text,
              previewTruncated: preview.truncated,
              warnings: [],
            };
            await releaseUpstreamStageCuts(inEdges);
            emit({
              phase: 'running',
              summary: `Resumed step ${index + 1} of ${steps.length} (${step.stepId}) from verified OPFS checkpoint.`,
              steps: traces,
              decompression,
              streaming: lastStreaming,
              streamingStepIds,
              activeStepIndex: index,
              inputBytes: totalInitialBytes,
              inputSha256,
              inputDigests: buildCurrentInputDigests(),
            });
            return;
          }
        }

        stageWriter = await stageCutStore.openWriter(stageCutKey);
      }

      const configBytes = new TextEncoder().encode(canonicalJson(step.config));
      activeStepIndex = index;
      activeStepStart = undefined;

      // For non-streaming executors, enforce contiguous browser policy budget BEFORE materializing any Blob.
      let stepInputBytes: Uint8Array = new Uint8Array(0);
      let stepInputPorts: Record<string, Uint8Array> | undefined;

      if (!executorSupportsStreaming) {
        assertAssetBudget({
          inputBytes: stepTotalInputBytes,
          moduleBytes: actualModuleBytes,
          expectedBytes: 0,
          configBytes: configBytes.byteLength,
          adapterId: step.artifact.interface,
        });
        if (isMultiPortStep && stepInputPortSources) {
          stepInputPorts = {};
          for (const [portName, src] of Object.entries(stepInputPortSources)) {
            stepInputPorts[portName] = await materializeStreamSource(src);
            throwIfAborted(options.signal);
          }
        } else if (stepInputSource) {
          stepInputBytes = await materializeStreamSource(stepInputSource);
          throwIfAborted(options.signal);
        }
      } else {
        if (stepInputSource instanceof Uint8Array) {
          stepInputBytes = stepInputSource;
        }
        if (isMultiPortStep && stepInputPortSources) {
          const allUint8 = Object.values(stepInputPortSources).every((src) => src instanceof Uint8Array);
          if (allUint8) {
            stepInputPorts = stepInputPortSources as Record<string, Uint8Array>;
          }
        }
      }

      traces[index] = {
        ...traces[index],
        status: 'running',
        inputBytes: stepTotalInputBytes,
      };
      emit({
        phase: 'running',
        summary: `Running step ${index + 1} of ${steps.length}: ${step.stepId} (${step.tool.name}).`,
        steps: traces,
        decompression,
        streaming: lastStreaming,
        streamingStepIds,
        activeStepIndex: index,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests: buildCurrentInputDigests(),
      });

      const stepOutputChunkHandler = useFinalSink
        ? async (chunk: Uint8Array) => {
            await options.onOutputChunk!(chunk);
            deadline = Math.max(deadline, now() + timeoutMs);
          }
        : stageWriter
          ? async (chunk: Uint8Array) => {
              await stageWriter!.sink.write(chunk);
              deadline = Math.max(deadline, now() + timeoutMs);
            }
          : undefined;

      const stepStart = now();
      activeStepStart = stepStart;
      let result: StepExecutionOutput;
      try {
        result = await options.executeStep({
          step,
          moduleBytes,
          inputBytes: stepInputBytes,
          inputPorts: stepInputPorts,
          inputSource: stepInputSource,
          inputPortSources: stepInputPortSources,
          config: step.config,
          streamProfile: profile,
          chunkBytes: stepChunkBytes,
          totalModuleBytes: actualModuleBytes,
          timeoutMs: remainingMs,
          signal: options.signal,
          onOutputChunk: stepOutputChunkHandler,
          onStreamProgress: (event) => {
            deadline = Math.max(deadline, now() + timeoutMs);
            lastStreaming = {
              stepId: step.stepId,
              port: event.port,
              bytesProcessed: event.bytesProcessed,
              totalBytes: event.totalBytes,
              chunkBytes: event.chunkBytes,
              tier: profile.tier,
              note: profile.note,
              active: true,
            };
            emit({
              phase: 'running',
              summary: `Streaming step ${index + 1} of ${steps.length}: ${step.stepId} (${step.tool.name}).`,
              steps: traces,
              decompression,
              streaming: lastStreaming,
              streamingStepIds,
              activeStepIndex: index,
              inputBytes: totalInitialBytes,
              inputSha256,
              inputDigests: buildCurrentInputDigests(),
            });
          },
        });
      } catch (err) {
        if (stageWriter) {
          await stageWriter.discard();
        }
        throw err;
      }
      const stepElapsedMs = Math.max(0, now() - stepStart);
      activeStepStart = undefined;
      if (options.signal?.aborted) {
        if (stageWriter) {
          await stageWriter.discard();
        }
        throwIfAborted(options.signal);
      }

      const stepStreamed = Boolean(result.streamed);
      if (stepStreamed) {
        if (!streamingStepIds.includes(step.stepId)) {
          streamingStepIds.push(step.stepId);
        }
        if (!lastStreaming || lastStreaming.stepId !== step.stepId) {
          const lastPort = result.portOrder?.[result.portOrder.length - 1] ?? step.tool.inputs[0]?.name ?? 'input';
          const portDigest = result.inputDigests?.[lastPort];
          lastStreaming = {
            stepId: step.stepId,
            port: lastPort,
            bytesProcessed: portDigest?.bytes ?? stepTotalInputBytes,
            totalBytes: portDigest?.bytes ?? stepTotalInputBytes,
            chunkBytes: result.chunkBytes ?? stepChunkBytes,
            tier: profile.tier,
            note: profile.note,
            active: true,
          };
        }

        if (result.inputDigests) {
          if (isMultiPortStep) {
            for (const ext of extInputs) {
              if (!externalInputDigests.has(ext.name)) {
                const digest = result.inputDigests[ext.toPort];
                if (digest) externalInputDigests.set(ext.name, digest);
              }
            }
          } else {
            const extName = extInputs[0]?.name ?? (!isMultiInput && index === 0 ? 'input' : undefined);
            const wasmPort = result.portOrder?.[0];
            if (extName && wasmPort && !externalInputDigests.has(extName)) {
              const digest = result.inputDigests[wasmPort];
              if (digest) {
                externalInputDigests.set(extName, digest);
                if (!isMultiInput && extName === 'input') {
                  inputSha256 = digest.sha256;
                }
              }
            }
          }
        }
      }

      let artifactBuffer: StepArtifactBuffer;
      let preview: { text: string; truncated: boolean };

      if (useFinalSink) {
        if (!result.streamedToSink) {
          const rawBuf = await buildStepArtifactBuffer(result, stepChunkBytes, options.signal);
          await streamBytesToSink(rawBuf.source, stepChunkBytes);
          preview = buildStepPreview(result, rawBuf, previewBudget);
          artifactBuffer = {
            source: new Blob([], { type: 'application/octet-stream' }),
            bytes: undefined,
            blob: new Blob([], { type: 'application/octet-stream' }),
            digest: rawBuf.digest,
          };
        } else {
          const digest = result.outputDigest ?? { bytes: 0, sha256: await sha256Hex(new Uint8Array(0)) };
          artifactBuffer = {
            source: new Blob([], { type: 'application/octet-stream' }),
            bytes: undefined,
            blob: new Blob([], { type: 'application/octet-stream' }),
            digest,
          };
          preview = buildStepPreview(result, artifactBuffer, previewBudget);
        }
        finalStreamedToSink = true;
      } else if (stageWriter && stageCutKey !== undefined) {
        try {
          let outDigest: StreamDigest;
          if (result.streamedToSink) {
            outDigest = result.outputDigest ?? { bytes: 0, sha256: await sha256Hex(new Uint8Array(0)) };
            preview = buildStepPreview(
              result,
              {
                source: new Blob([], { type: 'application/octet-stream' }),
                bytes: undefined,
                blob: new Blob([], { type: 'application/octet-stream' }),
                digest: outDigest,
              },
              previewBudget,
            );
          } else {
            const rawBuf = await buildStepArtifactBuffer(result, stepChunkBytes, options.signal);
            outDigest = rawBuf.digest;
            preview = buildStepPreview(result, rawBuf, previewBudget);
            await writeSourceToStageWriter(stageWriter, rawBuf.source, stepChunkBytes);
          }
          throwIfAborted(options.signal);
          const entry = await stageWriter.commit(outDigest);
          stageCutKeyByStepId.set(step.stepId, stageCutKey);
          checkpointCount += 1;
          const normalizedSource = await normalizeStageCutSource(entry.source);
          const entryBlob = normalizedSource instanceof Blob
            ? normalizedSource
            : new Blob([normalizedSource.slice().buffer], { type: 'application/octet-stream' });
          // Release JS heap byte arrays immediately after committing the StageCut to OPFS.
          artifactBuffer = {
            source: normalizedSource,
            bytes: undefined,
            blob: entryBlob,
            digest: entry.digest,
          };
        } catch (err) {
          await stageWriter.discard();
          throw err;
        }
      } else {
        artifactBuffer = await buildStepArtifactBuffer(result, stepChunkBytes, options.signal);
        throwIfAborted(options.signal);
        preview = buildStepPreview(result, artifactBuffer, previewBudget);
      }

      traces[index] = {
        ...traces[index],
        status: 'ok',
        streamed: stepStreamed,
        elapsedMs: stepElapsedMs,
        inputBytes: stepTotalInputBytes,
        outputBytes: artifactBuffer.digest.bytes,
        outputSha256: artifactBuffer.digest.sha256,
        preview: preview.text,
        previewTruncated: preview.truncated,
        warnings: [...result.warnings],
      };

      outputsByStepId.set(step.stepId, artifactBuffer);
      await releaseUpstreamStageCuts(inEdges);
      emit({
        phase: 'running',
        summary: `Completed step ${index + 1} of ${steps.length}: ${step.stepId}.`,
        steps: traces,
        decompression,
        streaming: lastStreaming,
        streamingStepIds,
        activeStepIndex: index,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests: buildCurrentInputDigests(),
      });
    };

    const sessionFactory = options.executeStep.createStreamSession;
    if (!sessionFactory) {
      for (const step of steps) {
        await runIsolatedStep(step);
      }
    } else {
      const wavePlan = planBrowserRecipeWaves(steps);
      const stepById = new Map(steps.map((s) => [s.stepId, s]));
      const streamInByStep = new Map<string, ResolvedIncomingEdge>();
      const stageCutInByStep = new Map<string, ResolvedIncomingEdge[]>();

      for (const step of steps) {
        stageCutInByStep.set(step.stepId, []);
        const inEdges = step.incomingEdges ?? (step.incomingEdge ? [step.incomingEdge] : []);
        for (const edge of inEdges) {
          const key = edgeFlowKey(edge.fromStep, step.stepId, edge.toPort);
          if (wavePlan.edgeKindByKey[key] === 'stream-edge') {
            streamInByStep.set(step.stepId, edge);
          } else {
            stageCutInByStep.get(step.stepId)!.push(edge);
          }
        }
      }

      // Build explicit outgoing stream edges per step (fromStep -> toStep:toPort).
      const streamOutgoingByStep = new Map<string, { toStep: string; toPort: string }[]>();
      for (const step of steps) streamOutgoingByStep.set(step.stepId, []);
      for (const step of steps) {
        const edge = streamInByStep.get(step.stepId);
        if (edge) {
          streamOutgoingByStep.get(edge.fromStep)!.push({ toStep: step.stepId, toPort: edge.toPort });
        }
      }

      for (let waveIdx = 0; waveIdx < wavePlan.numWaves; waveIdx += 1) {
        const waveSteps = steps.filter((s) => wavePlan.waveByStepId[s.stepId] === waveIdx);
        const waveRoots = waveSteps.filter((s) => !streamInByStep.has(s.stepId));

        for (const rootStep of waveRoots) {
          const treeOrder: ResolvedRecipeStep[] = [];
          const collectTree = (stepId: string) => {
            treeOrder.push(stepById.get(stepId)!);
            for (const child of streamOutgoingByStep.get(stepId)!) {
              collectTree(child.toStep);
            }
          };
          collectTree(rootStep.stepId);

          const rootFeedsStream = streamOutgoingByStep.get(rootStep.stepId)!.length > 0;
          const componentChunkBytes = chooseBrowserComponentChunkBytes(
            options.chunkBytes,
            effectiveChunkBytes,
            rootStep,
            rootFeedsStream,
          );

          if (treeOrder.length === 1) {
            await runIsolatedStep(rootStep, componentChunkBytes);
            continue;
          }

          // Compute deterministic StageCut checkpoint keys for the lockstep tree when a StageCut store is active.
          const treeLeafNodes = treeOrder.filter(
            (node) => streamOutgoingByStep.get(node.stepId)!.length === 0,
          );
          const treeHasFinalSinkLeaf = wantsOutputSink
            && finalSingleSinkStepId !== undefined
            && treeLeafNodes.some((node) => node.stepId === finalSingleSinkStepId);
          const treeStageCutLeafNodes = stageCutStore
            ? treeLeafNodes.filter(
                (node) =>
                  !(wantsOutputSink && node.stepId === finalSingleSinkStepId)
                  && stageCutProducerIds.has(node.stepId),
              )
            : [];
          const treeKeyByStep = new Map<string, string>();
          if (stageCutStore && treeStageCutLeafNodes.length > 0) {
            for (const node of treeOrder) {
              const upstreamDigests: Record<string, StreamDigest> = {};
              const extInputs = node.externalInputs ?? [];
              const stageCuts = stageCutInByStep.get(node.stepId) ?? [];
              const streamInEdge = streamInByStep.get(node.stepId);
              if (!isMultiInput && node.index === 0 && extInputs.length === 0 && stageCuts.length === 0 && !streamInEdge) {
                upstreamDigests.input = decompression
                  ? { bytes: decompression.outputBytes, sha256: decompression.decompressedSha256 }
                  : await getExternalInputDigest('input');
              } else {
                for (const ext of extInputs) {
                  upstreamDigests[ext.toPort] = !isMultiInput && ext.name === 'input' && decompression
                    ? { bytes: decompression.outputBytes, sha256: decompression.decompressedSha256 }
                    : await getExternalInputDigest(ext.name);
                }
                for (const edge of stageCuts) {
                  upstreamDigests[edge.toPort] = outputsByStepId.get(edge.fromStep)!.digest;
                }
                if (streamInEdge) {
                  upstreamDigests[streamInEdge.toPort] = {
                    bytes: 0,
                    sha256: treeKeyByStep.get(streamInEdge.fromStep) ?? '',
                  };
                }
              }
              treeKeyByStep.set(
                node.stepId,
                computeBrowserStageCutKey({
                  recipeId: recipeIdForKey,
                  recipeVersion: recipeVersionForKey,
                  stepId: node.stepId,
                  toolId: node.tool.ref.id,
                  toolVersion: node.tool.ref.version,
                  config: node.config,
                  upstreamDigests,
                }),
              );
            }

            const canResumeWholeTree =
              resumeFromCheckpoints
              && !treeHasFinalSinkLeaf
              && treeStageCutLeafNodes.length === treeLeafNodes.length
              && typeof stageCutStore.getCommitted === 'function';
            if (canResumeWholeTree) {
              const verifyStart = now();
              const hits = new Map<string, Awaited<ReturnType<NonNullable<StageCutStore['getCommitted']>>>>();
              let allHit = true;
              for (const leaf of treeStageCutLeafNodes) {
                const key = treeKeyByStep.get(leaf.stepId)!;
                const entry = await stageCutStore.getCommitted!(key);
                throwIfAborted(options.signal);
                if (!entry) {
                  allHit = false;
                  break;
                }
                hits.set(leaf.stepId, entry);
              }
              if (allHit) {
                const verifyElapsedMs = Math.max(0, now() - verifyStart);
                for (const node of treeOrder) {
                  const hit = hits.get(node.stepId);
                  if (hit) {
                    stageCutKeyByStepId.set(node.stepId, hit.key);
                    if (!resumedStepIds.includes(node.stepId)) {
                      resumedStepIds.push(node.stepId);
                    }
                    checkpointCount += 1;
                    const normalizedSource = await normalizeStageCutSource(hit.source);
                    const preview = await buildPreviewFromSource(normalizedSource, hit.digest.bytes);
                    const resumedBlob = normalizedSource instanceof Blob
                      ? normalizedSource
                      : new Blob([normalizedSource.slice().buffer], { type: 'application/octet-stream' });
                    outputsByStepId.set(node.stepId, {
                      source: normalizedSource,
                      bytes: undefined,
                      blob: resumedBlob,
                      digest: hit.digest,
                    });
                    traces[node.index] = {
                      ...traces[node.index],
                      status: 'ok',
                      streamed: false,
                      resumedFromCheckpoint: true,
                      elapsedMs: verifyElapsedMs,
                      outputBytes: hit.digest.bytes,
                      outputSha256: hit.digest.sha256,
                      preview: preview.text,
                      previewTruncated: preview.truncated,
                      warnings: [],
                    };
                  } else {
                    if (!resumedStepIds.includes(node.stepId)) {
                      resumedStepIds.push(node.stepId);
                    }
                    traces[node.index] = {
                      ...traces[node.index],
                      status: 'ok',
                      streamed: false,
                      resumedFromCheckpoint: true,
                      elapsedMs: verifyElapsedMs,
                      warnings: [],
                    };
                  }
                  await releaseUpstreamStageCuts(stageCutInByStep.get(node.stepId) ?? []);
                }
                emit({
                  phase: 'running',
                  summary: `Resumed lockstep wave (${treeOrder.map((n) => n.stepId).join(' → ')}) from verified OPFS checkpoint.`,
                  steps: traces,
                  decompression,
                  streaming: lastStreaming,
                  streamingStepIds,
                  activeStepIndex: treeOrder[treeOrder.length - 1].index,
                  inputBytes: totalInitialBytes,
                  inputSha256,
                  inputDigests: buildCurrentInputDigests(),
                });
                continue;
              }
            }
          }

          // Try instantiating lockstep moonwater-stream-v1 sessions for every node in the tree.
          const sessions = new Map<string, BrowserStreamSession>();
          const stageWritersByStep = new Map<string, { key: string; writer: StageCutWriter }>();
          let canFuseTree = true;
          const meta = { maxDecompressedBytes: profile.maxDecompressedBytes };

          try {
            for (const node of treeOrder) {
              throwIfAborted(options.signal);
              if (deadline - now() <= 0) {
                activeStepIndex = node.index;
                activeStepStart = undefined;
                throw new RecipeTimeoutError(`Timed out before step "${node.stepId}". The execution worker was terminated.`);
              }
              const moduleBytes = moduleBytesById.get(node.artifact.id);
              if (!moduleBytes) {
                activeStepIndex = node.index;
                throw new WorkbenchError('preparation', `WASM artifact "${node.artifact.id}" was not loaded.`);
              }
              activeStepIndex = node.index;
              const session = await sessionFactory({
                step: node,
                moduleBytes,
                config: node.config,
                meta,
                chunkCapacityBytes: componentChunkBytes,
              });
              if (!session) {
                canFuseTree = false;
                break;
              }
              const streamInEdge = streamInByStep.get(node.stepId);
              if (streamInEdge) {
                const lastPort = session.portOrder[session.portOrder.length - 1];
                if (streamInEdge.toPort !== lastPort) {
                  session.dispose();
                  canFuseTree = false;
                  break;
                }
              }
              sessions.set(node.stepId, session);
            }

            if (!canFuseTree) {
              for (const session of sessions.values()) session.dispose();
              sessions.clear();
              for (const node of treeOrder) {
                await runIsolatedStep(node, componentChunkBytes);
              }
              continue;
            }

            // Prepare bindings & verify every declared port is satisfied cleanly.
            const portSourceByNode = new Map<
              string,
              Map<string, { source: StreamInputSource; extName?: string }>
            >();
            const inBytesByStep = new Map<string, number>();
            const outHashers = new Map<string, IncrementalSha256>();
            const outChunksByStep = new Map<string, Uint8Array<ArrayBuffer>[]>();
            const outTotalByStep = new Map<string, number>();
            const pendingSinkChunks: Uint8Array<ArrayBuffer>[] = [];
            const pendingStageChunksByStep = new Map<string, Uint8Array<ArrayBuffer>[]>();
            const previewChunksByStep = new Map<string, Uint8Array<ArrayBuffer>[]>();
            const previewLenByStep = new Map<string, number>();
            let sinkLeafStepId: string | undefined;

            for (const node of treeOrder) {
              const session = sessions.get(node.stepId)!;
              const nodePorts = new Map<string, { source: StreamInputSource; extName?: string }>();
              const extInputs = node.externalInputs ?? [];
              const stageCuts = stageCutInByStep.get(node.stepId) ?? [];

              if (!isMultiInput && node.index === 0 && extInputs.length === 0 && stageCuts.length === 0 && !streamInByStep.has(node.stepId)) {
                if (session.portOrder.length !== 1) {
                  throw new WorkbenchError(
                    'config',
                    `Multi-port module on "${node.stepId}" requires explicit recipe inputs bindings.`,
                  );
                }
                if (rootInputSource) {
                  nodePorts.set(session.portOrder[0], { source: rootInputSource, extName: 'input' });
                }
              } else {
                for (const ext of extInputs) {
                  const src = namedInputSources.get(ext.name);
                  if (!src) {
                    activeStepIndex = node.index;
                    throw new WorkbenchError(
                      'preparation',
                      `Missing recipe input "${ext.name}" for step "${node.stepId}" port "${ext.toPort}".`,
                    );
                  }
                  nodePorts.set(ext.toPort, { source: src, extName: ext.name });
                }
                for (const edge of stageCuts) {
                  const upstream = outputsByStepId.get(edge.fromStep);
                  if (!upstream) {
                    activeStepIndex = node.index;
                    throw new WorkbenchError(
                      'preparation',
                      `Missing upstream output bytes from step "${edge.fromStep}" for step "${node.stepId}" port "${edge.toPort}".`,
                    );
                  }
                  nodePorts.set(edge.toPort, { source: upstream.source });
                }
              }

              const streamInEdge = streamInByStep.get(node.stepId);
              for (const port of session.portOrder) {
                if (streamInEdge?.toPort !== port && !nodePorts.has(port)) {
                  activeStepIndex = node.index;
                  throw new WorkbenchError(
                    'config',
                    `Missing required streaming input port "${port}" on step "${node.stepId}".`,
                  );
                }
              }

              let initialStepBytes = 0;
              for (const binding of nodePorts.values()) {
                initialStepBytes += sourceByteLength(binding.source);
              }
              portSourceByNode.set(node.stepId, nodePorts);
              inBytesByStep.set(node.stepId, initialStepBytes);
              outHashers.set(node.stepId, new IncrementalSha256());
              previewChunksByStep.set(node.stepId, []);
              previewLenByStep.set(node.stepId, 0);
              if (streamOutgoingByStep.get(node.stepId)!.length === 0) {
                const isFinalLeaf = wantsOutputSink && finalSingleSinkStepId === node.stepId;
                const isStageLeaf = !isFinalLeaf && stageCutStore !== undefined && stageCutProducerIds.has(node.stepId);
                if (isFinalLeaf) {
                  sinkLeafStepId = node.stepId;
                } else if (isStageLeaf && stageCutStore) {
                  const key = treeKeyByStep.get(node.stepId)!;
                  const writer = await stageCutStore.openWriter(key);
                  stageWritersByStep.set(node.stepId, { key, writer });
                  pendingStageChunksByStep.set(node.stepId, []);
                } else {
                  outChunksByStep.set(node.stepId, []);
                  outTotalByStep.set(node.stepId, 0);
                }
              }
            }

            // Mark all steps in the lockstep tree running.
            const componentStart = now();
            for (const node of treeOrder) {
              traces[node.index] = {
                ...traces[node.index],
                status: 'running',
                inputBytes: inBytesByStep.get(node.stepId) ?? 0,
              };
            }
            activeStepIndex = rootStep.index;
            activeStepStart = componentStart;
            emit({
              phase: 'running',
              summary: `Streaming lockstep wave (${treeOrder.map((n) => n.stepId).join(' → ')}).`,
              steps: traces,
              decompression,
              streaming: lastStreaming,
              streamingStepIds,
              activeStepIndex: rootStep.index,
              inputBytes: totalInitialBytes,
              inputSha256,
              inputDigests: buildCurrentInputDigests(),
            });

            const emitFromStep = (stepId: string, view: Uint8Array): void => {
              if (view.byteLength === 0) return;
              outHashers.get(stepId)!.update(view);

              const prevLen = previewLenByStep.get(stepId)!;
              if (prevLen < previewBudget) {
                const rem = previewBudget - prevLen;
                const take = view.byteLength <= rem ? new Uint8Array(view) : view.subarray(0, rem).slice();
                previewChunksByStep.get(stepId)!.push(take);
                previewLenByStep.set(stepId, prevLen + take.byteLength);
              }

              const children = streamOutgoingByStep.get(stepId)!;
              if (children.length === 0) {
                const owned = new Uint8Array(view);
                if (stepId === sinkLeafStepId) {
                  pendingSinkChunks.push(owned);
                  return;
                }
                const pendingStage = pendingStageChunksByStep.get(stepId);
                if (pendingStage) {
                  pendingStage.push(owned);
                  return;
                }
                outChunksByStep.get(stepId)!.push(owned);
                outTotalByStep.set(stepId, outTotalByStep.get(stepId)! + owned.byteLength);
                return;
              }

              for (const child of children) {
                const childStep = stepById.get(child.toStep)!;
                const childSession = sessions.get(child.toStep)!;
                inBytesByStep.set(child.toStep, (inBytesByStep.get(child.toStep) ?? 0) + view.byteLength);
                activeStepIndex = childStep.index;
                childSession.push(child.toPort, view, (childView) => emitFromStep(child.toStep, childView));
              }
            };

            const flushPendingLeafWrites = async () => {
              if (pendingSinkChunks.length > 0 && options.onOutputChunk) {
                const batch = pendingSinkChunks.splice(0, pendingSinkChunks.length);
                for (const chunk of batch) {
                  throwIfAborted(options.signal);
                  await options.onOutputChunk(chunk);
                  deadline = Math.max(deadline, now() + timeoutMs);
                }
              }
              for (const [stepId, queue] of pendingStageChunksByStep.entries()) {
                if (queue.length === 0) continue;
                const writerEntry = stageWritersByStep.get(stepId);
                if (!writerEntry) continue;
                const batch = queue.splice(0, queue.length);
                for (const chunk of batch) {
                  throwIfAborted(options.signal);
                  await writerEntry.writer.sink.write(chunk);
                  deadline = Math.max(deadline, now() + timeoutMs);
                }
              }
            };

            const pumpSourceIntoPort = async (
              node: ResolvedRecipeStep,
              session: BrowserStreamSession,
              port: string,
              source: StreamInputSource,
              extName?: string,
              skipHash = false,
            ) => {
              const shouldHash = !skipHash && Boolean(extName && !externalInputDigests.has(extName));
              const hasher = shouldHash ? new IncrementalSha256() : undefined;
              const isBlob = !(source instanceof Uint8Array);
              const totalBytes = isBlob ? source.size : source.byteLength;

              const emitProgress = (processed: number) => {
                deadline = Math.max(deadline, now() + timeoutMs);
                lastStreaming = {
                  stepId: node.stepId,
                  port,
                  bytesProcessed: processed,
                  totalBytes,
                  chunkBytes: componentChunkBytes,
                  tier: profile.tier,
                  note: profile.note,
                  active: true,
                };
                emit({
                  phase: 'running',
                  summary: `Streaming ${node.stepId}.${port} (${treeOrder.map((n) => n.stepId).join(' → ')}).`,
                  steps: traces,
                  decompression,
                  streaming: lastStreaming,
                  streamingStepIds,
                  activeStepIndex: node.index,
                  inputBytes: totalInitialBytes,
                  inputSha256,
                  inputDigests: buildCurrentInputDigests(),
                });
              };

              if (totalBytes === 0) {
                emitProgress(0);
              } else {
                for (let offset = 0; offset < totalBytes; offset += componentChunkBytes) {
                  throwIfAborted(options.signal);
                  if (now() > deadline) {
                    activeStepIndex = node.index;
                    throw new RecipeTimeoutError(`Timed out while streaming step "${node.stepId}". The execution worker was terminated.`);
                  }
                  const end = Math.min(totalBytes, offset + componentChunkBytes);
                  const chunk = isBlob
                    ? new Uint8Array(await source.slice(offset, end).arrayBuffer())
                    : source.subarray(offset, end);
                  hasher?.update(chunk);
                  activeStepIndex = node.index;
                  session.push(port, chunk, (view) => emitFromStep(node.stepId, view));
                  await flushPendingLeafWrites();
                  emitProgress(end);
                }
              }
              activeStepIndex = node.index;
              session.endPort(port, (view) => emitFromStep(node.stepId, view));
              await flushPendingLeafWrites();

              if (extName && hasher && !externalInputDigests.has(extName)) {
                const digest: StreamDigest = {
                  bytes: hasher.totalBytes(),
                  sha256: hasher.digestHex(),
                };
                externalInputDigests.set(extName, digest);
                if (!isMultiInput && extName === 'input') {
                  inputSha256 = digest.sha256;
                }
              }
            };

            // Step A: Prime all materialize-index ports across the tree before probe streaming.
            for (const node of treeOrder) {
              const session = sessions.get(node.stepId)!;
              const nodePorts = portSourceByNode.get(node.stepId)!;
              const probePort = session.portOrder[session.portOrder.length - 1];
              for (const port of session.portOrder) {
                if (port === probePort) break;
                const binding = nodePorts.get(port);
                if (binding) {
                  await pumpSourceIntoPort(
                    node,
                    session,
                    port,
                    binding.source,
                    binding.extName,
                    !binding.extName,
                  );
                }
              }
            }

            // Step B: Stream root probe port lockstep across the tree.
            const rootSession = sessions.get(rootStep.stepId)!;
            const rootProbePort = rootSession.portOrder[rootSession.portOrder.length - 1];
            const rootBinding = portSourceByNode.get(rootStep.stepId)!.get(rootProbePort)!;
            await pumpSourceIntoPort(
              rootStep,
              rootSession,
              rootProbePort,
              rootBinding.source,
              rootBinding.extName,
              !rootBinding.extName,
            );
            activeStepIndex = rootStep.index;
            rootSession.finish((view) => emitFromStep(rootStep.stepId, view));
            await flushPendingLeafWrites();

            // Step C: Propagate EOF and finish downstream tree nodes in DFS parent-before-child order.
            for (let i = 1; i < treeOrder.length; i += 1) {
              const node = treeOrder[i];
              const session = sessions.get(node.stepId)!;
              const streamInEdge = streamInByStep.get(node.stepId)!;
              activeStepIndex = node.index;
              session.endPort(streamInEdge.toPort, (view) => emitFromStep(node.stepId, view));
              await flushPendingLeafWrites();
              session.finish((view) => emitFromStep(node.stepId, view));
              await flushPendingLeafWrites();
            }

            const totalComponentMs = Math.max(0, now() - componentStart);
            activeStepStart = undefined;

            // Populate step traces, commit StageCut leaves / terminal sink state, and free consumed StageCuts.
            for (const node of treeOrder) {
              if (!streamingStepIds.includes(node.stepId)) {
                streamingStepIds.push(node.stepId);
              }
              const outHasher = outHashers.get(node.stepId)!;
              const outTotal = outHasher.totalBytes();
              const outDigest: StreamDigest = {
                bytes: outTotal,
                sha256: outHasher.digestHex(),
              };
              const prevChunks = previewChunksByStep.get(node.stepId)!;
              const prevLen = previewLenByStep.get(node.stepId)!;
              const previewBytes = concatStepBytes(prevChunks, prevLen);
              const preview = outTotal > previewBudget
                ? { text: `${new TextDecoder().decode(previewBytes)}\n… Preview truncated.`, truncated: true }
                : previewOutput(previewBytes, previewBudget);

              traces[node.index] = {
                ...traces[node.index],
                status: 'ok',
                streamed: true,
                elapsedMs: totalComponentMs,
                inputBytes: inBytesByStep.get(node.stepId) ?? 0,
                outputBytes: outDigest.bytes,
                outputSha256: outDigest.sha256,
                preview: preview.text,
                previewTruncated: preview.truncated,
                warnings: [],
              };

              if (streamOutgoingByStep.get(node.stepId)!.length === 0) {
                if (node.stepId === sinkLeafStepId) {
                  finalStreamedToSink = true;
                  outputsByStepId.set(node.stepId, {
                    source: new Blob([], { type: 'application/octet-stream' }),
                    bytes: undefined,
                    blob: new Blob([], { type: 'application/octet-stream' }),
                    digest: outDigest,
                  });
                } else if (stageWritersByStep.has(node.stepId)) {
                  const { key, writer } = stageWritersByStep.get(node.stepId)!;
                  stageWritersByStep.delete(node.stepId);
                  const entry = await writer.commit(outDigest);
                  stageCutKeyByStepId.set(node.stepId, key);
                  checkpointCount += 1;
                  const normalizedSource = await normalizeStageCutSource(entry.source);
                  const entryBlob = normalizedSource instanceof Blob
                    ? normalizedSource
                    : new Blob([normalizedSource.slice().buffer], { type: 'application/octet-stream' });
                  outputsByStepId.set(node.stepId, {
                    source: normalizedSource,
                    bytes: undefined,
                    blob: entryBlob,
                    digest: entry.digest,
                  });
                } else {
                  const outChunks = outChunksByStep.get(node.stepId)!;
                  const outBlob = new Blob(outChunks, { type: 'application/octet-stream' });
                  const outBytes =
                    outTotal <= STREAM_INLINE_OUTPUT_LIMIT_BYTES
                      ? concatStepBytes(outChunks, outTotal)
                      : undefined;
                  outputsByStepId.set(node.stepId, {
                    source: outBlob,
                    bytes: outBytes,
                    blob: outBlob,
                    digest: outDigest,
                  });
                }
              }

              await releaseUpstreamStageCuts(stageCutInByStep.get(node.stepId) ?? []);
            }

            emit({
              phase: 'running',
              summary: `Completed lockstep wave (${treeOrder.map((n) => n.stepId).join(' → ')}).`,
              steps: traces,
              decompression,
              streaming: lastStreaming,
              streamingStepIds,
              activeStepIndex: treeOrder[treeOrder.length - 1].index,
              inputBytes: totalInitialBytes,
              inputSha256,
              inputDigests: buildCurrentInputDigests(),
            });
          } finally {
            for (const { writer } of stageWritersByStep.values()) {
              await writer.discard();
            }
            stageWritersByStep.clear();
            for (const session of sessions.values()) {
              session.dispose();
            }
          }
        }
      }
    }

    // Ensure every external input has an exact ADR-0008 digest (incremental O(1) RAM for any remaining Blobs).
    for (const key of [...externalInputSources.keys()].sort()) {
      if (!externalInputDigests.has(key)) {
        const src = externalInputSources.get(key)!;
        const digest = await hashStreamSource(src, effectiveChunkBytes, options.signal);
        throwIfAborted(options.signal);
        externalInputDigests.set(key, digest);
      }
    }
    inputDigests = buildCurrentInputDigests();
    if (!isMultiInput) {
      inputSha256 = inputDigests?.input?.sha256;
    }

    const completedStreaming = lastStreaming ? { ...lastStreaming, active: false } : undefined;
    const totalElapsedMs = Math.max(0, now() - runStart);

    if (sinkSteps.length <= 1) {
      const finalStep = sinkSteps[0] ?? steps[steps.length - 1];
      const finalTrace = traces[finalStep.index] ?? traces[traces.length - 1];
      const finalBuf = outputsByStepId.get(finalStep.stepId);
      return emit({
        phase: 'completed',
        summary: `Completed ${steps.length} ${steps.length === 1 ? 'step' : 'steps'} in ${formatDurationMs(totalElapsedMs)}.`,
        steps: traces,
        decompression,
        streaming: completedStreaming,
        streamingStepIds,
        ...(finalStreamedToSink ? { streamedToSink: true } : {}),
        totalElapsedMs,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests,
        finalOutputBytes: finalStreamedToSink ? undefined : finalBuf?.bytes,
        finalOutputBlob: finalStreamedToSink ? undefined : finalBuf?.blob,
        finalOutputByteLength: finalBuf?.digest.bytes ?? finalTrace?.outputBytes,
        finalOutputSha256: finalBuf?.digest.sha256 ?? finalTrace?.outputSha256,
        finalPreview: finalTrace?.preview ?? '',
        finalPreviewTruncated: finalTrace?.previewTruncated ?? false,
      });
    }

    // Multi-sink recipe (ADR-0009): assemble deterministic canonical JSON
    // bundle (`{"outputs":{...},"recipe":{"id":...,"version":...},"schemaVersion":"1"}\n`).
    const recipeRef = options.recipeRef ?? steps[0]?.recipeRef;
    if (!recipeRef) {
      throw new WorkbenchError(
        'preparation',
        'Multi-sink fan-out recipe requires recipe metadata to assemble the canonical JSON bundle.',
      );
    }
    const sortedSinks = [...sinkSteps].sort((left, right) =>
      left.stepId < right.stepId ? -1 : left.stepId > right.stepId ? 1 : 0,
    );
    const outputs: Record<string, unknown> = {};
    const decoder = new TextDecoder('utf-8', { fatal: true });
    for (const sink of sortedSinks) {
      const sinkBuf = outputsByStepId.get(sink.stepId);
      if (!sinkBuf) {
        throw new WorkbenchError('preparation', `Missing output bytes for fan-out sink "${sink.stepId}".`);
      }
      if (!sinkBuf.bytes && sinkBuf.digest.bytes > STREAM_INLINE_OUTPUT_LIMIT_BYTES) {
        throw new WorkbenchError(
          'limit',
          `Fan-out sink "${sink.stepId}" output (${formatByteCount(sinkBuf.digest.bytes)}) exceeds the ${formatByteCount(STREAM_INLINE_OUTPUT_LIMIT_BYTES)} inline JSON bundle limit.`,
        );
      }
      const sinkBytes = sinkBuf.bytes ?? (await materializeStreamSource(sinkBuf.blob));
      throwIfAborted(options.signal);
      try {
        outputs[sink.stepId] = JSON.parse(decoder.decode(sinkBytes)) as unknown;
      } catch (parseErr) {
        const msg = parseErr instanceof Error ? parseErr.message : String(parseErr);
        throw new WorkbenchError('trap', `Fan-out sink "${sink.stepId}" did not emit valid UTF-8 JSON: ${msg}`);
      }
    }
    const bundleText = `${canonicalJson({
      outputs,
      recipe: { id: recipeRef.id, version: recipeRef.version },
      schemaVersion: '1',
    })}\n`;
    const finalOutputBytes = new TextEncoder().encode(bundleText);
    const finalOutputSha256 = await sha256Hex(finalOutputBytes);
    const finalPreview = previewOutput(finalOutputBytes, previewBudget);
    if (wantsOutputSink) {
      await streamBytesToSink(finalOutputBytes, effectiveChunkBytes);
      finalStreamedToSink = true;
    }
    const finalOutputBlob = finalStreamedToSink
      ? undefined
      : new Blob([finalOutputBytes.slice().buffer], { type: 'application/json' });
    return emit({
      phase: 'completed',
      summary: `Completed ${steps.length} steps (${sinkSteps.length} fan-out sinks) in ${formatDurationMs(totalElapsedMs)}.`,
      steps: traces,
      decompression,
      streaming: completedStreaming,
      streamingStepIds,
      ...(finalStreamedToSink ? { streamedToSink: true } : {}),
      totalElapsedMs,
      inputBytes: totalInitialBytes,
      inputSha256,
      inputDigests,
      finalOutputBytes: finalStreamedToSink ? undefined : finalOutputBytes,
      finalOutputBlob,
      finalOutputByteLength: finalOutputBytes.byteLength,
      finalOutputSha256,
      finalPreview: finalPreview.text,
      finalPreviewTruncated: finalPreview.truncated,
    });
  } catch (error) {
    const totalElapsedMs = Math.max(0, now() - runStart);
    const failedStepElapsedMs = activeStepStart !== undefined ? Math.max(0, now() - activeStepStart) : undefined;
    const stoppedStreaming = lastStreaming ? { ...lastStreaming, active: false } : undefined;
    const currentDigests = buildCurrentInputDigests();
    if (error instanceof RecipeTimeoutError) {
      if (activeStepIndex !== undefined) {
        traces[activeStepIndex] = {
          ...traces[activeStepIndex],
          status: 'error',
          elapsedMs: failedStepElapsedMs,
          errorMessage: error.message,
        };
      }
      return emit({
        phase: 'timed-out',
        summary: error.message,
        steps: traces,
        decompression,
        streaming: stoppedStreaming,
        streamingStepIds,
        totalElapsedMs,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests: currentDigests,
        failedStepId: decompressing
          ? 'gzip-decompress'
          : activeStepIndex !== undefined
            ? steps[activeStepIndex]?.stepId
            : undefined,
      });
    }

    if (isAbortError(error) || options.signal?.aborted) {
      if (activeStepIndex !== undefined && traces[activeStepIndex]?.status === 'running') {
        traces[activeStepIndex] = {
          ...traces[activeStepIndex],
          status: 'idle',
        };
      }
      return emit({
        phase: 'canceled',
        summary: 'Canceled. The execution worker was terminated.',
        steps: traces,
        decompression,
        streaming: stoppedStreaming,
        streamingStepIds,
        totalElapsedMs,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests: currentDigests,
      });
    }

    const failure: FailureKind = error instanceof WorkbenchError ? error.failure : 'preparation';
    const message = error instanceof Error ? error.message : 'Execution failed.';
    const failedStepId = decompressing
      ? 'gzip-decompress'
      : activeStepIndex !== undefined
        ? steps[activeStepIndex]?.stepId
        : undefined;
    if (activeStepIndex !== undefined) {
      traces[activeStepIndex] = {
        ...traces[activeStepIndex],
        status: 'error',
        elapsedMs: failedStepElapsedMs,
        failure,
        errorMessage: message,
      };
    }
    for (let i = 0; i < traces.length; i += 1) {
      if (traces[i].status === 'running') {
        traces[i] = { ...traces[i], status: 'idle' };
      }
    }
    return emit({
      phase: 'failed',
      summary: decompressing
        ? `Gzip decompression failed. ${message}`
        : failedStepId
          ? `Step "${failedStepId}" failed. ${message}`
          : message,
      steps: traces,
      decompression,
      streaming: stoppedStreaming,
      streamingStepIds,
      totalElapsedMs,
      inputBytes: totalInitialBytes,
      inputSha256,
      inputDigests: currentDigests,
      failure,
      failedStepId,
    });
  }
}

export type AdapterStepExecutorOptions = {
  compileModule?: (cacheKey: string, moduleBytes: Uint8Array) => Promise<WebAssembly.Module>;
};

export function createAdapterStepExecutor(
  executorOptions?: AdapterStepExecutorOptions,
): RecipeStepExecutor {
  const executor: RecipeStepExecutor = async ({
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
    onOutputChunk,
  }) => {
    throwIfAborted(signal);
    if (timeoutMs <= 0) throw new RecipeTimeoutError();
    const isV2 =
      step.artifact.interface === RECIPE_RUNNER_V2_ABI
      || inputPorts !== undefined
      || inputPortSources !== undefined;
    const adapter = isV2 ? new MoonwaterAbiV2Adapter() : new MoonwaterAbiV1Adapter();
    try {
      await adapter.prepare(toArrayBuffer(moduleBytes));
      throwIfAborted(signal);

      if (adapter.supportsStreaming()) {
        const portOrder = adapter.streamPortOrder();
        const streamInputs: Record<string, StreamInputSource> = {};
        if (isV2) {
          const sources = inputPortSources ?? inputPorts ?? {};
          for (const [portName, src] of Object.entries(sources)) {
            streamInputs[portName] = src;
          }
        } else {
          streamInputs[portOrder[0]] = inputSource ?? inputBytes;
        }
        const profile = streamProfile ?? resolveBrowserExecutionProfile();
        const result = await adapter.executeStream({
          inputs: streamInputs,
          config,
          meta: { maxDecompressedBytes: profile.maxDecompressedBytes },
          chunkBytes: chunkBytes ?? profile.chunkBytes,
          onProgress: onStreamProgress,
          onOutputChunk,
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
          ...(result.streamedToSink ? { streamedToSink: true } : {}),
          chunkBytes: result.chunkBytes,
          warnings: result.warnings,
        };
      }

      // Non-streaming fallback: enforce contiguous browser policy budget BEFORE materializing any Blob.
      const configBytes = new TextEncoder().encode(canonicalJson(config));
      const stepTotalInputBytes = isV2
        ? Object.values(inputPortSources ?? inputPorts ?? {}).reduce((sum, src) => sum + sourceByteLength(src), 0)
        : sourceByteLength(inputSource ?? inputBytes);
      assertAssetBudget({
        inputBytes: stepTotalInputBytes,
        moduleBytes: totalModuleBytes ?? moduleBytes.byteLength,
        expectedBytes: 0,
        configBytes: configBytes.byteLength,
        adapterId: step.artifact.interface,
      });

      if (adapter instanceof MoonwaterAbiV2Adapter) {
        const portBuffers: Record<string, ArrayBuffer> = {};
        const sources = inputPortSources ?? inputPorts ?? {};
        for (const [portName, src] of Object.entries(sources)) {
          const bytes = await materializeStreamSource(src);
          throwIfAborted(signal);
          portBuffers[portName] = toArrayBuffer(bytes);
        }
        const result = await adapter.executeMulti(portBuffers, config);
        throwIfAborted(signal);
        return {
          outputBytes: new Uint8Array(result.outputBytes),
          streamed: false,
          warnings: result.warnings,
        };
      }

      const bytes = inputSource ? await materializeStreamSource(inputSource) : inputBytes;
      throwIfAborted(signal);
      const result = await adapter.execute(toArrayBuffer(bytes), config);
      throwIfAborted(signal);
      return {
        outputBytes: new Uint8Array(result.outputBytes),
        streamed: false,
        warnings: result.warnings,
      };
    } finally {
      adapter.dispose();
    }
  };
  const createStreamSession: StreamSessionFactory = async ({
    step,
    moduleBytes,
    config,
    meta,
    chunkCapacityBytes,
  }) => {
    const cacheKey = step.artifact.asset.sha256 || step.artifact.id;
    const moduleOrBytes = executorOptions?.compileModule
      ? await executorOptions.compileModule(cacheKey, moduleBytes)
      : moduleBytes;
    return tryCreateBrowserStreamSession(moduleOrBytes, {
      config,
      meta,
      chunkCapacityBytes,
    });
  };
  Object.defineProperty(executor, 'supportsStreaming', { value: true, enumerable: true });
  Object.defineProperty(executor, 'createStreamSession', { value: createStreamSession, enumerable: true });
  return executor;
}

export function formatByteCount(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
}

export function formatDurationMs(ms: number): string {
  if (ms < 1) return '< 1 ms';
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

export function tryFormatJson(text: string): string | null {
  try {
    const parsed: unknown = JSON.parse(text);
    return JSON.stringify(parsed, null, 2);
  } catch {
    return null;
  }
}

export function isStreamInputSource(value: unknown): value is StreamInputSource {
  return value instanceof Uint8Array || value instanceof Blob;
}

export function sourceByteLength(source: StreamInputSource): number {
  return source instanceof Uint8Array ? source.byteLength : source.size;
}

export function inputValueByteLength(value: RecipeInitialInputValue): number {
  if (Array.isArray(value)) {
    return value.reduce((sum, item) => sum + sourceByteLength(item), 0);
  }
  return sourceByteLength(value as StreamInputSource);
}

async function runAdr0026RecipePipeline(
  steps: readonly ResolvedRecipeStep[],
  initialInput: RecipeInitialInput,
  options: RunRecipeOptions,
  ctx: {
    now: () => number;
    timeoutMs: number;
    previewBudget: number;
    profile: BrowserExecutionProfile;
    effectiveChunkBytes: number;
    traces: RecipeStepTrace[];
    emit: (state: RecipeRunState) => RecipeRunState;
    totalInitialBytes: number;
  },
): Promise<RecipeRunState> {
  const { now, timeoutMs, previewBudget, profile, effectiveChunkBytes, traces, emit, totalInitialBytes } = ctx;
  const runStart = now();
  let deadline = runStart + timeoutMs;
  const streamingStepIds: string[] = [];
  let lastStreaming: RecipeStreamingProgress | undefined;

  const uniqueArtifacts = new Map<string, Artifact>();
  const artifactByToolKey = new Map<string, Artifact>();
  for (const step of steps) {
    uniqueArtifacts.set(step.artifact.id, step.artifact);
    artifactByToolKey.set(refKey(step.tool.ref), step.artifact);
  }

  try {
    throwIfAborted(options.signal);
    emit({
      phase: 'preparing',
      summary: `Preparing ${uniqueArtifacts.size} verified WASM ${uniqueArtifacts.size === 1 ? 'module' : 'modules'}.`,
      steps: traces,
      streamingStepIds,
      inputBytes: totalInitialBytes,
    });

    const loadedEntries = await Promise.all(
      [...uniqueArtifacts.values()].map(async (artifact) => {
        const bytes = await options.loadModule(artifact, options.signal);
        return [artifact.id, bytes] as const;
      }),
    );
    throwIfAborted(options.signal);
    const moduleBytesById = new Map<string, Uint8Array>(loadedEntries);

    const resolvedRecipeRef = options.recipeRef ?? steps[0]?.recipeRef ?? {
      id: 'moonwater.custom-recipe',
      version: '0.1.0',
    };

    const recipeInputs: { name: string; toStep: string; toPort: string }[] = [];
    const recipeEdges: { fromStep: string; fromPort: string; toStep: string; toPort: string }[] = [];
    const toolDataFlow: Record<string, ToolDataFlowHint> = {};

    for (const step of steps) {
      for (const ext of step.externalInputs ?? []) {
        recipeInputs.push({ name: ext.name, toStep: step.stepId, toPort: ext.toPort });
      }
      const inEdges = step.incomingEdges ?? (step.incomingEdge ? [step.incomingEdge] : []);
      for (const edge of inEdges) {
        recipeEdges.push({
          fromStep: edge.fromStep,
          fromPort: edge.fromPort,
          toStep: step.stepId,
          toPort: edge.toPort,
        });
      }
      if (step.dataFlow) {
        toolDataFlow[step.tool.ref.id] = {
          inputPorts: step.dataFlow.inputPorts.map((p) => ({ port: p.port, role: p.role })),
          volumeProfile: step.dataFlow.volumeProfile,
          computeWeight: step.dataFlow.computeWeight,
        };
      }
    }

    const synthesizedRecipe: MoonwaterRecipe = {
      ref: { id: resolvedRecipeRef.id, version: resolvedRecipeRef.version },
      ...(recipeInputs.length > 0 ? { inputs: recipeInputs } : {}),
      ...(options.recipeOutputs && options.recipeOutputs.length > 0
        ? { outputs: options.recipeOutputs.map((binding) => ({ ...binding })) }
        : {}),
      steps: steps.map((step) => ({
        id: step.stepId,
        tool: { id: step.tool.ref.id, version: step.tool.ref.version },
        config: step.config,
      })),
      edges: recipeEdges,
      composition: 'compatible',
      scientificValidation: 'not-provided',
    };

    const isMultiInput = !isStreamInputSource(initialInput);
    const inputsMap: Record<string, RecipeInitialInputValue> = isMultiInput
      ? initialInput
      : { [recipeInputs[0]?.name ?? 'input']: initialInput };

    const outputSinks: Record<string, StreamOutputSink> | undefined =
      options.outputSinkNames && options.outputSinkNames.length > 0 && options.onNamedOutputChunk
        ? Object.fromEntries(
            options.outputSinkNames.map((portName) => [
              portName,
              {
                write: async (chunk: Uint8Array) => {
                  throwIfAborted(options.signal);
                  if (now() > deadline) {
                    throw new RecipeTimeoutError('Timed out while streaming output to disk sink. The execution worker was terminated.');
                  }
                  await options.onNamedOutputChunk!(portName, chunk);
                  deadline = Math.max(deadline, now() + timeoutMs);
                },
              } satisfies StreamOutputSink,
            ]),
          )
        : undefined;

    const singleOutputSink: StreamOutputSink | undefined =
      !outputSinks && typeof options.onOutputChunk === 'function' && (options.streamToSink ?? true)
        ? {
            write: async (chunk: Uint8Array) => {
              throwIfAborted(options.signal);
              if (now() > deadline) {
                throw new RecipeTimeoutError('Timed out while streaming output to disk sink. The execution worker was terminated.');
              }
              await options.onOutputChunk!(chunk);
              deadline = Math.max(deadline, now() + timeoutMs);
            },
          }
        : undefined;

    for (let i = 0; i < traces.length; i += 1) {
      traces[i] = { ...traces[i], status: 'running' };
    }
    emit({
      phase: 'running',
      summary: `Streaming ${steps.length} ${steps.length === 1 ? 'step' : 'steps'} in single-pass lockstep…`,
      steps: traces,
      streaming: lastStreaming,
      streamingStepIds,
      activeStepIndex: 0,
      inputBytes: totalInitialBytes,
    });

    const sdkResult = await runMoonwaterRecipe({
      recipe: synthesizedRecipe,
      resolveModule: (toolId, version) => {
        const artifact = artifactByToolKey.get(`${toolId}@${version}`);
        if (!artifact) {
          throw new WorkbenchError('preparation', `WASM artifact for "${toolId}@${version}" was not loaded.`);
        }
        const bytes = moduleBytesById.get(artifact.id);
        if (!bytes) {
          throw new WorkbenchError('preparation', `WASM artifact "${artifact.id}" was not loaded.`);
        }
        return bytes;
      },
      inputs: inputsMap,
      chunkBytes: effectiveChunkBytes,
      previewLimitBytes: previewBudget,
      toolDataFlow,
      ...(outputSinks ? { outputSinks } : {}),
      ...(singleOutputSink ? { outputSink: singleOutputSink } : {}),
      ...(options.stageCutStore ? { stageStore: options.stageCutStore } : {}),
      ...(options.resumeFromCheckpoints !== undefined
        ? { resumeFromCheckpoints: options.resumeFromCheckpoints }
        : {}),
      onProgress: (event) => {
        deadline = Math.max(deadline, now() + timeoutMs);
        if (!streamingStepIds.includes(event.stepId)) {
          streamingStepIds.push(event.stepId);
        }
        lastStreaming = {
          stepId: event.stepId,
          port: event.port,
          bytesProcessed: event.bytesProcessed,
          totalBytes: event.totalBytes,
          chunkBytes: event.chunkBytes,
          tier: profile.tier,
          note: profile.note,
          active: true,
        };
        emit({
          phase: 'running',
          summary: `Streaming step ${event.stepIndex + 1} of ${event.totalSteps}: ${event.stepId} (${formatByteCount(event.bytesProcessed)} / ${formatByteCount(event.totalBytes)}).`,
          steps: traces,
          streaming: lastStreaming,
          streamingStepIds,
          activeStepIndex: event.stepIndex,
          inputBytes: totalInitialBytes,
        });
      },
    });
    throwIfAborted(options.signal);

    const totalElapsedMs = Math.max(0, now() - runStart);
    const stepResultById = new Map(sdkResult.steps.map((s) => [s.stepId, s]));
    for (let i = 0; i < steps.length; i += 1) {
      const step = steps[i];
      const sr = stepResultById.get(step.stepId);
      if (sr?.streamed && !streamingStepIds.includes(step.stepId)) {
        streamingStepIds.push(step.stepId);
      }
      traces[i] = {
        ...traces[i],
        status: 'ok',
        streamed: sr?.streamed ?? false,
        resumedFromCheckpoint: sdkResult.resumedStepIds?.includes(step.stepId) ?? false,
        outputBytes: sr?.outputDigest.bytes,
        outputSha256: sr?.outputDigest.sha256,
        warnings: [],
      };
    }

    if (lastStreaming) {
      lastStreaming = { ...lastStreaming, active: false };
    }

    let namedOutputs: Record<string, BrowserNamedRecipeOutput> | undefined;
    if (sdkResult.outputs) {
      namedOutputs = {};
      for (const [name, out] of Object.entries(sdkResult.outputs)) {
        namedOutputs[name] = {
          name: out.name,
          fromStep: out.fromStep,
          fromPort: out.fromPort,
          bytes: out.outputBytes,
          blob: out.outputBlob,
          byteLength: out.outputDigest.bytes,
          sha256: out.outputDigest.sha256,
          preview: out.outputTextPreview,
          previewTruncated: out.outputDigest.bytes > previewBudget,
          streamedToSink: out.outputStreamedToSink,
        };
      }
    }

    const streamedToSink = Boolean(
      sdkResult.outputStreamedToSink
      || (namedOutputs && Object.values(namedOutputs).some((o) => o.streamedToSink)),
    );
    const outputSummary = namedOutputs
      ? Object.entries(namedOutputs)
          .map(([name, out]) => `${name}: ${formatByteCount(out.byteLength)}`)
          .join(', ')
      : formatByteCount(sdkResult.outputDigest.bytes);

    return emit({
      phase: 'completed',
      summary: `Completed ${steps.length} ${steps.length === 1 ? 'step' : 'steps'} in ${formatDurationMs(totalElapsedMs)} (${outputSummary}; ${sdkResult.wavePlan.numWaves} ${sdkResult.wavePlan.numWaves === 1 ? 'streaming wave' : 'waves'}).`,
      steps: traces,
      streaming: lastStreaming,
      streamingStepIds,
      streamedToSink,
      totalElapsedMs,
      inputBytes: totalInitialBytes,
      inputDigests: sdkResult.inputDigests,
      namedOutputs,
      finalOutputBytes: sdkResult.outputBytes,
      finalOutputBlob: sdkResult.outputBlob,
      finalOutputByteLength: sdkResult.outputDigest.bytes,
      finalOutputSha256: sdkResult.outputDigest.sha256,
      finalPreview: sdkResult.outputTextPreview,
      finalPreviewTruncated: sdkResult.outputDigest.bytes > previewBudget,
    });
  } catch (error) {
    if (lastStreaming) {
      lastStreaming = { ...lastStreaming, active: false };
    }
    if (error instanceof DOMException && error.name === 'AbortError') {
      return emit({
        phase: 'canceled',
        summary: 'Canceled. The execution worker was terminated.',
        steps: traces.map((t) => (t.status === 'running' ? { ...t, status: 'idle' } : t)),
        streaming: lastStreaming,
        streamingStepIds,
        inputBytes: totalInitialBytes,
      });
    }
    if (error instanceof RecipeTimeoutError) {
      return emit({
        phase: 'timed-out',
        summary: error.message,
        steps: traces,
        streaming: lastStreaming,
        streamingStepIds,
        inputBytes: totalInitialBytes,
      });
    }
    const message = error instanceof Error ? error.message : 'Execution failed.';
    const failure: FailureKind = error instanceof WorkbenchError ? error.failure : 'trap';
    for (let i = 0; i < traces.length; i += 1) {
      if (traces[i].status === 'running') {
        traces[i] = { ...traces[i], status: 'error', failure, errorMessage: message };
      }
    }
    return emit({
      phase: 'failed',
      summary: message,
      steps: traces,
      streaming: lastStreaming,
      streamingStepIds,
      inputBytes: totalInitialBytes,
      failure,
    });
  }
}

export async function materializeStreamSource(source: StreamInputSource): Promise<Uint8Array> {
  if (source instanceof Uint8Array) return source;
  return new Uint8Array(await source.arrayBuffer());
}

async function hashStreamSource(
  source: StreamInputSource,
  chunkBytes: number,
  signal?: AbortSignal,
): Promise<StreamDigest> {
  const hasher = new IncrementalSha256();
  if (source instanceof Uint8Array) {
    hasher.update(source);
    return { bytes: hasher.totalBytes(), sha256: hasher.digestHex() };
  }
  const step = Math.max(1, Math.min(chunkBytes, MAX_STREAM_CHUNK_BYTES));
  for (let offset = 0; offset < source.size; offset += step) {
    throwIfAborted(signal);
    const end = Math.min(source.size, offset + step);
    const chunk = new Uint8Array(await source.slice(offset, end).arrayBuffer());
    hasher.update(chunk);
  }
  return { bytes: hasher.totalBytes(), sha256: hasher.digestHex() };
}

async function buildStepArtifactBuffer(
  result: StepExecutionOutput,
  chunkBytes: number,
  signal?: AbortSignal,
): Promise<StepArtifactBuffer> {
  if (result.outputBlob) {
    const digest = result.outputDigest ?? (await hashStreamSource(result.outputBlob, chunkBytes, signal));
    return {
      source: result.outputBlob,
      bytes: result.outputBytesOmitted ? undefined : result.outputBytes,
      blob: result.outputBlob,
      digest,
    };
  }
  const bytes = result.outputBytes;
  const digest = result.outputDigest ?? {
    bytes: bytes.byteLength,
    sha256: await sha256Hex(bytes),
  };
  const blob = new Blob([bytes.slice().buffer], { type: 'application/octet-stream' });
  return {
    source: bytes,
    bytes,
    blob,
    digest,
  };
}

function buildStepPreview(
  result: StepExecutionOutput,
  buffer: StepArtifactBuffer,
  previewBudget: number,
): { text: string; truncated: boolean } {
  if (result.previewBytes) {
    if (buffer.digest.bytes > previewBudget) {
      const slice = result.previewBytes.byteLength > previewBudget
        ? result.previewBytes.subarray(0, previewBudget)
        : result.previewBytes;
      return {
        text: `${new TextDecoder().decode(slice)}\n… Preview truncated.`,
        truncated: true,
      };
    }
    return previewOutput(result.previewBytes, previewBudget);
  }
  if (buffer.bytes) {
    return previewOutput(buffer.bytes, previewBudget);
  }
  return { text: '', truncated: buffer.digest.bytes > 0 };
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  return bytes.slice().buffer;
}

function throwIfAborted(signal: AbortSignal | undefined): void {
  if (signal?.aborted) {
    throw new DOMException('The recipe run was canceled.', 'AbortError');
  }
}

function isAbortError(error: unknown): boolean {
  return error instanceof DOMException && error.name === 'AbortError';
}

import { configErrors } from '../catalog/config.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import { findTool, refKey } from '../catalog/model.ts';
import type { Artifact, Asset, Catalog, Port, Recipe, Ref, ToolVersion } from '../catalog/types.ts';
import {
  MoonwaterAbiV1Adapter,
  MoonwaterAbiV2Adapter,
  type StreamInputSource,
  type StreamProgressEvent,
} from './adapter.ts';
import { previewOutput } from './compare.ts';
import {
  MAX_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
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
import { IncrementalSha256 } from './sha256.ts';

export const RECIPE_RUNNER_ABI = 'moonwater-abi-v1';
export const RECIPE_RUNNER_V2_ABI = 'moonwater-abi-v2';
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

export type ResolvedRecipeStep = {
  index: number;
  stepId: string;
  tool: ToolVersion;
  artifact: Artifact;
  config: Record<string, unknown>;
  incomingEdge?: ResolvedIncomingEdge;
  incomingEdges?: ResolvedIncomingEdge[];
  externalInputs?: { name: string; toPort: string }[];
  outgoingEdge?: ResolvedRecipeEdge;
  outgoingEdges?: ResolvedRecipeEdge[];
  isSink?: boolean;
  recipeRef?: Ref;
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
    }
  | { ok: false; reason: string };

export type RecipeInputPreset = {
  exampleId: string;
  label: string;
  asset: Asset;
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
  failure?: FailureKind;
  failedStepId?: string;
};

export type RecipeInitialInput = StreamInputSource | Record<string, StreamInputSource>;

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
  chunkBytes?: number;
  warnings: string[];
};

export type RecipeStepExecutor = ((input: StepExecutionInput) => Promise<StepExecutionOutput>) & {
  /** True when the executor can detect and run `moonwater-stream-v1` modules directly on `Blob`/`File` sources. */
  readonly supportsStreaming?: boolean;
};
export type ModuleBytesLoader = (artifact: Artifact, signal?: AbortSignal) => Promise<Uint8Array>;

export type RunRecipeOptions = {
  loadModule: ModuleBytesLoader;
  executeStep: RecipeStepExecutor;
  recipeRef?: Ref;
  gzipDecompressArtifact?: Artifact;
  timeoutMs?: number;
  previewBudgetBytes?: number;
  executionProfileOptions?: BrowserExecutionProfileOptions;
  chunkBytes?: number;
  signal?: AbortSignal;
  now?: () => number;
  onUpdate?: (state: RecipeRunState) => void;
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

    const requiredAbi = tool.inputs.length > 1 ? RECIPE_RUNNER_V2_ABI : RECIPE_RUNNER_ABI;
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

  const resolvedSteps: ResolvedRecipeStep[] = orderedRaw.map((step, index) => {
    const tool = toolByStepId.get(step.id)!;
    const artifact = artifactByStepId.get(step.id)!;
    const config = configByStepId.get(step.id)!;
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
  if (sinkSteps.length >= 2) {
    for (const sink of sinkSteps) {
      const emitsJson = sink.tool.outputs.length === 1 && sink.tool.outputs.every((port) => port.type.id !== 'bytes');
      if (!emitsJson) {
        return {
          ok: false,
          reason: `Fan-out terminal sink "${sink.stepId}" (${refKey(sink.tool.ref)}) emits raw bytes; multi-sink recipes require JSON-output terminal sinks (ADR-0009).`,
        };
      }
    }
  }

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
    if (example.input && example.input.redistribution === 'allowed') {
      asset = example.input;
    } else if (targetPortName && example.inputs?.[targetPortName]?.redistribution === 'allowed') {
      asset = example.inputs[targetPortName];
    }
    if (!asset) continue;
    const exampleFormat = typeof example.config.format === 'string' ? example.config.format : undefined;
    presets.push({
      exampleId: example.id,
      label: example.label,
      asset,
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

  const emit = (state: RecipeRunState): RecipeRunState => {
    const snapshot: RecipeRunState = {
      ...state,
      streaming: state.streaming ? { ...state.streaming } : undefined,
      streamingStepIds: [...state.streamingStepIds],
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
    ? Object.values(initialInput).reduce((sum, src) => sum + sourceByteLength(src), 0)
    : sourceByteLength(initialInput);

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
        externalInputSources.set(portName, src);
        namedInputSources.set(portName, src);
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
    const sinkSteps = steps.filter((step) => (step.isSink ?? !consumerCounts.has(step.stepId)));
    const outputsByStepId = new Map<string, StepArtifactBuffer>();

    for (const [index, step] of steps.entries()) {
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
        // Streaming-capable executors consume zero-copy inputSource / inputPortSources directly
        // and only materialize Uint8Array if the prepared WASM module lacks moonwater-stream-v1.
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

      const stepStart = now();
      activeStepStart = stepStart;
      const result = await options.executeStep({
        step,
        moduleBytes,
        inputBytes: stepInputBytes,
        inputPorts: stepInputPorts,
        inputSource: stepInputSource,
        inputPortSources: stepInputPortSources,
        config: step.config,
        streamProfile: profile,
        chunkBytes: effectiveChunkBytes,
        totalModuleBytes: actualModuleBytes,
        timeoutMs: remainingMs,
        signal: options.signal,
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
      const stepElapsedMs = Math.max(0, now() - stepStart);
      activeStepStart = undefined;
      throwIfAborted(options.signal);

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
            chunkBytes: result.chunkBytes ?? effectiveChunkBytes,
            tier: profile.tier,
            note: profile.note,
            active: true,
          };
        }

        // Reuse incrementally hashed external input digests from executeStream (zero extra pass!).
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

      const artifactBuffer = await buildStepArtifactBuffer(result, effectiveChunkBytes, options.signal);
      throwIfAborted(options.signal);

      const preview = buildStepPreview(result, artifactBuffer, previewBudget);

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
      for (const edge of inEdges) {
        const remaining = (consumerCounts.get(edge.fromStep) ?? 1) - 1;
        if (remaining <= 0) {
          outputsByStepId.delete(edge.fromStep);
        } else {
          consumerCounts.set(edge.fromStep, remaining);
        }
      }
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
        totalElapsedMs,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests,
        finalOutputBytes: finalBuf?.bytes,
        finalOutputBlob: finalBuf?.blob,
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
    const finalOutputBlob = new Blob([finalOutputBytes.slice().buffer], { type: 'application/json' });
    const finalOutputSha256 = await sha256Hex(finalOutputBytes);
    const finalPreview = previewOutput(finalOutputBytes, previewBudget);
    return emit({
      phase: 'completed',
      summary: `Completed ${steps.length} steps (${sinkSteps.length} fan-out sinks) in ${formatDurationMs(totalElapsedMs)}.`,
      steps: traces,
      decompression,
      streaming: completedStreaming,
      streamingStepIds,
      totalElapsedMs,
      inputBytes: totalInitialBytes,
      inputSha256,
      inputDigests,
      finalOutputBytes,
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

export function createAdapterStepExecutor(): RecipeStepExecutor {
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
  Object.defineProperty(executor, 'supportsStreaming', { value: true, enumerable: true });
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

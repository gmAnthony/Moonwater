import { configErrors } from '../catalog/config.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import { findTool, refKey } from '../catalog/model.ts';
import type { Artifact, Asset, Catalog, Port, Recipe, Ref, ToolVersion } from '../catalog/types.ts';
import { MoonwaterAbiV1Adapter, MoonwaterAbiV2Adapter } from './adapter.ts';
import { previewOutput } from './compare.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import { GZIP_DECOMPRESS_TOOL_ID, type GzipDecompressionSummary } from './gzipBoundary.ts';
import { assertAssetBudget } from './limits.ts';
import { capTimeout, sitePolicy } from './policy.ts';
import type { StreamDigest } from './receipt.ts';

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

export type RecipeStepTrace = {
  stepId: string;
  toolRef: Ref;
  toolName: string;
  artifactId: string;
  artifactSha256: string;
  config: Record<string, unknown>;
  status: StepStatus;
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
  activeStepIndex?: number;
  totalElapsedMs?: number;
  inputBytes?: number;
  inputSha256?: string;
  inputDigests?: Record<string, StreamDigest>;
  finalOutputBytes?: Uint8Array;
  finalOutputSha256?: string;
  finalPreview?: string;
  finalPreviewTruncated?: boolean;
  failure?: FailureKind;
  failedStepId?: string;
};

export type StepExecutionInput = {
  step: ResolvedRecipeStep;
  moduleBytes: Uint8Array;
  inputBytes: Uint8Array;
  inputPorts?: Record<string, Uint8Array>;
  config: Record<string, unknown>;
  timeoutMs: number;
  signal?: AbortSignal;
};

export type StepExecutionOutput = {
  outputBytes: Uint8Array;
  warnings: string[];
};

export type RecipeStepExecutor = (input: StepExecutionInput) => Promise<StepExecutionOutput>;
export type ModuleBytesLoader = (artifact: Artifact, signal?: AbortSignal) => Promise<Uint8Array>;

export type RunRecipeOptions = {
  loadModule: ModuleBytesLoader;
  executeStep: RecipeStepExecutor;
  recipeRef?: Ref;
  gzipDecompressArtifact?: Artifact;
  timeoutMs?: number;
  previewBudgetBytes?: number;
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

export function createIdleRecipeState(steps: readonly ResolvedRecipeStep[]): RecipeRunState {
  return {
    phase: 'idle',
    summary: 'Ready. Load a sample fixture, paste input, or select a local file to run.',
    steps: createInitialStepTraces(steps),
  };
}

export async function runRecipePipeline(
  steps: readonly ResolvedRecipeStep[],
  initialInput: Uint8Array | Record<string, Uint8Array>,
  options: RunRecipeOptions,
): Promise<RecipeRunState> {
  const now = options.now ?? (() => performance.now());
  const timeoutMs = capTimeout(options.timeoutMs);
  const previewBudget = options.previewBudgetBytes ?? sitePolicy.previewBudgetBytes;
  const traces = createInitialStepTraces(steps);

  const emit = (state: RecipeRunState): RecipeRunState => {
    const snapshot: RecipeRunState = {
      ...state,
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
      failure: 'preparation',
    });
  }

  const isMultiInput = !(initialInput instanceof Uint8Array);
  const totalInitialBytes = isMultiInput
    ? Object.values(initialInput).reduce((sum, bytes) => sum + bytes.byteLength, 0)
    : initialInput.byteLength;

  if (options.gzipDecompressArtifact) {
    if (isMultiInput) {
      return emit({
        phase: 'failed',
        summary: 'Opt-in gzip decompression is only supported for single-input recipes.',
        steps: traces,
        failure: 'config',
      });
    }
    if (steps[0].tool.ref.id === GZIP_DECOMPRESS_TOOL_ID) {
      return emit({
        phase: 'failed',
        summary: 'Cannot combine opt-in gzip decompression with a recipe starting with moonwater.gzip-decompress.',
        steps: traces,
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
  const runStart = now();
  const deadline = runStart + timeoutMs;

  try {
    throwIfAborted(options.signal);
    assertAssetBudget({
      inputBytes: totalInitialBytes,
      moduleBytes: declaredModuleBytes,
      expectedBytes: 0,
      adapterId: isMultiInput ? RECIPE_RUNNER_V2_ABI : RECIPE_RUNNER_ABI,
    });

    emit({
      phase: 'preparing',
      summary: `Preparing ${uniqueArtifacts.size} verified WASM ${uniqueArtifacts.size === 1 ? 'module' : 'modules'}.`,
      steps: traces,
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
    assertAssetBudget({
      inputBytes: totalInitialBytes,
      moduleBytes: actualModuleBytes,
      expectedBytes: 0,
      adapterId: isMultiInput ? RECIPE_RUNNER_V2_ABI : RECIPE_RUNNER_ABI,
    });

    let rootInputBytes: Uint8Array | undefined;
    const namedInputBytes = new Map<string, Uint8Array>();

    if (isMultiInput) {
      const digests: Record<string, StreamDigest> = {};
      for (const portName of Object.keys(initialInput).sort()) {
        const bytes = initialInput[portName];
        const sha = await sha256Hex(bytes);
        throwIfAborted(options.signal);
        digests[portName] = { bytes: bytes.byteLength, sha256: sha };
        namedInputBytes.set(portName, bytes);
      }
      inputDigests = digests;
    } else {
      inputSha256 = await sha256Hex(initialInput);
      throwIfAborted(options.signal);
      inputDigests = { input: { bytes: initialInput.byteLength, sha256: inputSha256 } };
      let currentBytes = initialInput;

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
          inputBytes: totalInitialBytes,
          inputSha256,
          inputDigests,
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

        const decompressStart = now();
        const decompressResult = await options.executeStep({
          step: decompressStep,
          moduleBytes: gzipModuleBytes,
          inputBytes: currentBytes,
          config: {},
          timeoutMs: remainingMs,
          signal: options.signal,
        });
        const decompressElapsedMs = Math.max(0, now() - decompressStart);
        throwIfAborted(options.signal);

        const decompressedSha256 = await sha256Hex(decompressResult.outputBytes);
        throwIfAborted(options.signal);

        decompression = {
          artifactId: gzipArtifact.id,
          artifactSha256: gzipArtifact.asset.sha256,
          inputBytes: currentBytes.byteLength,
          outputBytes: decompressResult.outputBytes.byteLength,
          elapsedMs: decompressElapsedMs,
          decompressedSha256,
        };
        currentBytes = decompressResult.outputBytes;
        decompressing = false;
      }

      rootInputBytes = currentBytes;
      namedInputBytes.set('input', currentBytes);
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
    const outputsByStepId = new Map<string, Uint8Array>();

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

      let stepInputBytes: Uint8Array = new Uint8Array(0);
      let stepInputPorts: Record<string, Uint8Array> | undefined;
      let stepTotalInputBytes = 0;

      if (isMultiPortStep) {
        stepInputPorts = {};
        for (const ext of extInputs) {
          const bytes = namedInputBytes.get(ext.name);
          if (!bytes) {
            activeStepIndex = index;
            activeStepStart = undefined;
            throw new WorkbenchError(
              'preparation',
              `Missing recipe input "${ext.name}" for step "${step.stepId}" port "${ext.toPort}".`,
            );
          }
          stepInputPorts[ext.toPort] = bytes;
          stepTotalInputBytes += bytes.byteLength;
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
          stepInputPorts[edge.toPort] = upstream;
          stepTotalInputBytes += upstream.byteLength;
        }
      } else {
        let resolved: Uint8Array | undefined;
        if (extInputs.length > 0) {
          resolved = namedInputBytes.get(extInputs[0].name);
        } else if (inEdges.length > 0) {
          resolved = outputsByStepId.get(inEdges[0].fromStep);
        } else {
          resolved = rootInputBytes;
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
        stepInputBytes = resolved;
        stepTotalInputBytes = resolved.byteLength;
      }

      const configBytes = new TextEncoder().encode(canonicalJson(step.config));
      activeStepIndex = index;
      activeStepStart = undefined;
      assertAssetBudget({
        inputBytes: stepTotalInputBytes,
        moduleBytes: actualModuleBytes,
        expectedBytes: 0,
        configBytes: configBytes.byteLength,
        adapterId: step.artifact.interface,
      });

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
        activeStepIndex: index,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests,
      });

      const stepStart = now();
      activeStepStart = stepStart;
      const result = await options.executeStep({
        step,
        moduleBytes,
        inputBytes: stepInputBytes,
        inputPorts: stepInputPorts,
        config: step.config,
        timeoutMs: remainingMs,
        signal: options.signal,
      });
      const stepElapsedMs = Math.max(0, now() - stepStart);
      activeStepStart = undefined;
      throwIfAborted(options.signal);

      const outputSha256 = await sha256Hex(result.outputBytes);
      const preview = previewOutput(result.outputBytes, previewBudget);

      traces[index] = {
        ...traces[index],
        status: 'ok',
        elapsedMs: stepElapsedMs,
        inputBytes: stepTotalInputBytes,
        outputBytes: result.outputBytes.byteLength,
        outputSha256,
        preview: preview.text,
        previewTruncated: preview.truncated,
        warnings: [...result.warnings],
      };

      outputsByStepId.set(step.stepId, result.outputBytes);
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
        activeStepIndex: index,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests,
      });
    }

    const totalElapsedMs = Math.max(0, now() - runStart);
    if (sinkSteps.length <= 1) {
      const finalStep = sinkSteps[0] ?? steps[steps.length - 1];
      const finalTrace = traces[finalStep.index] ?? traces[traces.length - 1];
      const finalOutputBytes = outputsByStepId.get(finalStep.stepId);
      return emit({
        phase: 'completed',
        summary: `Completed ${steps.length} ${steps.length === 1 ? 'step' : 'steps'} in ${formatDurationMs(totalElapsedMs)}.`,
        steps: traces,
        decompression,
        totalElapsedMs,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests,
        finalOutputBytes,
        finalOutputSha256: finalTrace?.outputSha256,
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
      const sinkBytes = outputsByStepId.get(sink.stepId);
      if (!sinkBytes) {
        throw new WorkbenchError('preparation', `Missing output bytes for fan-out sink "${sink.stepId}".`);
      }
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
    return emit({
      phase: 'completed',
      summary: `Completed ${steps.length} steps (${sinkSteps.length} fan-out sinks) in ${formatDurationMs(totalElapsedMs)}.`,
      steps: traces,
      decompression,
      totalElapsedMs,
      inputBytes: totalInitialBytes,
      inputSha256,
      inputDigests,
      finalOutputBytes,
      finalOutputSha256,
      finalPreview: finalPreview.text,
      finalPreviewTruncated: finalPreview.truncated,
    });
  } catch (error) {
    const totalElapsedMs = Math.max(0, now() - runStart);
    const failedStepElapsedMs = activeStepStart !== undefined ? Math.max(0, now() - activeStepStart) : undefined;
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
        totalElapsedMs,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests,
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
        totalElapsedMs,
        inputBytes: totalInitialBytes,
        inputSha256,
        inputDigests,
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
      totalElapsedMs,
      inputBytes: totalInitialBytes,
      inputSha256,
      inputDigests,
      failure,
      failedStepId,
    });
  }
}

export function createAdapterStepExecutor(): RecipeStepExecutor {
  return async ({ step, moduleBytes, inputBytes, inputPorts, config, timeoutMs, signal }) => {
    throwIfAborted(signal);
    if (timeoutMs <= 0) throw new RecipeTimeoutError();
    const isV2 = step.artifact.interface === RECIPE_RUNNER_V2_ABI || inputPorts !== undefined;
    if (isV2) {
      const adapter = new MoonwaterAbiV2Adapter();
      try {
        await adapter.prepare(toArrayBuffer(moduleBytes));
        throwIfAborted(signal);
        const portBuffers: Record<string, ArrayBuffer> = {};
        for (const [portName, bytes] of Object.entries(inputPorts ?? {})) {
          portBuffers[portName] = toArrayBuffer(bytes);
        }
        const result = await adapter.executeMulti(portBuffers, config);
        throwIfAborted(signal);
        return {
          outputBytes: new Uint8Array(result.outputBytes),
          warnings: result.warnings,
        };
      } finally {
        adapter.dispose();
      }
    }
    const adapter = new MoonwaterAbiV1Adapter();
    try {
      await adapter.prepare(toArrayBuffer(moduleBytes));
      throwIfAborted(signal);
      const result = await adapter.execute(toArrayBuffer(inputBytes), config);
      throwIfAborted(signal);
      return {
        outputBytes: new Uint8Array(result.outputBytes),
        warnings: result.warnings,
      };
    } finally {
      adapter.dispose();
    }
  };
}

export function formatByteCount(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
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

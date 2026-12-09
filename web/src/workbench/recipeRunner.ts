import { configErrors } from '../catalog/config.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import { findTool, refKey } from '../catalog/model.ts';
import type { Artifact, Asset, Catalog, Recipe, Ref, ToolVersion } from '../catalog/types.ts';
import { MoonwaterAbiV1Adapter } from './adapter.ts';
import { previewOutput } from './compare.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import { GZIP_DECOMPRESS_TOOL_ID, type GzipDecompressionSummary } from './gzipBoundary.ts';
import { assertAssetBudget } from './limits.ts';
import { capTimeout, sitePolicy } from './policy.ts';

export const RECIPE_RUNNER_ABI = 'moonwater-abi-v1';
export const RECIPE_RUNNER_TARGET = 'wasm32-browser';

export class RecipeTimeoutError extends Error {
  constructor(message = 'Timed out. The execution worker was terminated.') {
    super(message);
    this.name = 'RecipeTimeoutError';
  }
}

export type ResolvedRecipeStep = {
  index: number;
  stepId: string;
  tool: ToolVersion;
  artifact: Artifact;
  config: Record<string, unknown>;
  incomingEdge?: { fromStep: string; fromPort: string; toPort: string };
  outgoingEdge?: { fromPort: string; toStep: string; toPort: string };
};

export type RecipePlanResult =
  | { ok: true; steps: ResolvedRecipeStep[] }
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
  gzipDecompressArtifact?: Artifact;
  timeoutMs?: number;
  previewBudgetBytes?: number;
  signal?: AbortSignal;
  now?: () => number;
  onUpdate?: (state: RecipeRunState) => void;
};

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
  for (const step of recipe.steps) {
    if (stepById.has(step.id)) {
      return { ok: false, reason: `Recipe contains duplicate step id "${step.id}".` };
    }
    stepById.set(step.id, step);
  }

  const outgoing = new Map<string, Recipe['edges'][number]>();
  const incoming = new Map<string, Recipe['edges'][number]>();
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
    if (outgoing.has(edge.fromStep)) {
      return {
        ok: false,
        reason: `Step "${edge.fromStep}" branches to multiple downstream steps. The browser runner only supports linear pipelines.`,
      };
    }
    if (incoming.has(edge.toStep)) {
      return {
        ok: false,
        reason: `Step "${edge.toStep}" receives multiple upstream inputs. The browser runner only supports linear pipelines.`,
      };
    }
    outgoing.set(edge.fromStep, edge);
    incoming.set(edge.toStep, edge);
  }

  const entrySteps = recipe.steps.filter((step) => !incoming.has(step.id));
  if (entrySteps.length === 0) {
    return { ok: false, reason: 'Recipe contains a cycle and has no entry step.' };
  }
  if (entrySteps.length > 1) {
    const names = entrySteps.map((step) => step.id).join(', ');
    return {
      ok: false,
      reason: `Recipe has multiple disconnected entry steps (${names}). The browser runner only supports a single linear pipeline.`,
    };
  }

  const orderedRaw: Recipe['steps'][number][] = [];
  const visited = new Set<string>();
  let cursor: Recipe['steps'][number] | undefined = entrySteps[0];
  while (cursor) {
    if (visited.has(cursor.id)) {
      return { ok: false, reason: `Recipe contains a cycle involving step "${cursor.id}".` };
    }
    visited.add(cursor.id);
    orderedRaw.push(cursor);
    const edge = outgoing.get(cursor.id);
    cursor = edge ? stepById.get(edge.toStep) : undefined;
  }

  if (orderedRaw.length !== recipe.steps.length) {
    return { ok: false, reason: 'Recipe steps do not form a single connected linear pipeline.' };
  }

  const resolvedSteps: ResolvedRecipeStep[] = [];
  const toolByStepId = new Map<string, ToolVersion>();

  for (const [index, step] of orderedRaw.entries()) {
    const tool = findTool(catalog, step.tool.id, step.tool.version);
    if (!tool) {
      return {
        ok: false,
        reason: `Step "${step.id}" references ${refKey(step.tool)}, which is not present in this catalog snapshot.`,
      };
    }
    toolByStepId.set(step.id, tool);

    const matchingArtifacts = catalog.snapshot.artifacts.filter(
      (artifact) =>
        tool.artifactIds.includes(artifact.id)
        && refKey(artifact.subject) === refKey(tool.ref)
        && artifact.interface === RECIPE_RUNNER_ABI
        && artifact.demoAdapterId === RECIPE_RUNNER_ABI
        && artifact.target === RECIPE_RUNNER_TARGET
        && artifact.asset.redistribution === 'allowed',
    );
    if (matchingArtifacts.length === 0) {
      return {
        ok: false,
        reason: `Step "${step.id}" (${refKey(tool.ref)}) has no redistributable ${RECIPE_RUNNER_ABI} browser WASM artifact in this catalog.`,
      };
    }
    if (matchingArtifacts.length > 1) {
      return {
        ok: false,
        reason: `Step "${step.id}" (${refKey(tool.ref)}) has multiple matching ${RECIPE_RUNNER_ABI} browser WASM artifacts and cannot be resolved unambiguously.`,
      };
    }

    const config = { ...tool.resolvedDefaults, ...step.config };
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

    const inEdge = incoming.get(step.id);
    const outEdge = outgoing.get(step.id);
    resolvedSteps.push({
      index,
      stepId: step.id,
      tool,
      artifact: matchingArtifacts[0],
      config,
      incomingEdge: inEdge
        ? { fromStep: inEdge.fromStep, fromPort: inEdge.fromPort, toPort: inEdge.toPort }
        : undefined,
      outgoingEdge: outEdge
        ? { fromPort: outEdge.fromPort, toStep: outEdge.toStep, toPort: outEdge.toPort }
        : undefined,
    });
  }

  for (const edge of recipe.edges) {
    const fromTool = toolByStepId.get(edge.fromStep);
    const toTool = toolByStepId.get(edge.toStep);
    const fromPort = fromTool?.outputs.find((port) => port.name === edge.fromPort);
    const toPort = toTool?.inputs.find((port) => port.name === edge.toPort);
    if (!fromPort || !toPort) {
      return {
        ok: false,
        reason: `Connection ${edge.fromStep}.${edge.fromPort} -> ${edge.toStep}.${edge.toPort} does not match declared tool ports.`,
      };
    }
    const compatiblePort =
      fromPort.type.id === toPort.type.id
      && fromPort.type.version === toPort.type.version
      && fromPort.semanticContractRef === toPort.semanticContractRef;
    if (!compatiblePort) {
      return {
        ok: false,
        reason: `Connection ${edge.fromStep}.${edge.fromPort} -> ${edge.toStep}.${edge.toPort} has mismatched port type or semantic contract.`,
      };
    }
  }

  return { ok: true, steps: resolvedSteps };
}

export function recipeInputPresets(
  catalog: Catalog,
  steps: readonly ResolvedRecipeStep[],
): RecipeInputPreset[] {
  const firstStep = steps[0];
  if (!firstStep) return [];
  const firstStepFormat = typeof firstStep.config.format === 'string' ? firstStep.config.format : undefined;
  const presets = catalog.snapshot.examples
    .filter(
      (example): example is typeof example & { input: Asset } =>
        refKey(example.subject) === refKey(firstStep.tool.ref)
        && example.input !== undefined
        && example.input.redistribution === 'allowed',
    )
    .map((example): RecipeInputPreset => {
      const exampleFormat = typeof example.config.format === 'string' ? example.config.format : undefined;
      return {
        exampleId: example.id,
        label: example.label,
        asset: example.input,
        matchesFirstStepFormat: firstStepFormat ? exampleFormat === firstStepFormat : true,
        exampleFormat,
        hasExpectedOutput: Boolean(example.expected),
      };
    });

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
    summary: 'Ready. Load a sample fixture, paste input, or upload a local file to run.',
    steps: createInitialStepTraces(steps),
  };
}

export async function runRecipePipeline(
  steps: readonly ResolvedRecipeStep[],
  initialInput: Uint8Array,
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

  if (options.gzipDecompressArtifact && steps[0].tool.ref.id === GZIP_DECOMPRESS_TOOL_ID) {
    return emit({
      phase: 'failed',
      summary: 'Cannot combine opt-in gzip decompression with a recipe starting with moonwater.gzip-decompress.',
      steps: traces,
      failure: 'config',
    });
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
  const runStart = now();
  const deadline = runStart + timeoutMs;

  try {
    throwIfAborted(options.signal);
    assertAssetBudget({
      inputBytes: initialInput.byteLength,
      moduleBytes: declaredModuleBytes,
      expectedBytes: 0,
      adapterId: RECIPE_RUNNER_ABI,
    });

    emit({
      phase: 'preparing',
      summary: `Preparing ${uniqueArtifacts.size} verified WASM ${uniqueArtifacts.size === 1 ? 'module' : 'modules'}.`,
      steps: traces,
      inputBytes: initialInput.byteLength,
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
      inputBytes: initialInput.byteLength,
      moduleBytes: actualModuleBytes,
      expectedBytes: 0,
      adapterId: RECIPE_RUNNER_ABI,
    });

    inputSha256 = await sha256Hex(initialInput);
    throwIfAborted(options.signal);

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
        inputBytes: initialInput.byteLength,
        inputSha256,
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

      const configBytes = new TextEncoder().encode(canonicalJson(step.config));
      activeStepIndex = index;
      activeStepStart = undefined;
      assertAssetBudget({
        inputBytes: currentBytes.byteLength,
        moduleBytes: actualModuleBytes,
        expectedBytes: 0,
        configBytes: configBytes.byteLength,
        adapterId: RECIPE_RUNNER_ABI,
      });

      traces[index] = {
        ...traces[index],
        status: 'running',
        inputBytes: currentBytes.byteLength,
      };
      emit({
        phase: 'running',
        summary: `Running step ${index + 1} of ${steps.length}: ${step.stepId} (${step.tool.name}).`,
        steps: traces,
        decompression,
        activeStepIndex: index,
        inputBytes: initialInput.byteLength,
        inputSha256,
      });

      const stepStart = now();
      activeStepStart = stepStart;
      const result = await options.executeStep({
        step,
        moduleBytes,
        inputBytes: currentBytes,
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
        inputBytes: currentBytes.byteLength,
        outputBytes: result.outputBytes.byteLength,
        outputSha256,
        preview: preview.text,
        previewTruncated: preview.truncated,
        warnings: [...result.warnings],
      };

      currentBytes = result.outputBytes;
      emit({
        phase: 'running',
        summary: `Completed step ${index + 1} of ${steps.length}: ${step.stepId}.`,
        steps: traces,
        decompression,
        activeStepIndex: index,
        inputBytes: initialInput.byteLength,
        inputSha256,
      });
    }

    const totalElapsedMs = Math.max(0, now() - runStart);
    const lastTrace = traces[traces.length - 1];
    return emit({
      phase: 'completed',
      summary: `Completed ${steps.length} ${steps.length === 1 ? 'step' : 'steps'} in ${formatDurationMs(totalElapsedMs)}.`,
      steps: traces,
      decompression,
      totalElapsedMs,
      inputBytes: initialInput.byteLength,
      inputSha256,
      finalOutputBytes: currentBytes,
      finalOutputSha256: lastTrace?.outputSha256,
      finalPreview: lastTrace?.preview ?? '',
      finalPreviewTruncated: lastTrace?.previewTruncated ?? false,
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
        inputBytes: initialInput.byteLength,
        inputSha256,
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
        inputBytes: initialInput.byteLength,
        inputSha256,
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
      inputBytes: initialInput.byteLength,
      inputSha256,
      failure,
      failedStepId,
    });
  }
}

export function createAdapterStepExecutor(): RecipeStepExecutor {
  return async ({ moduleBytes, inputBytes, config, timeoutMs, signal }) => {
    throwIfAborted(signal);
    if (timeoutMs <= 0) throw new RecipeTimeoutError();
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

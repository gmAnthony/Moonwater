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
  inspectMoonwaterModule,
  runMoonwaterTool,
  type MoonwaterModuleInput,
  type StreamExecutionMeta,
  type StreamInputSource,
} from './abi.js';
import { canonicalJson } from './canonical.js';
import {
  MAX_STREAM_CHUNK_BYTES,
  STREAM_INLINE_OUTPUT_LIMIT_BYTES,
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
  onProgress?: (event: RecipeProgressEvent) => void;
};

export type RunMoonwaterRecipeResult = {
  recipe: { id: string; version: string; sha256: string };
  topology: RecipeTopology;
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

async function compileCachedModule(
  raw: MoonwaterModuleInput,
): Promise<WebAssembly.Module> {
  if (raw instanceof WebAssembly.Module) {
    await inspectMoonwaterModule(raw);
    return raw;
  }
  const copy = new Uint8Array(raw.byteLength);
  copy.set(raw instanceof Uint8Array ? raw : new Uint8Array(raw));
  const compiled = await WebAssembly.compile(copy);
  await inspectMoonwaterModule(compiled);
  return compiled;
}

/**
 * Execute a Moonwater recipe DAG in browser or Node 22+.
 *
 * Passes `Blob` outputs zero-copy between streaming steps, assembles canonical
 * ADR-0009 multi-sink JSON bundles, and emits an ADR-0008 recipe receipt.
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
  const effectiveChunkBytes = options.chunkBytes ?? profile.chunkBytes;
  const inlineOutputLimitBytes =
    options.inlineOutputLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.inlineOutputLimitBytes))
      : STREAM_INLINE_OUTPUT_LIMIT_BYTES;
  const previewLimitBytes =
    options.previewLimitBytes !== undefined
      ? Math.max(0, Math.floor(options.previewLimitBytes))
      : DEFAULT_PREVIEW_LIMIT_BYTES;

  // Cache compiled zero-import WebAssembly.Module per tool@version.
  const moduleCache = new Map<string, WebAssembly.Module>();
  async function getModule(tool: RecipeToolRef): Promise<WebAssembly.Module> {
    const key = `${tool.id}@${tool.version}`;
    const existing = moduleCache.get(key);
    if (existing) return existing;
    const raw = await options.resolveModule(tool.id, tool.version);
    const compiled = await compileCachedModule(raw);
    moduleCache.set(key, compiled);
    return compiled;
  }

  const consumerRemaining = new Map<string, number>();
  for (const step of plan.orderedSteps) {
    consumerRemaining.set(step.spec.id, step.outCount);
  }

  type StepBuffer = {
    blob: Blob;
    bytes?: Uint8Array<ArrayBuffer>;
    textPreview?: string;
    digest: ReceiptDigest;
  };

  const outputsByStepId = new Map<string, StepBuffer>();
  const externalInputDigests = new Map<string, ReceiptDigest>();
  const stepResults: RecipeStepResult[] = [];
  const totalSteps = plan.orderedSteps.length;

  for (const [stepIndex, planned] of plan.orderedSteps.entries()) {
    const { spec, inEdges, extInputs } = planned;
    const compiledModule = await getModule(spec.tool);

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
      const rootSource = options.inputs.input;
      toolResult = await runMoonwaterTool({
        module: compiledModule,
        tool: spec.tool,
        input: rootSource,
        config: spec.config ?? {},
        meta: options.meta,
        chunkBytes: options.chunkBytes,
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
        // Pass Blob zero-copy between streaming steps (runMoonwaterTool only materializes if non-streaming).
        stepInputs[edge.toPort] = upstream.blob;
      }

      toolResult = await runMoonwaterTool({
        module: compiledModule,
        tool: spec.tool,
        inputs: stepInputs,
        config: spec.config ?? {},
        meta: options.meta,
        chunkBytes: options.chunkBytes,
        inlineOutputLimitBytes,
        previewLimitBytes,
        onProgress: progressHandler,
      });

      // Reuse incrementally hashed external input digests from streaming/tool execution (zero extra pass!).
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

    stepResults.push({
      stepId: spec.id,
      tool: spec.tool,
      streamed: toolResult.streamed,
      ...(toolResult.chunkBytes !== undefined ? { chunkBytes: toolResult.chunkBytes } : {}),
      outputDigest: toolResult.outputDigest,
    });

    // Release intermediate buffers once all downstream consumers have completed.
    for (const edge of inEdges) {
      const remaining = (consumerRemaining.get(edge.fromStep) ?? 1) - 1;
      if (remaining <= 0) {
        outputsByStepId.delete(edge.fromStep);
      } else {
        consumerRemaining.set(edge.fromStep, remaining);
      }
    }
  }

  // Ensure every required external input has an exact ADR-0008 digest.
  const normalizedInputDigests: Record<string, ReceiptDigest> = {};
  for (const name of [...plan.requiredInputNames].sort()) {
    const existing = externalInputDigests.get(name);
    if (existing) {
      normalizedInputDigests[name] = existing;
    } else {
      normalizedInputDigests[name] = await hashSourceIncrementally(
        options.inputs[name],
        effectiveChunkBytes,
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

import { configErrors } from '../catalog/config.ts';
import { findTool, refKey } from '../catalog/model.ts';
import type { Catalog, Recipe, RecipeInputBinding, ToolVersion } from '../catalog/types.ts';
import { RECIPE_RUNNER_ABI, RECIPE_RUNNER_TARGET, RECIPE_RUNNER_V2_ABI } from '../workbench/recipeRunner.ts';
import {
  checkInputToStepPortCompatibility,
  checkStepToStepPortCompatibility,
  formatDescriptor,
  inferFormatsForPort,
} from './formats.ts';
import type {
  ComposerEdge,
  ComposerEdgeStatus,
  ComposerGraph,
  ComposerInputNode,
  ComposerIssue,
  ComposerMetadata,
  ComposerStepNode,
  ComposerValidationResult,
  FormatId,
} from './types.ts';

export const INPUT_NODE_WIDTH = 220;
export const INPUT_NODE_HEIGHT = 108;
export const STEP_NODE_WIDTH = 272;
export const STEP_HEADER_HEIGHT = 64;
export const PORT_ROW_HEIGHT = 30;
export const STEP_FOOTER_PADDING = 14;

const CATALOG_ID_RE = /^[a-z0-9][a-z0-9.-]{0,80}$/;
const CATALOG_VERSION_RE = /^[A-Za-z0-9][A-Za-z0-9.+-]{0,40}$/;
const IDENTIFIER_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

export function stepNodeHeight(tool: ToolVersion | undefined): number {
  const rows = Math.max(tool?.inputs.length ?? 1, tool?.outputs.length ?? 1, 1);
  return STEP_HEADER_HEIGHT + 12 + rows * PORT_ROW_HEIGHT + STEP_FOOTER_PADDING;
}

export function inputOutputAnchor(node: ComposerInputNode): { x: number; y: number } {
  return { x: node.x + INPUT_NODE_WIDTH, y: node.y + INPUT_NODE_HEIGHT / 2 };
}

export function stepInputAnchor(
  node: ComposerStepNode,
  tool: ToolVersion | undefined,
  portName: string,
): { x: number; y: number } {
  const index = Math.max(0, tool?.inputs.findIndex((p) => p.name === portName) ?? 0);
  return {
    x: node.x,
    y: node.y + STEP_HEADER_HEIGHT + 12 + index * PORT_ROW_HEIGHT + PORT_ROW_HEIGHT / 2,
  };
}

export function stepOutputAnchor(
  node: ComposerStepNode,
  tool: ToolVersion | undefined,
  portName: string,
): { x: number; y: number } {
  const index = Math.max(0, tool?.outputs.findIndex((p) => p.name === portName) ?? 0);
  return {
    x: node.x + STEP_NODE_WIDTH,
    y: node.y + STEP_HEADER_HEIGHT + 12 + index * PORT_ROW_HEIGHT + PORT_ROW_HEIGHT / 2,
  };
}

export function makeInputEdgeId(fromInputId: string, toStepId: string, toPort: string): string {
  return `in:${fromInputId}->${toStepId}.${toPort}`;
}

export function makeStepEdgeId(
  fromStepId: string,
  fromPort: string,
  toStepId: string,
  toPort: string,
): string {
  return `step:${fromStepId}.${fromPort}->${toStepId}.${toPort}`;
}

export function createEmptyGraph(meta?: Partial<ComposerMetadata>): ComposerGraph {
  return {
    meta: {
      id: meta?.id ?? 'moonwater.custom-recipe',
      version: meta?.version ?? '0.1.0',
      name: meta?.name ?? 'Untitled custom recipe',
      summary:
        meta?.summary
        ?? 'Custom offline Moonwater recipe composed visually in the browser. Composition compatibility is structural/contract-level, not scientific validation.',
    },
    inputs: [],
    steps: [],
    edges: [],
  };
}

/**
 * Convert any curated or imported Moonwater `Recipe` into an editable
 * `ComposerGraph` with deterministic left-to-right layered coordinates.
 */
export function graphFromRecipe(catalog: Catalog, recipe: Recipe): ComposerGraph {
  const steps: ComposerStepNode[] = recipe.steps.map((step) => {
    const tool = findTool(catalog, step.tool.id, step.tool.version);
    const resolvedConfig = tool ? { ...tool.resolvedDefaults, ...step.config } : { ...step.config };
    return {
      kind: 'step',
      id: step.id,
      toolRef: { id: step.tool.id, version: step.tool.version },
      config: resolvedConfig,
      x: 0,
      y: 0,
    };
  });

  const stepMap = new Map(steps.map((s) => [s.id, s]));
  const stepEdges: ComposerEdge[] = recipe.edges.map((edge) => ({
    id: makeStepEdgeId(edge.fromStep, edge.fromPort, edge.toStep, edge.toPort),
    kind: 'step',
    fromStepId: edge.fromStep,
    fromPort: edge.fromPort,
    toStepId: edge.toStep,
    toPort: edge.toPort,
  }));

  const inputs: ComposerInputNode[] = [];
  const inputEdges: ComposerEdge[] = [];

  if (recipe.inputs && recipe.inputs.length > 0) {
    const inputByName = new Map<string, ComposerInputNode>();
    const targetsByName = new Map<string, string[]>();
    for (const binding of recipe.inputs) {
      const targetStep = stepMap.get(binding.toStep);
      const targetTool = targetStep
        ? findTool(catalog, targetStep.toolRef.id, targetStep.toolRef.version)
        : undefined;
      const targetPort = targetTool?.inputs.find((p) => p.name === binding.toPort);
      const formats = targetPort
        ? inferFormatsForPort(targetPort, targetStep?.config)
        : (['raw-bytes'] as FormatId[]);

      const existingNode = inputByName.get(binding.name);
      if (!existingNode) {
        const node: ComposerInputNode = {
          kind: 'input',
          id: binding.name,
          description: targetPort
            ? `${targetTool?.name ?? binding.toStep} (${binding.toPort})`
            : `External input for ${binding.toStep}.${binding.toPort}`,
          formats,
          x: 0,
          y: 0,
        };
        inputByName.set(binding.name, node);
        targetsByName.set(binding.name, [`${binding.toStep}.${binding.toPort}`]);
        inputs.push(node);
      } else {
        const targets = targetsByName.get(binding.name) ?? [];
        targets.push(`${binding.toStep}.${binding.toPort}`);
        targetsByName.set(binding.name, targets);
        existingNode.description = `Shared input → ${targets.join(', ')}`;
      }
      inputEdges.push({
        id: makeInputEdgeId(binding.name, binding.toStep, binding.toPort),
        kind: 'input',
        fromInputId: binding.name,
        toStepId: binding.toStep,
        toPort: binding.toPort,
      });
    }
  } else if (steps.length > 0) {
    // Legacy single-input recipe (omits `inputs`): locate root step (`in-degree === 0`).
    const incomingSteps = new Set(recipe.edges.map((e) => e.toStep));
    const rootStep = steps.find((s) => !incomingSteps.has(s.id)) ?? steps[0];
    const rootTool = findTool(catalog, rootStep.toolRef.id, rootStep.toolRef.version);
    const rootPort = rootTool?.inputs[0];
    const formats = rootPort
      ? inferFormatsForPort(rootPort, rootStep.config)
      : (['raw-bytes'] as FormatId[]);
    const portName = rootPort?.name ?? 'input';
    inputs.push({
      kind: 'input',
      id: 'input',
      description: rootPort
        ? `Primary recipe input (${rootTool?.name ?? rootStep.id}.${portName})`
        : 'Primary recipe input',
      formats,
      x: 0,
      y: 0,
    });
    inputEdges.push({
      id: makeInputEdgeId('input', rootStep.id, portName),
      kind: 'input',
      fromInputId: 'input',
      toStepId: rootStep.id,
      toPort: portName,
    });
  }

  return autoLayout(
    {
      meta: {
        id: recipe.ref.id,
        version: recipe.ref.version,
        name: recipe.name,
        summary: recipe.summary,
      },
      inputs,
      steps,
      edges: [...inputEdges, ...stepEdges],
    },
    catalog,
  );
}

/**
 * Deterministic topological left-to-right layered layout (by DAG depth).
 * Guarantees zero overlapping nodes and minimizes edge crossings via barycenter ordering.
 */
export function autoLayout(graph: ComposerGraph, catalog?: Catalog): ComposerGraph {
  const MARGIN_X = 36;
  const MARGIN_Y = 36;
  const COL_GAP = 104;
  const ROW_GAP = 36;

  const stepIndex = new Map(graph.steps.map((s, idx) => [s.id, idx]));
  const inDegree = new Map<string, number>();
  const outgoing = new Map<string, string[]>();
  const incomingSteps = new Map<string, string[]>();
  for (const step of graph.steps) {
    inDegree.set(step.id, 0);
    outgoing.set(step.id, []);
    incomingSteps.set(step.id, []);
  }

  for (const edge of graph.edges) {
    if (edge.kind !== 'step') continue;
    if (!stepIndex.has(edge.fromStepId) || !stepIndex.has(edge.toStepId)) continue;
    if (edge.fromStepId === edge.toStepId) continue;
    outgoing.get(edge.fromStepId)!.push(edge.toStepId);
    incomingSteps.get(edge.toStepId)!.push(edge.fromStepId);
    inDegree.set(edge.toStepId, (inDegree.get(edge.toStepId) ?? 0) + 1);
  }

  // Kahn topological pass to compute longest-path depth (1-based; column 0 is Input Ports).
  const depth = new Map<string, number>();
  const remaining = new Map(inDegree);
  const ready: string[] = graph.steps
    .filter((s) => (remaining.get(s.id) ?? 0) === 0)
    .map((s) => s.id);

  const visited = new Set<string>();
  while (ready.length > 0) {
    ready.sort((a, b) => (stepIndex.get(a) ?? 0) - (stepIndex.get(b) ?? 0));
    const current = ready.shift()!;
    visited.add(current);
    const parents = incomingSteps.get(current) ?? [];
    const maxParentDepth = parents.reduce((max, p) => Math.max(max, depth.get(p) ?? 1), 0);
    depth.set(current, maxParentDepth + 1);

    for (const next of outgoing.get(current) ?? []) {
      const nextDeg = (remaining.get(next) ?? 0) - 1;
      remaining.set(next, nextDeg);
      if (nextDeg === 0) {
        ready.push(next);
      }
    }
  }

  // Place any cyclic / unvisited steps deterministically after the deepest acyclic layer.
  const maxAcyclicDepth = [...depth.values()].reduce((m, d) => Math.max(m, d), 0);
  let fallbackLayer = Math.max(1, maxAcyclicDepth + 1);
  for (const step of graph.steps) {
    if (!visited.has(step.id)) {
      depth.set(step.id, fallbackLayer);
      fallbackLayer += 1;
    }
  }

  // Group steps by column.
  const columns = new Map<number, ComposerStepNode[]>();
  for (const step of graph.steps) {
    const col = depth.get(step.id) ?? 1;
    const list = columns.get(col) ?? [];
    list.push(step);
    columns.set(col, list);
  }

  // Position Column 0 (Input Ports).
  const inputYById = new Map<string, number>();
  let currentInputY = MARGIN_Y;
  const laidOutInputs: ComposerInputNode[] = graph.inputs.map((input) => {
    const y = currentInputY;
    inputYById.set(input.id, y + INPUT_NODE_HEIGHT / 2);
    currentInputY += INPUT_NODE_HEIGHT + ROW_GAP;
    return { ...input, x: MARGIN_X, y };
  });

  // Track vertical centers for barycenter ordering of downstream columns.
  const centerYByStep = new Map<string, number>();
  const inputToStepParents = new Map<string, string[]>();
  for (const edge of graph.edges) {
    if (edge.kind === 'input') {
      const list = inputToStepParents.get(edge.toStepId) ?? [];
      list.push(edge.fromInputId);
      inputToStepParents.set(edge.toStepId, list);
    }
  }

  const colNumbers = [...columns.keys()].sort((a, b) => a - b);
  const stepPositions = new Map<string, { x: number; y: number }>();
  const baseStepX = graph.inputs.length > 0 ? MARGIN_X + INPUT_NODE_WIDTH + COL_GAP : MARGIN_X;

  for (const col of colNumbers) {
    const colSteps = [...(columns.get(col) ?? [])];
    colSteps.sort((a, b) => {
      const bary = (stepId: string): number => {
        const ys: number[] = [];
        for (const p of incomingSteps.get(stepId) ?? []) {
          const py = centerYByStep.get(p);
          if (py !== undefined) ys.push(py);
        }
        for (const inp of inputToStepParents.get(stepId) ?? []) {
          const iy = inputYById.get(inp);
          if (iy !== undefined) ys.push(iy);
        }
        if (ys.length === 0) return Number.POSITIVE_INFINITY;
        return ys.reduce((sum, v) => sum + v, 0) / ys.length;
      };
      const diff = bary(a.id) - bary(b.id);
      if (Number.isFinite(diff) && Math.abs(diff) > 0.5) return diff;
      return (stepIndex.get(a.id) ?? 0) - (stepIndex.get(b.id) ?? 0);
    });

    const x = baseStepX + (col - 1) * (STEP_NODE_WIDTH + COL_GAP);
    let y = MARGIN_Y;
    for (const step of colSteps) {
      const tool = catalog ? findTool(catalog, step.toolRef.id, step.toolRef.version) : undefined;
      const h = stepNodeHeight(tool);
      stepPositions.set(step.id, { x, y });
      centerYByStep.set(step.id, y + h / 2);
      y += h + ROW_GAP;
    }
  }

  const laidOutSteps: ComposerStepNode[] = graph.steps.map((step) => {
    const pos = stepPositions.get(step.id) ?? { x: baseStepX, y: MARGIN_Y };
    return { ...step, x: pos.x, y: pos.y };
  });

  return {
    ...graph,
    inputs: laidOutInputs,
    steps: laidOutSteps,
  };
}

/**
 * Live structural, semantic-contract, schema, and DAG acyclicity validator.
 */
export function validateComposerGraph(
  catalog: Catalog,
  graph: ComposerGraph,
): ComposerValidationResult {
  const issues: ComposerIssue[] = [];
  const edgeStatusById: Record<string, ComposerEdgeStatus> = {};

  // 1. Recipe metadata checks.
  if (!CATALOG_ID_RE.test(graph.meta.id)) {
    issues.push({
      code: 'invalid-metadata',
      severity: 'error',
      message: `Recipe ID "${graph.meta.id}" must be a lowercase catalog ID (e.g. moonwater.my-recipe).`,
      hint: 'Use lowercase letters, digits, dots, and hyphens starting with a letter or digit.',
    });
  }
  if (!CATALOG_VERSION_RE.test(graph.meta.version)) {
    issues.push({
      code: 'invalid-metadata',
      severity: 'error',
      message: `Recipe version "${graph.meta.version}" is not a valid semantic version string.`,
      hint: 'Use a version like 0.1.0.',
    });
  }
  if (!graph.meta.name.trim()) {
    issues.push({
      code: 'invalid-metadata',
      severity: 'error',
      message: 'Recipe name must be non-empty.',
    });
  }

  if (graph.steps.length === 0) {
    issues.push({
      code: 'empty-graph',
      severity: 'error',
      message: 'Add at least one tool step to compose a recipe.',
      hint: `Pick a microtool from the toolbar palette or load one of the ${catalog.documents.recipes.length} curated templates.`,
    });
  }

  // 2. Input port node validation.
  const inputById = new Map<string, ComposerInputNode>();
  for (const input of graph.inputs) {
    if (!input.id || !IDENTIFIER_RE.test(input.id)) {
      issues.push({
        code: 'duplicate-id',
        severity: 'error',
        nodeId: input.id,
        message: `Input port ID "${input.id}" must start with a letter or digit and use only letters, digits, ".", "_", or "-".`,
      });
    } else if (inputById.has(input.id)) {
      issues.push({
        code: 'duplicate-id',
        severity: 'error',
        nodeId: input.id,
        message: `Duplicate external input port ID "${input.id}".`,
      });
    } else {
      inputById.set(input.id, input);
    }
  }

  // 3. Step node, tool pinning, config JSON & schema, and browser WASM checks.
  const stepById = new Map<string, ComposerStepNode>();
  const toolByStepId = new Map<string, ToolVersion>();
  const resolvedConfigByStepId = new Map<string, Record<string, unknown>>();
  let browserRunnable = graph.steps.length > 0;
  let browserRunnableReason: string | undefined;

  for (const step of graph.steps) {
    if (!step.id || !IDENTIFIER_RE.test(step.id)) {
      issues.push({
        code: 'duplicate-id',
        severity: 'error',
        nodeId: step.id,
        message: `Step ID "${step.id}" must start with a letter or digit and use only letters, digits, ".", "_", or "-".`,
      });
    } else if (stepById.has(step.id)) {
      issues.push({
        code: 'duplicate-id',
        severity: 'error',
        nodeId: step.id,
        message: `Duplicate step ID "${step.id}".`,
      });
    } else {
      stepById.set(step.id, step);
    }

    const tool = findTool(catalog, step.toolRef.id, step.toolRef.version);
    if (!tool) {
      issues.push({
        code: 'unknown-tool',
        severity: 'error',
        nodeId: step.id,
        message: `Step "${step.id}" references ${refKey(step.toolRef)}, which is not in the loaded catalog snapshot.`,
      });
      browserRunnable = false;
      browserRunnableReason ??= `Tool ${refKey(step.toolRef)} is missing from this catalog.`;
      continue;
    }
    toolByStepId.set(step.id, tool);

    let effectiveConfig: Record<string, unknown> = { ...tool.resolvedDefaults, ...step.config };
    if (step.configText !== undefined) {
      try {
        const parsed: unknown = JSON.parse(step.configText);
        if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
          issues.push({
            code: 'invalid-config-json',
            severity: 'error',
            nodeId: step.id,
            message: `Step "${step.id}" JSON configuration must be a JSON object.`,
            hint: 'Provide a JSON object such as {"format": "fasta"} or reset to defaults.',
          });
        } else {
          effectiveConfig = { ...tool.resolvedDefaults, ...(parsed as Record<string, unknown>) };
        }
      } catch (err) {
        const detail = err instanceof Error ? err.message : 'Syntax error';
        issues.push({
          code: 'invalid-config-json',
          severity: 'error',
          nodeId: step.id,
          message: `Step "${step.id}" has invalid config JSON: ${detail}`,
          hint: 'Fix the JSON syntax or switch back to the typed field controls.',
        });
      }
    }
    resolvedConfigByStepId.set(step.id, effectiveConfig);

    const schema = catalog.documents.configSchemas.find((s) => s.id === tool.configSchemaRef);
    if (schema) {
      const cfgErrors = configErrors(schema, effectiveConfig);
      for (const err of cfgErrors) {
        issues.push({
          code: 'invalid-config-schema',
          severity: 'error',
          nodeId: step.id,
          message: `Step "${step.id}" (${tool.name}) config error: ${err}`,
        });
      }
    }

    // Check browser WASM availability (non-blocking for structural compatibility,
    // tracked honestly for in-browser execution).
    const requiredAbi = tool.inputs.length > 1 ? RECIPE_RUNNER_V2_ABI : RECIPE_RUNNER_ABI;
    const wasmArtifacts = catalog.snapshot.artifacts.filter(
      (artifact) =>
        tool.artifactIds.includes(artifact.id)
        && refKey(artifact.subject) === refKey(tool.ref)
        && artifact.interface === requiredAbi
        && artifact.demoAdapterId === requiredAbi
        && artifact.target === RECIPE_RUNNER_TARGET
        && artifact.asset.redistribution === 'allowed',
    );
    if (wasmArtifacts.length !== 1) {
      browserRunnable = false;
      browserRunnableReason ??= `Step "${step.id}" (${refKey(tool.ref)}) has no single redistributable ${requiredAbi} browser WASM artifact.`;
      issues.push({
        code: 'missing-browser-wasm',
        severity: 'warning',
        nodeId: step.id,
        message: `Step "${step.id}" (${tool.name}) cannot run in browser WASM (missing ${requiredAbi} browser artifact), though CLI export remains available.`,
      });
    }
  }

  // 4. Edge validation: bindings, fan-out constraints, format/semantic compatibility.
  const boundInputPorts = new Map<string, string>();
  const outgoingFromInput = new Map<string, ComposerEdge[]>();
  const outgoingFromStep = new Map<string, ComposerEdge[]>();
  const outgoingPortByStep = new Map<string, string>();
  const stepInDegree = new Map<string, number>(graph.steps.map((s) => [s.id, 0]));
  const stepAdjacency = new Map<string, string[]>(graph.steps.map((s) => [s.id, []]));

  for (const edge of graph.edges) {
    const targetStep = stepById.get(edge.toStepId);
    const targetTool = toolByStepId.get(edge.toStepId);
    const targetPort = targetTool?.inputs.find((p) => p.name === edge.toPort);
    const targetConfig = resolvedConfigByStepId.get(edge.toStepId) ?? {};

    if (!targetStep || !targetTool || !targetPort) {
      const msg = `Edge targets missing step/port "${edge.toStepId}.${edge.toPort}".`;
      edgeStatusById[edge.id] = { edgeId: edge.id, compatible: false, reason: msg };
      issues.push({ code: 'format-mismatch', severity: 'error', edgeId: edge.id, message: msg });
      continue;
    }

    const portKey = `${edge.toStepId}.${edge.toPort}`;

    if (edge.kind === 'input') {
      const sourceInput = inputById.get(edge.fromInputId);
      if (!sourceInput) {
        const msg = `Edge references missing input port "${edge.fromInputId}".`;
        edgeStatusById[edge.id] = { edgeId: edge.id, compatible: false, reason: msg };
        issues.push({ code: 'format-mismatch', severity: 'error', edgeId: edge.id, message: msg });
        continue;
      }

      const list = outgoingFromInput.get(sourceInput.id) ?? [];
      list.push(edge);
      outgoingFromInput.set(sourceInput.id, list);

      const existing = boundInputPorts.get(portKey);
      if (existing) {
        issues.push({
          code: 'duplicate-binding',
          severity: 'error',
          nodeId: edge.toStepId,
          edgeId: edge.id,
          message: `Duplicate wire on ${portKey}: already bound by ${existing} and input "${sourceInput.id}".`,
          hint: 'Remove one of the duplicate incoming edges on this port.',
        });
      } else {
        boundInputPorts.set(portKey, `input "${sourceInput.id}"`);
      }

      const compat = checkInputToStepPortCompatibility(
        sourceInput.id,
        sourceInput.formats,
        edge.toStepId,
        targetPort,
        targetConfig,
      );
      edgeStatusById[edge.id] = {
        edgeId: edge.id,
        compatible: compat.compatible,
        reason: compat.reason,
        note: compat.note,
      };
      if (!compat.compatible) {
        issues.push({
          code: 'format-mismatch',
          severity: 'error',
          nodeId: sourceInput.id,
          edgeId: edge.id,
          message: compat.reason,
          hint: `Update input "${sourceInput.id}" formats or connect it to a matching tool port.`,
        });
      }
    } else {
      // Step -> Step edge
      if (edge.fromStepId === edge.toStepId) {
        const msg = `Self-loop on step "${edge.fromStepId}" is not allowed.`;
        edgeStatusById[edge.id] = { edgeId: edge.id, compatible: false, reason: msg };
        issues.push({
          code: 'self-loop',
          severity: 'error',
          nodeId: edge.fromStepId,
          edgeId: edge.id,
          message: msg,
        });
        continue;
      }

      const sourceStep = stepById.get(edge.fromStepId);
      const sourceTool = toolByStepId.get(edge.fromStepId);
      const sourcePort = sourceTool?.outputs.find((p) => p.name === edge.fromPort);
      const sourceConfig = resolvedConfigByStepId.get(edge.fromStepId) ?? {};

      if (!sourceStep || !sourceTool || !sourcePort) {
        const msg = `Edge references missing source step/port "${edge.fromStepId}.${edge.fromPort}".`;
        edgeStatusById[edge.id] = { edgeId: edge.id, compatible: false, reason: msg };
        issues.push({ code: 'format-mismatch', severity: 'error', edgeId: edge.id, message: msg });
        continue;
      }

      const prevOutPort = outgoingPortByStep.get(edge.fromStepId);
      if (prevOutPort && prevOutPort !== edge.fromPort) {
        issues.push({
          code: 'multi-output-port-fanout',
          severity: 'error',
          nodeId: edge.fromStepId,
          edgeId: edge.id,
          message: `Step "${edge.fromStepId}" fans out from distinct output ports ("${prevOutPort}" and "${edge.fromPort}"), which is not supported.`,
        });
      } else {
        outgoingPortByStep.set(edge.fromStepId, edge.fromPort);
      }

      const outList = outgoingFromStep.get(edge.fromStepId) ?? [];
      outList.push(edge);
      outgoingFromStep.set(edge.fromStepId, outList);

      const existing = boundInputPorts.get(portKey);
      if (existing) {
        issues.push({
          code: 'duplicate-binding',
          severity: 'error',
          nodeId: edge.toStepId,
          edgeId: edge.id,
          message: `Duplicate wire on ${portKey}: already bound by ${existing} and edge "${edge.fromStepId}.${edge.fromPort}".`,
          hint: 'Each step input port must receive exactly one incoming connection.',
        });
      } else {
        boundInputPorts.set(portKey, `edge "${edge.fromStepId}.${edge.fromPort}"`);
      }

      const compat = checkStepToStepPortCompatibility(
        edge.fromStepId,
        sourceTool,
        sourcePort,
        sourceConfig,
        edge.toStepId,
        targetTool,
        targetPort,
        targetConfig,
      );
      edgeStatusById[edge.id] = {
        edgeId: edge.id,
        compatible: compat.compatible,
        reason: compat.reason,
        note: compat.note,
      };
      if (!compat.compatible) {
        issues.push({
          code: 'format-mismatch',
          severity: 'error',
          nodeId: edge.toStepId,
          edgeId: edge.id,
          message: compat.reason,
          hint: 'Remove this incompatible wire or insert a compatible transformation step.',
        });
      } else if (
        sourcePort.semanticContractRef === 'semantic.sequence.plain-text-fasta-or-fastq'
        && targetPort.semanticContractRef === 'semantic.sequence.plain-text-fasta-or-fastq'
        && typeof sourceConfig.format === 'string'
        && typeof targetConfig.format === 'string'
        && sourceConfig.format !== targetConfig.format
      ) {
        issues.push({
          code: 'format-config-mismatch',
          severity: 'warning',
          nodeId: edge.toStepId,
          edgeId: edge.id,
          message: `Step "${edge.fromStepId}" is configured with format="${sourceConfig.format}" while downstream step "${edge.toStepId}" expects format="${targetConfig.format}".`,
          hint: `Align both steps to "${sourceConfig.format}" or "${targetConfig.format}" to avoid runtime parse errors.`,
        });
      }

      stepAdjacency.get(edge.fromStepId)?.push(edge.toStepId);
      stepInDegree.set(edge.toStepId, (stepInDegree.get(edge.toStepId) ?? 0) + 1);
    }
  }

  // 5. Dangling input port nodes.
  for (const input of graph.inputs) {
    const out = outgoingFromInput.get(input.id) ?? [];
    if (out.length === 0) {
      issues.push({
        code: 'dangling-input',
        severity: 'error',
        nodeId: input.id,
        message: `External input port "${input.id}" is not connected to any step.`,
        hint: `Wire "${input.id}" to a step input port or remove the unused input node.`,
      });
    }
  }

  // 6. Missing required step input ports.
  for (const step of graph.steps) {
    const tool = toolByStepId.get(step.id);
    if (!tool) continue;
    for (const port of tool.inputs) {
      const portKey = `${step.id}.${port.name}`;
      if (!boundInputPorts.has(portKey)) {
        issues.push({
          code: 'missing-required-port',
          severity: 'error',
          nodeId: step.id,
          message: `Step "${step.id}" (${tool.name}) has unwired input port "${port.name}".`,
          hint: `Connect an external Input Port or an upstream step output to ${step.id}.${port.name}.`,
        });
      }
    }
  }

  // 7. Cycle detection via Kahn's algorithm with deterministic lexicographic tie-breaking (ADR-0011).
  const remainingIn = new Map(stepInDegree);
  const ready: string[] = [...remainingIn.entries()]
    .filter(([, deg]) => deg === 0)
    .map(([id]) => id)
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));

  const topologicalStepIds: string[] = [];
  while (ready.length > 0) {
    const stepId = ready.shift()!;
    topologicalStepIds.push(stepId);
    for (const next of stepAdjacency.get(stepId) ?? []) {
      const nextDeg = (remainingIn.get(next) ?? 0) - 1;
      remainingIn.set(next, nextDeg);
      if (nextDeg === 0) {
        ready.push(next);
        ready.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
      }
    }
  }

  const hasCycle = topologicalStepIds.length < graph.steps.length;
  if (hasCycle) {
    const cyclicIds = graph.steps
      .filter((s) => !topologicalStepIds.includes(s.id))
      .map((s) => s.id);
    issues.push({
      code: 'cycle',
      severity: 'error',
      nodeId: cyclicIds[0],
      message: `Graph contains a cycle involving step(s): ${cyclicIds.join(', ')}. Moonwater recipes must be acyclic DAGs.`,
      hint: 'Remove at least one backward edge to break the cycle.',
    });
  }

  // 8. Reachability check from external inputs.
  const reachable = new Set<string>();
  const queue: string[] = [];
  for (const edge of graph.edges) {
    if (edge.kind === 'input' && stepById.has(edge.toStepId) && !reachable.has(edge.toStepId)) {
      reachable.add(edge.toStepId);
      queue.push(edge.toStepId);
    }
  }
  while (queue.length > 0) {
    const cur = queue.shift()!;
    for (const next of stepAdjacency.get(cur) ?? []) {
      if (!reachable.has(next)) {
        reachable.add(next);
        queue.push(next);
      }
    }
  }
  for (const step of graph.steps) {
    if (!reachable.has(step.id)) {
      issues.push({
        code: 'disconnected-node',
        severity: 'error',
        nodeId: step.id,
        message: `Step "${step.id}" is not reachable from any external input port.`,
        hint: 'Connect an external Input Port upstream of this step.',
      });
    }
  }

  // 9. Terminal sinks & ADR-0009 multi-sink JSON requirement.
  const sinkStepIds = (hasCycle ? graph.steps.map((s) => s.id) : topologicalStepIds).filter(
    (stepId) => (outgoingFromStep.get(stepId)?.length ?? 0) === 0,
  );

  if (sinkStepIds.length >= 2) {
    for (const sinkId of sinkStepIds) {
      const sinkTool = toolByStepId.get(sinkId);
      if (!sinkTool) continue;
      const emitsJson =
        sinkTool.outputs.length === 1 && sinkTool.outputs.every((p) => p.type.id !== 'bytes');
      if (!emitsJson) {
        issues.push({
          code: 'multi-sink-raw-bytes',
          severity: 'error',
          nodeId: sinkId,
          message: `Multi-sink terminal step "${sinkId}" (${sinkTool.name}) emits raw bytes; ADR-0009 requires all terminal sinks in a fan-out recipe to emit structured JSON.`,
          hint: `Connect "${sinkId}" into a JSON summary/reducer step (e.g. seq-stats, bed-stats, vcf-stats) or join it into a single sink.`,
        });
      }
    }
  }

  // 10. Determine whether exported JSON uses explicit ADR-0011 `inputs` or legacy single-input form.
  const rootSteps = graph.steps.filter((s) => (stepInDegree.get(s.id) ?? 0) === 0);
  const inputEdges = graph.edges.filter((e) => e.kind === 'input');
  const isCleanSingleRootLegacy =
    graph.inputs.length === 1
    && inputEdges.length === 1
    && rootSteps.length === 1
    && inputEdges[0].toStepId === rootSteps[0].id
    && (toolByStepId.get(rootSteps[0].id)?.inputs.length ?? 0) === 1;

  const usesExplicitInputs = graph.inputs.length > 0 && !isCleanSingleRootLegacy;

  const errors = issues.filter((i) => i.severity === 'error');
  const warnings = issues.filter((i) => i.severity === 'warning');
  const composition = errors.length === 0 ? 'compatible' : 'incompatible';

  const hasFanIn = [...stepInDegree.values()].some((deg) => deg >= 2);
  let topology: ComposerValidationResult['topology'] = 'invalid';
  if (errors.length === 0) {
    if (usesExplicitInputs || hasFanIn) topology = 'dag';
    else if (sinkStepIds.length >= 2) topology = 'fanout';
    else topology = 'linear';
  }

  return {
    composition,
    scientificValidation: 'not-provided',
    topology,
    browserRunnable: composition === 'compatible' && browserRunnable,
    browserRunnableReason:
      composition !== 'compatible'
        ? errors[0]?.message
        : browserRunnable
          ? undefined
          : browserRunnableReason,
    issues,
    errors,
    warnings,
    edgeStatusById,
    topologicalStepIds,
    sinkStepIds,
    usesExplicitInputs,
  };
}

/**
 * Serialize the composer graph into the canonical Moonwater `Recipe` JSON document
 * accepted by `web/src/catalog/validate.ts`, `resolveRecipePipeline`, and
 * `moonwater check-recipe` / `moonwater run-recipe`.
 */
export function toCanonicalRecipe(
  catalog: Catalog,
  graph: ComposerGraph,
  existingValidation?: ComposerValidationResult,
): Recipe {
  const validation = existingValidation ?? validateComposerGraph(catalog, graph);
  const stepById = new Map(graph.steps.map((s) => [s.id, s]));

  const orderedStepIds =
    validation.topologicalStepIds.length === graph.steps.length
      ? validation.topologicalStepIds
      : graph.steps.map((s) => s.id);

  const steps = orderedStepIds
    .map((id) => stepById.get(id))
    .filter((s): s is ComposerStepNode => s !== undefined)
    .map((step) => {
      const tool = findTool(catalog, step.toolRef.id, step.toolRef.version);
      let configObj = tool ? { ...tool.resolvedDefaults, ...step.config } : { ...step.config };
      if (step.configText !== undefined) {
        try {
          const parsed: unknown = JSON.parse(step.configText);
          if (typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)) {
            configObj = tool
              ? { ...tool.resolvedDefaults, ...(parsed as Record<string, unknown>) }
              : { ...(parsed as Record<string, unknown>) };
          }
        } catch {
          // Keep last valid structured config if raw draft is mid-edit.
        }
      }
      return {
        id: step.id,
        tool: { id: step.toolRef.id, version: step.toolRef.version },
        config: configObj,
      };
    });

  const edges = graph.edges
    .filter((e): e is Extract<ComposerEdge, { kind: 'step' }> => e.kind === 'step')
    .map((e) => ({
      fromStep: e.fromStepId,
      fromPort: e.fromPort,
      toStep: e.toStepId,
      toPort: e.toPort,
    }));

  const explicitInputs: RecipeInputBinding[] | undefined = validation.usesExplicitInputs
    ? graph.inputs.flatMap((input) =>
        graph.edges
          .filter(
            (e): e is Extract<ComposerEdge, { kind: 'input' }> =>
              e.kind === 'input' && e.fromInputId === input.id,
          )
          .map((edge) => ({ name: input.id, toStep: edge.toStepId, toPort: edge.toPort })),
      )
    : undefined;

  const compositionReason =
    validation.composition === 'compatible'
      ? buildCompatibleReason(graph, validation)
      : `Composition incompatible: ${validation.errors.map((e) => e.message).join(' ')} Composition compatibility is structural and contract-level; it does not establish whole-workflow scientific validation.`;

  const recipe: Recipe = {
    ref: {
      id: graph.meta.id,
      version: graph.meta.version,
    },
    name: graph.meta.name,
    summary: graph.meta.summary,
    maturity: 'experimental',
    ...(explicitInputs && explicitInputs.length > 0 ? { inputs: explicitInputs } : {}),
    steps,
    edges,
    composition: validation.composition,
    compositionReason,
    scientificValidation: 'not-provided',
  };

  return recipe;
}

function buildCompatibleReason(
  graph: ComposerGraph,
  validation: ComposerValidationResult,
): string {
  const parts: string[] = [];
  if (validation.usesExplicitInputs) {
    const inputSummary = graph.inputs
      .map((inp) => {
        const edges = graph.edges.filter(
          (e): e is Extract<ComposerEdge, { kind: 'input' }> =>
            e.kind === 'input' && e.fromInputId === inp.id,
        );
        if (edges.length === 0) return inp.id;
        return `${inp.id} -> ${edges.map((e) => `${e.toStepId}.${e.toPort}`).join(', ')}`;
      })
      .join(', ');
    parts.push(`External inputs bind ${inputSummary}.`);
  }
  const stepEdges = graph.edges.filter(
    (e): e is Extract<ComposerEdge, { kind: 'step' }> => e.kind === 'step',
  );
  if (stepEdges.length > 0) {
    parts.push(
      `All ${stepEdges.length} step ${stepEdges.length === 1 ? 'edge satisfies' : 'edges satisfy'} exact Moonwater type and semantic-contract checks (${validation.topology} topology).`,
    );
  } else if (graph.steps.length === 1) {
    parts.push('Single-step recipe with verified pinned tool contract.');
  }
  parts.push(
    'Composition compatibility is structural and contract-level; it does not establish whole-workflow scientific validation.',
  );
  return parts.join(' ');
}

export function toCanonicalRecipeJson(
  catalog: Catalog,
  graph: ComposerGraph,
  validation?: ComposerValidationResult,
): string {
  return `${JSON.stringify(toCanonicalRecipe(catalog, graph, validation), null, 2)}\n`;
}

/**
 * Derive a clean local filename for exporting a recipe JSON.
 */
export function recipeFilename(recipeId: string): string {
  const slug = recipeId.replace(/^moonwater\./, '').replace(/[^a-zA-Z0-9._-]+/g, '-') || 'recipe';
  return `${slug}.json`;
}

/**
 * Generate an exact, copyable `moonwater run-recipe` CLI invocation supporting
 * both single-input (`--input <file>`) and ADR-0011 multi-port
 * (`--input-port <name>=<file>`) recipes plus `--receipt receipt.json`.
 */
export function toCliCommand(
  recipe: Recipe,
  graph?: ComposerGraph,
  filename?: string,
): string {
  const file = filename ?? recipeFilename(recipe.ref.id);
  const inputById = new Map((graph?.inputs ?? []).map((inp) => [inp.id, inp]));

  if (recipe.inputs && recipe.inputs.length > 0) {
    const uniqueNames: string[] = [];
    const seen = new Set<string>();
    for (const binding of recipe.inputs) {
      if (!seen.has(binding.name)) {
        seen.add(binding.name);
        uniqueNames.push(binding.name);
      }
    }
    const portFlags = uniqueNames.map((name) => {
      const node = inputById.get(name);
      const sample = node?.formats[0]
        ? formatDescriptor(node.formats[0]).sampleFilename
        : `${name}.txt`;
      return `  --input-port ${name}=${sample}`;
    });
    return [
      `moonwater run-recipe ${file} \\`,
      ...portFlags.map((line) => `${line} \\`),
      '  --receipt receipt.json',
    ].join('\n');
  }

  const primaryFormat = graph?.inputs[0]?.formats[0];
  const sampleFile = primaryFormat ? formatDescriptor(primaryFormat).sampleFilename : 'input.txt';
  return [
    `moonwater run-recipe ${file} \\`,
    `  --input ${sampleFile} \\`,
    '  --receipt receipt.json',
  ].join('\n');
}

export type ParseRecipeJsonResult =
  | { ok: true; graph: ComposerGraph }
  | { ok: false; error: string };

/**
 * Parse a Moonwater recipe JSON string and reconstruct an auto-laid-out
 * `ComposerGraph` validated against the loaded catalog's pinned tools.
 */
export function parseRecipeJson(catalog: Catalog, rawText: string): ParseRecipeJsonResult {
  let raw: unknown;
  try {
    raw = JSON.parse(rawText);
  } catch (err) {
    const detail = err instanceof Error ? err.message : 'Invalid JSON syntax.';
    return { ok: false, error: `Could not parse recipe JSON: ${detail}` };
  }

  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    return { ok: false, error: 'Recipe JSON root must be an object.' };
  }
  const obj = raw as Record<string, unknown>;

  const ref = obj.ref as Record<string, unknown> | undefined;
  if (!ref || typeof ref !== 'object' || typeof ref.id !== 'string' || typeof ref.version !== 'string') {
    return { ok: false, error: 'Recipe JSON must declare `ref: { id, version }`.' };
  }

  if (!Array.isArray(obj.steps) || obj.steps.length === 0) {
    return { ok: false, error: 'Recipe JSON must declare a non-empty `steps` array.' };
  }
  if (!Array.isArray(obj.edges)) {
    return { ok: false, error: 'Recipe JSON must declare an `edges` array.' };
  }

  const steps: Recipe['steps'] = [];
  for (const [idx, item] of obj.steps.entries()) {
    if (typeof item !== 'object' || item === null || Array.isArray(item)) {
      return { ok: false, error: `steps[${idx}] must be an object.` };
    }
    const row = item as Record<string, unknown>;
    if (typeof row.id !== 'string' || !row.id) {
      return { ok: false, error: `steps[${idx}] is missing a non-empty string \`id\`.` };
    }
    const tool = row.tool as Record<string, unknown> | undefined;
    if (!tool || typeof tool.id !== 'string' || typeof tool.version !== 'string') {
      return { ok: false, error: `Step "${row.id}" must declare \`tool: { id, version }\`.` };
    }
    if (!findTool(catalog, tool.id, tool.version)) {
      return {
        ok: false,
        error: `Step "${row.id}" references ${tool.id}@${tool.version}, which is not in the loaded catalog snapshot.`,
      };
    }
    const cfg = row.config ?? {};
    if (typeof cfg !== 'object' || cfg === null || Array.isArray(cfg)) {
      return { ok: false, error: `Step "${row.id}" \`config\` must be a JSON object.` };
    }
    steps.push({
      id: row.id,
      tool: { id: tool.id, version: tool.version },
      config: cfg as Record<string, unknown>,
    });
  }

  const edges: Recipe['edges'] = [];
  for (const [idx, item] of obj.edges.entries()) {
    if (typeof item !== 'object' || item === null || Array.isArray(item)) {
      return { ok: false, error: `edges[${idx}] must be an object.` };
    }
    const row = item as Record<string, unknown>;
    if (
      typeof row.fromStep !== 'string'
      || typeof row.fromPort !== 'string'
      || typeof row.toStep !== 'string'
      || typeof row.toPort !== 'string'
    ) {
      return {
        ok: false,
        error: `edges[${idx}] must declare string fields fromStep, fromPort, toStep, and toPort.`,
      };
    }
    edges.push({
      fromStep: row.fromStep,
      fromPort: row.fromPort,
      toStep: row.toStep,
      toPort: row.toPort,
    });
  }

  let inputs: RecipeInputBinding[] | undefined;
  if (obj.inputs !== undefined) {
    if (!Array.isArray(obj.inputs)) {
      return { ok: false, error: 'Recipe `inputs` must be an array when present.' };
    }
    inputs = [];
    for (const [idx, item] of obj.inputs.entries()) {
      if (typeof item !== 'object' || item === null || Array.isArray(item)) {
        return { ok: false, error: `inputs[${idx}] must be an object.` };
      }
      const row = item as Record<string, unknown>;
      if (
        typeof row.name !== 'string'
        || typeof row.toStep !== 'string'
        || typeof row.toPort !== 'string'
      ) {
        return {
          ok: false,
          error: `inputs[${idx}] must declare string fields name, toStep, and toPort.`,
        };
      }
      inputs.push({ name: row.name, toStep: row.toStep, toPort: row.toPort });
    }
  }

  const recipe: Recipe = {
    ref: { id: ref.id, version: ref.version },
    name: typeof obj.name === 'string' && obj.name.trim() ? obj.name : ref.id,
    summary:
      typeof obj.summary === 'string' && obj.summary.trim()
        ? obj.summary
        : 'Imported Moonwater recipe.',
    maturity: 'experimental',
    ...(inputs && inputs.length > 0 ? { inputs } : {}),
    steps,
    edges,
    composition: 'not-checked',
    compositionReason: typeof obj.compositionReason === 'string' ? obj.compositionReason : '',
    scientificValidation: 'not-provided',
  };

  return { ok: true, graph: graphFromRecipe(catalog, recipe) };
}

// ---------------------------------------------------------------------------
// Immutable graph mutation helpers
// ---------------------------------------------------------------------------

function nextUniqueId(base: string, existing: Iterable<string>): string {
  const taken = new Set(existing);
  const clean = base.replace(/[^A-Za-z0-9_-]+/g, '_').replace(/^_+/, '') || 'node';
  if (!taken.has(clean)) return clean;
  let counter = 2;
  while (taken.has(`${clean}_${counter}`)) counter += 1;
  return `${clean}_${counter}`;
}

export function addInputNode(
  graph: ComposerGraph,
  options?: { id?: string; description?: string; formats?: FormatId[] },
): { graph: ComposerGraph; node: ComposerInputNode } {
  const id = options?.id
    ? nextUniqueId(options.id, graph.inputs.map((i) => i.id))
    : nextUniqueId(graph.inputs.length === 0 ? 'input' : `input_${graph.inputs.length + 1}`, graph.inputs.map((i) => i.id));
  const y = 36 + graph.inputs.length * (INPUT_NODE_HEIGHT + 36);
  const node: ComposerInputNode = {
    kind: 'input',
    id,
    description: options?.description ?? `External input stream (${id})`,
    formats: options?.formats ?? ['fasta'],
    x: 36,
    y,
  };
  return {
    graph: { ...graph, inputs: [...graph.inputs, node] },
    node,
  };
}

export function addStepNode(
  graph: ComposerGraph,
  tool: ToolVersion,
  customId?: string,
): { graph: ComposerGraph; node: ComposerStepNode } {
  const shortBase = tool.ref.id.replace(/^moonwater\./, '').replace(/-/g, '_');
  const id = nextUniqueId(customId ?? shortBase, graph.steps.map((s) => s.id));
  const maxStepX = graph.steps.reduce((m, s) => Math.max(m, s.x), 36 + INPUT_NODE_WIDTH);
  const x = graph.steps.length === 0 ? 36 + INPUT_NODE_WIDTH + 104 : maxStepX + STEP_NODE_WIDTH + 80;
  const y = 36 + (graph.steps.length % 3) * 44;

  const node: ComposerStepNode = {
    kind: 'step',
    id,
    toolRef: { id: tool.ref.id, version: tool.ref.version },
    config: { ...tool.resolvedDefaults },
    x,
    y,
  };
  return {
    graph: { ...graph, steps: [...graph.steps, node] },
    node,
  };
}

export function removeInputNode(graph: ComposerGraph, inputId: string): ComposerGraph {
  return {
    ...graph,
    inputs: graph.inputs.filter((n) => n.id !== inputId),
    edges: graph.edges.filter((e) => !(e.kind === 'input' && e.fromInputId === inputId)),
  };
}

export function removeStepNode(graph: ComposerGraph, stepId: string): ComposerGraph {
  return {
    ...graph,
    steps: graph.steps.filter((s) => s.id !== stepId),
    edges: graph.edges.filter((e) => {
      if (e.toStepId === stepId) return false;
      if (e.kind === 'step' && e.fromStepId === stepId) return false;
      return true;
    }),
  };
}

export function renameInputNode(
  graph: ComposerGraph,
  oldId: string,
  newId: string,
): ComposerGraph {
  if (oldId === newId) return graph;
  return {
    ...graph,
    inputs: graph.inputs.map((n) => (n.id === oldId ? { ...n, id: newId } : n)),
    edges: graph.edges.map((e) =>
      e.kind === 'input' && e.fromInputId === oldId
        ? { ...e, id: makeInputEdgeId(newId, e.toStepId, e.toPort), fromInputId: newId }
        : e,
    ),
  };
}

export function renameStepNode(
  graph: ComposerGraph,
  oldId: string,
  newId: string,
): ComposerGraph {
  if (oldId === newId) return graph;
  return {
    ...graph,
    steps: graph.steps.map((s) => (s.id === oldId ? { ...s, id: newId } : s)),
    edges: graph.edges.map((e) => {
      if (e.kind === 'input') {
        const toStepId = e.toStepId === oldId ? newId : e.toStepId;
        return { ...e, id: makeInputEdgeId(e.fromInputId, toStepId, e.toPort), toStepId };
      }
      const fromStepId = e.fromStepId === oldId ? newId : e.fromStepId;
      const toStepId = e.toStepId === oldId ? newId : e.toStepId;
      return {
        ...e,
        id: makeStepEdgeId(fromStepId, e.fromPort, toStepId, e.toPort),
        fromStepId,
        toStepId,
      };
    }),
  };
}

export function updateInputNode(
  graph: ComposerGraph,
  inputId: string,
  patch: Partial<Pick<ComposerInputNode, 'description' | 'formats'>>,
): ComposerGraph {
  return {
    ...graph,
    inputs: graph.inputs.map((n) => (n.id === inputId ? { ...n, ...patch } : n)),
  };
}

export function updateStepConfig(
  graph: ComposerGraph,
  stepId: string,
  config: Record<string, unknown>,
  configText?: string,
): ComposerGraph {
  return {
    ...graph,
    steps: graph.steps.map((s) =>
      s.id === stepId ? { ...s, config, configText } : s,
    ),
  };
}

export function moveNode(
  graph: ComposerGraph,
  kind: 'input' | 'step',
  id: string,
  x: number,
  y: number,
): ComposerGraph {
  const clampedX = Math.max(12, Math.round(x));
  const clampedY = Math.max(12, Math.round(y));
  if (kind === 'input') {
    return {
      ...graph,
      inputs: graph.inputs.map((n) => (n.id === id ? { ...n, x: clampedX, y: clampedY } : n)),
    };
  }
  return {
    ...graph,
    steps: graph.steps.map((s) => (s.id === id ? { ...s, x: clampedX, y: clampedY } : s)),
  };
}

export function connectEdge(
  graph: ComposerGraph,
  edge: ComposerEdge,
): ComposerGraph {
  if (graph.edges.some((existing) => existing.id === edge.id)) {
    return graph;
  }
  return {
    ...graph,
    edges: [...graph.edges, edge],
  };
}

export function removeEdge(graph: ComposerGraph, edgeId: string): ComposerGraph {
  return {
    ...graph,
    edges: graph.edges.filter((e) => e.id !== edgeId),
  };
}

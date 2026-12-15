import { useEffect, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router';
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  FileInput,
  FolderOpen,
  Info,
  LayoutGrid,
  Pause,
  Play,
  Plus,
  RotateCcw,
  Search,
  Sparkles,
  StepForward,
} from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { catalogDomains, findTool, refKey } from '../catalog/model.ts';
import type { Catalog, ToolVersion } from '../catalog/types.ts';
import { Mono, PageHeader, StatusBadge } from '../components/design.tsx';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent } from '../components/ui/card.tsx';
import { Input } from '../components/ui/input.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs.tsx';
import {
  defaultInputPortsForInspection,
  inspectByoWasmModule,
  sanitizeCustomToolStem,
  verifyByoWasmAttachment,
  type ByoWasmModule,
} from '../composer/byoWasm.ts';
import { ComposerCanvas } from '../composer/ComposerCanvas.tsx';
import { ComposerExportPanel, ComposerImportPanel } from '../composer/ComposerExportPanel.tsx';
import { ComposerRunnerPanel } from '../composer/ComposerRunnerPanel.tsx';
import {
  createFlowSimulation,
  planComposerDataFlow,
  resetFlowSimulation,
  stepFlowSimulation,
  type FlowSimulationState,
} from '../composer/dataFlowPlan.ts';
import {
  addCustomWasmStepNode,
  addInputNode,
  addStepNode,
  autoLayout,
  connectEdge,
  createEmptyGraph,
  graphFromRecipe,
  moveNode,
  removeEdge,
  removeInputNode,
  removeStepNode,
  renameInputNode,
  renameStepNode,
  toCanonicalRecipe,
  updateCustomStepArtifact,
  updateInputNode,
  updateStepConfig,
  validateComposerGraph,
} from '../composer/model.ts';
import { NodeInspector } from '../composer/NodeInspector.tsx';
import type { ComposerGraph, ComposerSelection } from '../composer/types.ts';

export function RecipeComposerPage() {
  const state = useCatalog();
  const [params] = useSearchParams();
  if (state.status !== 'ready') return null;

  const fromId = params.get('from') ?? '';
  const fromVersion = params.get('version') ?? '';
  const initialKey = `${fromId}@${fromVersion}`;

  return (
    <RecipeComposerWorkspace
      key={initialKey}
      catalog={state.catalog}
      initialRecipeId={fromId}
      initialRecipeVersion={fromVersion}
    />
  );
}

function RecipeComposerWorkspace({
  catalog,
  initialRecipeId,
  initialRecipeVersion,
}: {
  catalog: Catalog;
  initialRecipeId: string;
  initialRecipeVersion: string;
}) {
  const realRecipes = useMemo(
    () =>
      catalog.documents.recipes.filter(
        (r) => !r.ref.id.startsWith('dev.') && !r.ref.id.startsWith('fixture.'),
      ),
    [catalog.documents.recipes],
  );

  const realTools = useMemo(
    () =>
      catalog.snapshot.tools
        .filter((t) => !t.ref.id.startsWith('dev.') && !t.ref.id.startsWith('fixture.'))
        .sort((a, b) => a.domain.localeCompare(b.domain) || a.name.localeCompare(b.name)),
    [catalog.snapshot.tools],
  );

  const domains = useMemo(
    () => catalogDomains({ ...catalog, snapshot: { ...catalog.snapshot, tools: realTools } }),
    [catalog, realTools],
  );

  const [graph, setGraph] = useState<ComposerGraph>(() => {
    if (initialRecipeId) {
      const match =
        catalog.documents.recipes.find(
          (r) =>
            r.ref.id === initialRecipeId
            && (!initialRecipeVersion || r.ref.version === initialRecipeVersion),
        ) ?? catalog.documents.recipes.find((r) => r.ref.id === initialRecipeId);
      if (match) {
        return graphFromRecipe(catalog, match);
      }
    }
    return createEmptyGraph();
  });

  const [selection, setSelection] = useState<ComposerSelection>(null);
  // In-memory BYO-WASM registry keyed by 64-char SHA-256 (never persisted to localStorage, never transmitted).
  const [byoModules, setByoModules] = useState<Map<string, ByoWasmModule>>(() => new Map());
  const [byoError, setByoError] = useState<string | null>(null);
  const byoFileInputRef = useRef<HTMLInputElement | null>(null);

  const [templateKey, setTemplateKey] = useState(() => {
    if (!initialRecipeId) return '';
    const match = catalog.documents.recipes.find(
      (r) =>
        r.ref.id === initialRecipeId
        && (!initialRecipeVersion || r.ref.version === initialRecipeVersion),
    );
    return match ? refKey(match.ref) : '';
  });
  const [toolSearch, setToolSearch] = useState('');
  const [selectedToolKey, setSelectedToolKey] = useState(() =>
    realTools[0] ? refKey(realTools[0].ref) : '',
  );
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [activeTab, setActiveTab] = useState<'run' | 'export' | 'import'>('run');

  const filteredTools = useMemo(() => {
    const q = toolSearch.trim().toLowerCase();
    if (!q) return realTools;
    return realTools.filter(
      (t) =>
        t.name.toLowerCase().includes(q)
        || t.ref.id.toLowerCase().includes(q)
        || t.domain.toLowerCase().includes(q)
        || t.summary.toLowerCase().includes(q),
    );
  }, [realTools, toolSearch]);

  const toolsByDomain = useMemo(() => {
    const map = new Map<string, ToolVersion[]>();
    for (const domain of domains) map.set(domain, []);
    for (const tool of filteredTools) {
      const list = map.get(tool.domain) ?? [];
      list.push(tool);
      map.set(tool.domain, list);
    }
    return [...map.entries()].filter(([, list]) => list.length > 0);
  }, [domains, filteredTools]);

  const effectiveSelectedToolKey = filteredTools.some((t) => refKey(t.ref) === selectedToolKey)
    ? selectedToolKey
    : (filteredTools[0] ? refKey(filteredTools[0].ref) : '');

  const validation = useMemo(
    () => validateComposerGraph(catalog, graph, byoModules),
    [byoModules, catalog, graph],
  );
  const canonicalRecipe = useMemo(
    () => toCanonicalRecipe(catalog, graph, validation),
    [catalog, graph, validation],
  );
  const dataFlowPlan = useMemo(
    () => planComposerDataFlow(catalog, graph, byoModules),
    [byoModules, catalog, graph],
  );

  const topologySignature = useMemo(
    () =>
      `${graph.inputs.map((i) => i.id).join(',')}::${graph.steps.map((s) => s.id).join(',')}::${graph.edges.map((e) => e.id).join(',')}`,
    [graph],
  );

  const [simEnabled, setSimEnabled] = useState(false);
  const [simRecord, setSimRecord] = useState<{ topo: string; state: FlowSimulationState }>(() => ({
    topo: topologySignature,
    state: createFlowSimulation(dataFlowPlan),
  }));
  const [liveRunInfo, setLiveRunInfo] = useState<{
    running: boolean;
    activeStepId: string | null;
  }>({ running: false, activeStepId: null });

  const simulation = useMemo(
    () =>
      simRecord.topo === topologySignature
        ? simRecord.state
        : createFlowSimulation(dataFlowPlan, {
            active: simEnabled,
            playing: simEnabled && simRecord.state.playing,
          }),
    [simRecord, topologySignature, dataFlowPlan, simEnabled],
  );

  useEffect(() => {
    if (!simEnabled || !simulation.playing || liveRunInfo.running) return;
    const timer = window.setInterval(() => {
      setSimRecord((prev) => {
        const base =
          prev.topo === topologySignature
            ? prev.state
            : createFlowSimulation(dataFlowPlan, { active: true, playing: prev.state.playing });
        return {
          topo: topologySignature,
          state: stepFlowSimulation(base, dataFlowPlan, graph, 0.22),
        };
      });
    }, 180);
    return () => window.clearInterval(timer);
  }, [simEnabled, simulation.playing, liveRunInfo.running, dataFlowPlan, graph, topologySignature]);

  function handleToggleSimulateFlow() {
    if (!simEnabled) {
      const reducedMotion =
        typeof window !== 'undefined'
        && Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
      const initial = createFlowSimulation(dataFlowPlan, {
        active: true,
        playing: !reducedMotion,
      });
      setSimEnabled(true);
      setSimRecord({
        topo: topologySignature,
        state: stepFlowSimulation(initial, dataFlowPlan, graph, 0.22),
      });
    } else {
      setSimEnabled(false);
      setSimRecord({
        topo: topologySignature,
        state: createFlowSimulation(dataFlowPlan),
      });
    }
  }

  function handleLoadTemplate(key: string) {
    setTemplateKey(key);
    setByoError(null);
    if (!key) return;
    const match = catalog.documents.recipes.find((r) => refKey(r.ref) === key);
    if (!match) return;
    setGraph(graphFromRecipe(catalog, match));
    setSelection(null);
  }

  function handleAddInput() {
    const { graph: next, node } = addInputNode(graph);
    setGraph(next);
    setSelection({ kind: 'input', id: node.id });
  }

  function handleAddTool(tool: ToolVersion) {
    const { graph: next, node } = addStepNode(graph, tool);
    setGraph(next);
    setSelection({ kind: 'step', id: node.id });
  }

  function handleAddSelectedTool() {
    if (!effectiveSelectedToolKey) return;
    const [id, version] = effectiveSelectedToolKey.split('@');
    const tool = id && version ? findTool(catalog, id, version) : undefined;
    if (tool) handleAddTool(tool);
  }

  async function handleSelectNewByoWasm(file: File | undefined) {
    if (!file) return;
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      const inspected = await inspectByoWasmModule(bytes, file.name);
      setByoModules((prev) => {
        const next = new Map(prev);
        next.set(inspected.sha256, inspected);
        return next;
      });
      setByoError(null);
      const { graph: nextGraph, node } = addCustomWasmStepNode(graph, inspected);
      setGraph(nextGraph);
      setSelection({ kind: 'step', id: node.id });
    } catch (err) {
      const message =
        err instanceof Error ? err.message : `Could not inspect "${file.name}" as a Moonwater WASM module.`;
      setByoError(message);
    }
  }

  async function handleReplaceOrAttachByoWasm(
    stepId: string,
    file: File,
    options: { requireSha256Match: boolean },
  ): Promise<string | null> {
    const step = graph.steps.find((s) => s.id === stepId);
    if (!step?.customArtifact) return `Step "${stepId}" is not a custom BYO-WASM step.`;
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      if (options.requireSha256Match) {
        const verified = await verifyByoWasmAttachment(bytes, file.name, step.customArtifact.sha256);
        setByoModules((prev) => {
          const next = new Map(prev);
          next.set(verified.sha256, verified);
          return next;
        });
        setGraph((prev) =>
          updateCustomStepArtifact(prev, stepId, (cur) => ({
            ...cur,
            filename: verified.filename,
          })),
        );
        return null;
      }

      const inspected = await inspectByoWasmModule(bytes, file.name);
      setByoModules((prev) => {
        const next = new Map(prev);
        next.set(inspected.sha256, inspected);
        return next;
      });
      const nextToolId = `custom.${sanitizeCustomToolStem(inspected.filename)}`;
      setGraph((prev) =>
        updateCustomStepArtifact(
          prev,
          stepId,
          (cur) => ({
            ...cur,
            sha256: inspected.sha256,
            abi: inspected.abi,
            filename: inspected.filename,
            inputPorts: defaultInputPortsForInspection(inspected),
          }),
          { id: nextToolId, version: step.toolRef.version },
        ),
      );
      return null;
    } catch (err) {
      return err instanceof Error
        ? err.message
        : `Could not load "${file.name}" for step "${stepId}".`;
    }
  }

  function handleAutoLayout() {
    setGraph((prev) => autoLayout(prev, catalog));
  }

  function handleResetCanvas() {
    setGraph(createEmptyGraph());
    setSelection(null);
    setTemplateKey('');
    setByoError(null);
  }

  return (
    <div className="space-y-6">
      <PageHeader
        eyebrow="Offline Visual Recipe Composer"
        title="Visual Recipe Composer"
        description="Assemble, inspect, validate, and run single-input, fan-out (ADR-0009), multi-port acyclic DAG (ADR-0011), and local BYO-WASM pipelines directly in your browser. Offline, deterministic, zero external requests."
      />

      {/* Honest Evidence & Live Validation Strip */}
      <Card data-testid="composer-validation-strip" className="gap-3 py-4">
        <CardContent className="space-y-3 px-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-2">
              <StatusBadge kind={validation.composition === 'compatible' ? 'pass' : 'fail'}>
                {validation.composition === 'compatible' ? 'Compatible' : 'Incompatible'}
              </StatusBadge>
              <Badge variant="outline">scientificValidation: {validation.scientificValidation}</Badge>
              {validation.topology !== 'invalid' ? (
                <Badge variant="secondary">topology: {validation.topology}</Badge>
              ) : null}
              <span className="font-mono text-xs text-muted-foreground">
                {graph.inputs.length} {graph.inputs.length === 1 ? 'input' : 'inputs'} ·{' '}
                {graph.steps.length} {graph.steps.length === 1 ? 'step' : 'steps'} ·{' '}
                {graph.edges.length} {graph.edges.length === 1 ? 'edge' : 'edges'}
              </span>
            </div>
            <span className="font-mono text-xs text-muted-foreground">
              {validation.errors.length} {validation.errors.length === 1 ? 'error' : 'errors'}
              {validation.warnings.length > 0
                ? ` · ${validation.warnings.length} ${validation.warnings.length === 1 ? 'warning' : 'warnings'}`
                : ''}
            </span>
          </div>

          <Alert variant="muted" className="py-2.5">
            <Info />
            <AlertDescription className="text-xs">
              Composition checks verify structural graph acyclicity, pinned tool versions, config schemas, and semantic port contracts. Compatible composition does <strong className="font-medium text-foreground">not</strong> establish whole-workflow scientific validation (<Mono>scientificValidation: &quot;not-provided&quot;</Mono>).
            </AlertDescription>
          </Alert>

          {validation.errors.length === 0 && validation.warnings.length === 0 ? (
            <div
              data-testid="composer-validation-ok"
              className="flex items-center gap-2 text-xs text-success"
            >
              <CheckCircle2 className="size-4 shrink-0" />
              <span>
                All step ports, semantic contracts, configs, and DAG constraints pass. Ready to run locally in browser WASM or export for CLI execution.
              </span>
            </div>
          ) : (
            <ul
              data-testid="composer-validation-issues"
              className="space-y-1.5"
              aria-label="Live validation checklist"
            >
              {validation.issues.map((issue, idx) => (
                <li key={`${issue.code}-${idx}`}>
                  <button
                    type="button"
                    className="flex w-full items-start gap-2 rounded-md border px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-muted/40"
                    onClick={() => {
                      if (issue.edgeId) setSelection({ kind: 'edge', id: issue.edgeId });
                      else if (issue.nodeId) {
                        if (graph.inputs.some((n) => n.id === issue.nodeId)) {
                          setSelection({ kind: 'input', id: issue.nodeId });
                        } else if (graph.steps.some((s) => s.id === issue.nodeId)) {
                          setSelection({ kind: 'step', id: issue.nodeId });
                        }
                      }
                    }}
                  >
                    <AlertTriangle
                      className={
                        issue.severity === 'error'
                          ? 'mt-0.5 size-3.5 shrink-0 text-destructive'
                          : 'mt-0.5 size-3.5 shrink-0 text-warning'
                      }
                    />
                    <span className="min-w-0 space-y-0.5">
                      <span className="block font-medium text-foreground">{issue.message}</span>
                      {issue.hint ? (
                        <span className="block text-muted-foreground">{issue.hint}</span>
                      ) : null}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </CardContent>
      </Card>

      {/* Toolbar & Tool Palette */}
      <Card className="gap-3 py-4">
        <CardContent className="space-y-3 px-5">
          <div className="flex flex-wrap items-end gap-2.5">
            {/* Load Curated Recipe Template */}
            <div className="min-w-[14rem] flex-1">
              <label
                htmlFor="composer-template-select"
                className="mb-1 block text-xs font-medium text-muted-foreground"
              >
                Load curated recipe template ({realRecipes.length})
              </label>
              <NativeSelect
                id="composer-template-select"
                aria-label="Curated recipe template"
                className="h-8 bg-background text-xs"
                value={templateKey}
                onChange={(event) => handleLoadTemplate(event.target.value)}
              >
                <option value="">Select a curated recipe…</option>
                {realRecipes.map((recipe) => (
                  <option key={refKey(recipe.ref)} value={refKey(recipe.ref)}>
                    {recipe.name} ({recipe.steps.length} steps)
                  </option>
                ))}
              </NativeSelect>
            </div>

            {/* Quick Add Tool Step select */}
            <div className="min-w-[14rem] flex-1">
              <label
                htmlFor="composer-tool-select"
                className="mb-1 block text-xs font-medium text-muted-foreground"
              >
                Add tool step ({realTools.length} tools)
              </label>
              <div className="flex items-center gap-1.5">
                <NativeSelect
                  id="composer-tool-select"
                  aria-label="Select tool to add"
                  className="h-8 bg-background text-xs"
                  value={effectiveSelectedToolKey}
                  onChange={(event) => setSelectedToolKey(event.target.value)}
                >
                  {toolsByDomain.map(([domain, list]) => (
                    <optgroup key={domain} label={domain}>
                      {list.map((tool) => (
                        <option key={refKey(tool.ref)} value={refKey(tool.ref)}>
                          {tool.name} ({tool.inputs.length} in · {tool.inputs.length > 1 ? 'abi-v2' : 'abi-v1'})
                        </option>
                      ))}
                    </optgroup>
                  ))}
                </NativeSelect>
                <Button
                  type="button"
                  size="sm"
                  className="h-8 shrink-0"
                  disabled={!effectiveSelectedToolKey}
                  onClick={handleAddSelectedTool}
                >
                  <Plus className="size-3.5" /> Add step
                </Button>
              </div>
            </div>

            {/* Canvas action buttons */}
            <div className="flex flex-wrap items-center gap-1.5">
              <Button type="button" variant="outline" size="sm" className="h-8" onClick={handleAddInput}>
                <FileInput className="size-3.5" /> Add input port
              </Button>
              <Button
                type="button"
                variant={paletteOpen ? 'secondary' : 'outline'}
                size="sm"
                className="h-8"
                onClick={() => setPaletteOpen((open) => !open)}
              >
                <Sparkles className="size-3.5" /> {paletteOpen ? 'Hide catalog palette' : 'Browse tools'}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-8"
                disabled={graph.steps.length === 0 && graph.inputs.length === 0}
                onClick={handleAutoLayout}
              >
                <LayoutGrid className="size-3.5" /> Auto-layout
              </Button>
              <Button
                type="button"
                variant={simEnabled ? 'secondary' : 'outline'}
                size="sm"
                data-testid="composer-simulate-flow-toggle"
                className="h-8"
                disabled={graph.steps.length === 0 || graph.edges.length === 0}
                onClick={handleToggleSimulateFlow}
              >
                <Activity className="size-3.5" /> {simEnabled ? 'Hide flow sim' : 'Simulate flow'}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-8 text-muted-foreground"
                onClick={handleResetCanvas}
              >
                <RotateCcw className="size-3.5" /> Reset
              </Button>
            </div>
          </div>

          {/* Bring-Your-Own WASM Step Card (Option 2A) */}
          <div
            data-testid="composer-add-byo-wasm-card"
            className="flex flex-wrap items-center justify-between gap-2.5 rounded-lg border border-warning/40 bg-warning/5 px-3 py-2.5"
          >
            <div className="min-w-0 space-y-0.5">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="text-xs font-medium text-foreground">Add custom WASM step</span>
                <Badge variant="warning" className="px-1.5 py-0 text-[10px]">
                  User-supplied · unverified
                </Badge>
              </div>
              <p className="text-[11px] text-muted-foreground">
                Load a local zero-import <Mono>.wasm</Mono> module (<Mono>moonwater-abi-v1</Mono>,{' '}
                <Mono>moonwater-abi-v2</Mono>, or <Mono>moonwater-stream-v1</Mono>). Kept strictly in browser memory; never transmitted or persisted.
              </p>
            </div>
            <div className="shrink-0">
              <input
                ref={byoFileInputRef}
                type="file"
                accept=".wasm,application/wasm"
                aria-label="Custom WASM module file"
                data-testid="composer-byo-wasm-file-input"
                className="hidden"
                onChange={(event) => {
                  void handleSelectNewByoWasm(event.target.files?.[0]);
                  event.target.value = '';
                }}
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-8 bg-background"
                aria-label="Select custom WASM module"
                data-testid="composer-byo-wasm-button"
                onClick={() => byoFileInputRef.current?.click()}
              >
                <FolderOpen className="size-3.5" /> Select .wasm module
              </Button>
            </div>
          </div>

          {byoError ? (
            <Alert variant="destructive" data-testid="composer-byo-error">
              <AlertTriangle />
              <AlertDescription className="text-xs">{byoError}</AlertDescription>
            </Alert>
          ) : null}

          {/* Searchable Domain-Grouped Tool Catalog Palette */}
          {paletteOpen ? (
            <div className="space-y-3 rounded-lg border bg-muted/20 p-3">
              <div className="relative max-w-sm">
                <Search
                  aria-hidden="true"
                  className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground"
                />
                <Input
                  aria-label="Filter catalog tools"
                  placeholder="Filter tools by name, domain, or summary…"
                  className="h-8 bg-background pl-8 text-xs"
                  value={toolSearch}
                  onChange={(event) => setToolSearch(event.target.value)}
                />
              </div>
              <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
                {toolsByDomain.map(([domain, tools]) => (
                  <div key={domain} className="space-y-1.5">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
                      {domain} ({tools.length})
                    </p>
                    <div className="space-y-1">
                      {tools.map((tool) => (
                        <button
                          key={refKey(tool.ref)}
                          type="button"
                          className="flex w-full items-center justify-between gap-2 rounded-md border bg-background px-2.5 py-1.5 text-left text-xs transition-colors hover:border-foreground/40 hover:bg-accent/50"
                          onClick={() => handleAddTool(tool)}
                        >
                          <span className="min-w-0">
                            <span className="block truncate font-medium text-foreground">
                              {tool.name}
                            </span>
                            <span className="block truncate font-mono text-[10px] text-muted-foreground">
                              {tool.ref.id}@{tool.ref.version}
                            </span>
                          </span>
                          <span className="flex shrink-0 items-center gap-1">
                            <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                              {tool.inputs.length} in
                            </Badge>
                            {tool.inputs.length > 1 ? (
                              <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                                abi-v2
                              </Badge>
                            ) : null}
                          </span>
                        </button>
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            </div>
          ) : null}
        </CardContent>
      </Card>

      {/* Honest Data-Flow Simulator / Live Telemetry Control Strip */}
      {simEnabled || liveRunInfo.running ? (
        <div
          data-testid="composer-flow-toolbar"
          role="region"
          aria-label="Data-flow simulation controls"
          className="flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-card px-4 py-2.5 text-xs shadow-xs"
        >
          <div className="flex flex-wrap items-center gap-2">
            <Badge
              variant={liveRunInfo.running ? 'secondary' : 'outline'}
              data-testid="composer-flow-mode-badge"
            >
              {liveRunInfo.running
                ? 'Live execution telemetry'
                : 'Simulated flow · structural preview'}
            </Badge>
            <span className="font-mono text-muted-foreground">
              {liveRunInfo.running
                ? liveRunInfo.activeStepId
                  ? `Active step: ${liveRunInfo.activeStepId}`
                  : 'Executing WebAssembly pipeline'
                : `Wave ${Math.min(simulation.currentWave + 1, Math.max(1, dataFlowPlan.numWaves))} of ${Math.max(1, dataFlowPlan.numWaves)} · solid wire = 256 KiB lockstep stream · dashed = StageCut barrier`}
            </span>
          </div>
          {!liveRunInfo.running ? (
            <div className="flex flex-wrap items-center gap-1.5">
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-testid="composer-sim-play-pause"
                className="h-7 px-2.5 text-xs"
                onClick={() =>
                  setSimRecord({
                    topo: topologySignature,
                    state: { ...simulation, active: true, playing: !simulation.playing },
                  })
                }
              >
                {simulation.playing ? <Pause className="size-3" /> : <Play className="size-3" />}
                {simulation.playing ? 'Pause' : 'Play'}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-testid="composer-sim-step"
                className="h-7 px-2.5 text-xs"
                onClick={() =>
                  setSimRecord({
                    topo: topologySignature,
                    state: stepFlowSimulation(
                      { ...simulation, active: true, playing: false },
                      dataFlowPlan,
                      graph,
                      0.22,
                    ),
                  })
                }
              >
                <StepForward className="size-3" /> Step
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                data-testid="composer-sim-reset"
                className="h-7 px-2.5 text-xs text-muted-foreground"
                onClick={() =>
                  setSimRecord({
                    topo: topologySignature,
                    state: resetFlowSimulation(dataFlowPlan, { active: true, playing: false }),
                  })
                }
              >
                <RotateCcw className="size-3" /> Reset
              </Button>
            </div>
          ) : (
            <span className="text-[11px] text-muted-foreground">
              Synthetic simulation paused during live WebAssembly execution.
            </span>
          )}
        </div>
      ) : null}

      {/* Main Split Workspace: Interactive Canvas + Inspector */}
      <div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_21rem] lg:items-start">
        <ComposerCanvas
          catalog={catalog}
          graph={graph}
          validation={validation}
          selection={selection}
          byoModules={byoModules}
          dataFlowPlan={dataFlowPlan}
          simulation={simEnabled ? simulation : null}
          liveRunning={liveRunInfo.running}
          liveActiveStepId={liveRunInfo.activeStepId}
          onSelect={setSelection}
          onMoveNode={(kind, id, x, y) => setGraph((prev) => moveNode(prev, kind, id, x, y))}
          onConnectEdge={(edge) => setGraph((prev) => connectEdge(prev, edge))}
          onRemoveEdge={(edgeId) => {
            setGraph((prev) => removeEdge(prev, edgeId));
            setSelection((cur) => (cur?.kind === 'edge' && cur.id === edgeId ? null : cur));
          }}
        />

        <NodeInspector
          catalog={catalog}
          graph={graph}
          validation={validation}
          selection={selection}
          byoModules={byoModules}
          onUpdateMeta={(patch) => setGraph((prev) => ({ ...prev, meta: { ...prev.meta, ...patch } }))}
          onRenameInput={(oldId, newId) => {
            setGraph((prev) => renameInputNode(prev, oldId, newId));
            setSelection({ kind: 'input', id: newId });
          }}
          onUpdateInput={(inputId, patch) => setGraph((prev) => updateInputNode(prev, inputId, patch))}
          onRemoveInput={(inputId) => {
            setGraph((prev) => removeInputNode(prev, inputId));
            setSelection(null);
          }}
          onRenameStep={(oldId, newId) => {
            setGraph((prev) => renameStepNode(prev, oldId, newId));
            setSelection({ kind: 'step', id: newId });
          }}
          onUpdateStepConfig={(stepId, config, configText) =>
            setGraph((prev) => updateStepConfig(prev, stepId, config, configText))
          }
          onUpdateCustomArtifact={(stepId, updater) =>
            setGraph((prev) => updateCustomStepArtifact(prev, stepId, updater))
          }
          onReplaceByoWasm={handleReplaceOrAttachByoWasm}
          onRemoveStep={(stepId) => {
            setGraph((prev) => removeStepNode(prev, stepId));
            setSelection(null);
          }}
          onRemoveEdge={(edgeId) => {
            setGraph((prev) => removeEdge(prev, edgeId));
            setSelection(null);
          }}
        />
      </div>

      {/* Bottom Workbench Tabs: Run Locally (WASM), Export JSON & CLI, Import JSON */}
      <Tabs value={activeTab} onValueChange={(v) => setActiveTab(v as 'run' | 'export' | 'import')}>
        <TabsList>
          <TabsTrigger value="run">Run locally (WASM)</TabsTrigger>
          <TabsTrigger value="export">Export JSON &amp; CLI</TabsTrigger>
          <TabsTrigger value="import">Import JSON</TabsTrigger>
        </TabsList>

        <TabsContent value="run">
          <ComposerRunnerPanel
            catalog={catalog}
            graph={graph}
            recipe={canonicalRecipe}
            validation={validation}
            byoModules={byoModules}
            onAttachByoWasm={(stepId, file) =>
              handleReplaceOrAttachByoWasm(stepId, file, { requireSha256Match: true })
            }
            onRunStateChange={setLiveRunInfo}
          />
        </TabsContent>

        <TabsContent value="export">
          <ComposerExportPanel
            catalog={catalog}
            graph={graph}
            recipe={canonicalRecipe}
            validation={validation}
          />
        </TabsContent>

        <TabsContent value="import">
          <ComposerImportPanel
            catalog={catalog}
            onImportGraph={(imported) => {
              setGraph(imported);
              setSelection(null);
              setTemplateKey('');
              setByoError(null);
              setActiveTab('run');
            }}
          />
        </TabsContent>
      </Tabs>
    </div>
  );
}

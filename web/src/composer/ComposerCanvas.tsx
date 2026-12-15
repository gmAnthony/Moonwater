import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  GripHorizontal,
  Link2,
  Plus,
  Trash2,
  X,
} from 'lucide-react';
import type { Catalog, ToolVersion } from '../catalog/types.ts';
import { Mono } from '../components/design.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import { cn } from '../lib/utils.ts';
import type { ByoWasmModule } from './byoWasm.ts';
import type { ComposerDataFlowPlan, FlowSimulationState } from './dataFlowPlan.ts';
import { formatShortLabel, portFormatBadge } from './formats.ts';
import {
  CUSTOM_STEP_HEADER_HEIGHT,
  INPUT_NODE_HEIGHT,
  INPUT_NODE_WIDTH,
  PORT_ROW_HEIGHT,
  STEP_HEADER_HEIGHT,
  STEP_NODE_WIDTH,
  inputOutputAnchor,
  makeInputEdgeId,
  makeStepEdgeId,
  resolveStepTool,
  stepInputAnchor,
  stepNodeHeight,
  stepOutputAnchor,
} from './model.ts';
import type {
  ComposerEdge,
  ComposerGraph,
  ComposerSelection,
  ComposerValidationResult,
} from './types.ts';

type WireOrigin =
  | { kind: 'input'; inputId: string; x: number; y: number }
  | { kind: 'step'; stepId: string; portName: string; x: number; y: number };

type DragState = {
  kind: 'input' | 'step';
  id: string;
  pointerId: number;
  startClientX: number;
  startClientY: number;
  originX: number;
  originY: number;
};

function bezierPath(x1: number, y1: number, x2: number, y2: number): string {
  const dx = Math.max(56, Math.min(180, Math.abs(x2 - x1) * 0.5));
  const c1x = x1 + dx;
  const c2x = x2 - dx;
  return `M ${x1} ${y1} C ${c1x} ${y1}, ${c2x} ${y2}, ${x2} ${y2}`;
}

function bezierPoint(x1: number, y1: number, x2: number, y2: number, t: number): { x: number; y: number } {
  const dx = Math.max(56, Math.min(180, Math.abs(x2 - x1) * 0.5));
  const c1x = x1 + dx;
  const c2x = x2 - dx;
  const clamped = Math.max(0, Math.min(1, t));
  const u = 1 - clamped;
  const x =
    u * u * u * x1
    + 3 * u * u * clamped * c1x
    + 3 * u * clamped * clamped * c2x
    + clamped * clamped * clamped * x2;
  const y =
    u * u * u * y1
    + 3 * u * u * clamped * y1
    + 3 * u * clamped * clamped * y2
    + clamped * clamped * clamped * y2;
  return { x, y };
}

export function ComposerCanvas({
  catalog,
  graph,
  validation,
  selection,
  byoModules,
  dataFlowPlan,
  simulation,
  liveRunning,
  liveActiveStepId,
  onSelect,
  onMoveNode,
  onConnectEdge,
  onRemoveEdge,
}: {
  catalog: Catalog;
  graph: ComposerGraph;
  validation: ComposerValidationResult;
  selection: ComposerSelection;
  byoModules?: ReadonlyMap<string, ByoWasmModule>;
  dataFlowPlan?: ComposerDataFlowPlan;
  simulation?: FlowSimulationState | null;
  liveRunning?: boolean;
  liveActiveStepId?: string | null;
  onSelect: (next: ComposerSelection) => void;
  onMoveNode: (kind: 'input' | 'step', id: string, x: number, y: number) => void;
  onConnectEdge: (edge: ComposerEdge) => void;
  onRemoveEdge: (edgeId: string) => void;
}) {
  const surfaceRef = useRef<HTMLDivElement | null>(null);
  const [drag, setDrag] = useState<DragState | null>(null);
  const [wiring, setWiring] = useState<WireOrigin | null>(null);
  const [cursorPos, setCursorPos] = useState<{ x: number; y: number } | null>(null);
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);

  // Accessible quick-connect form state
  const [quickSource, setQuickSource] = useState('');
  const [quickTarget, setQuickTarget] = useState('');

  const toolByStepId = useMemo(() => {
    const map = new Map<string, ToolVersion>();
    for (const step of graph.steps) {
      const tool = resolveStepTool(catalog, step);
      if (tool) map.set(step.id, tool);
    }
    return map;
  }, [catalog, graph.steps]);

  const inputById = useMemo(
    () => new Map(graph.inputs.map((inp) => [inp.id, inp])),
    [graph.inputs],
  );
  const stepById = useMemo(
    () => new Map(graph.steps.map((step) => [step.id, step])),
    [graph.steps],
  );

  const errorNodeIds = useMemo(() => {
    const set = new Set<string>();
    for (const err of validation.errors) {
      if (err.nodeId) set.add(err.nodeId);
    }
    return set;
  }, [validation.errors]);

  const sinkSet = useMemo(() => new Set(validation.sinkStepIds), [validation.sinkStepIds]);

  const boundPortKeys = useMemo(() => {
    const set = new Set<string>();
    for (const edge of graph.edges) {
      set.add(`${edge.toStepId}.${edge.toPort}`);
    }
    return set;
  }, [graph.edges]);

  // Cancel active wire on Escape key.
  useEffect(() => {
    if (!wiring) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setWiring(null);
        setCursorPos(null);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [wiring]);

  // Compute canvas bounding box so large multi-port DAGs scroll cleanly without clipping.
  const canvasSize = useMemo(() => {
    let maxX = 820;
    let maxY = 420;
    for (const inp of graph.inputs) {
      maxX = Math.max(maxX, inp.x + INPUT_NODE_WIDTH + 80);
      maxY = Math.max(maxY, inp.y + INPUT_NODE_HEIGHT + 80);
    }
    for (const step of graph.steps) {
      const h = stepNodeHeight(toolByStepId.get(step.id), Boolean(step.customArtifact));
      maxX = Math.max(maxX, step.x + STEP_NODE_WIDTH + 80);
      maxY = Math.max(maxY, step.y + h + 80);
    }
    return { width: maxX, height: maxY };
  }, [graph.inputs, graph.steps, toolByStepId]);

  const sourceOptions = useMemo(() => {
    const opts: { value: string; label: string }[] = [];
    for (const inp of graph.inputs) {
      opts.push({ value: `in:${inp.id}`, label: `input:${inp.id}` });
    }
    for (const step of graph.steps) {
      const tool = toolByStepId.get(step.id);
      for (const port of tool?.outputs ?? []) {
        opts.push({
          value: `step:${step.id}:${port.name}`,
          label: `${step.id}.${port.name} (${portFormatBadge(port, step.config)})`,
        });
      }
    }
    return opts;
  }, [graph.inputs, graph.steps, toolByStepId]);

  const targetOptions = useMemo(() => {
    const opts: { value: string; label: string }[] = [];
    for (const step of graph.steps) {
      const tool = toolByStepId.get(step.id);
      for (const port of tool?.inputs ?? []) {
        opts.push({
          value: `${step.id}:${port.name}`,
          label: `${step.id}.${port.name} (${portFormatBadge(port, step.config)})`,
        });
      }
    }
    return opts;
  }, [graph.steps, toolByStepId]);

  const effectiveQuickSource = sourceOptions.some((o) => o.value === quickSource)
    ? quickSource
    : (sourceOptions[0]?.value ?? '');
  const effectiveQuickTarget = targetOptions.some((o) => o.value === quickTarget)
    ? quickTarget
    : (targetOptions[0]?.value ?? '');

  function handleQuickConnect() {
    if (!effectiveQuickSource || !effectiveQuickTarget) return;
    const [toStepId, toPort] = effectiveQuickTarget.split(':');
    if (!toStepId || !toPort) return;

    if (effectiveQuickSource.startsWith('in:')) {
      const fromInputId = effectiveQuickSource.slice(3);
      onConnectEdge({
        id: makeInputEdgeId(fromInputId, toStepId, toPort),
        kind: 'input',
        fromInputId,
        toStepId,
        toPort,
      });
    } else if (effectiveQuickSource.startsWith('step:')) {
      const rest = effectiveQuickSource.slice(5);
      const sep = rest.indexOf(':');
      if (sep < 0) return;
      const fromStepId = rest.slice(0, sep);
      const fromPort = rest.slice(sep + 1);
      onConnectEdge({
        id: makeStepEdgeId(fromStepId, fromPort, toStepId, toPort),
        kind: 'step',
        fromStepId,
        fromPort,
        toStepId,
        toPort,
      });
    }
  }

  function startDrag(
    event: React.PointerEvent,
    kind: 'input' | 'step',
    id: string,
    originX: number,
    originY: number,
  ) {
    if (event.button !== 0) return;
    event.stopPropagation();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    onSelect({ kind, id });
    setDrag({
      kind,
      id,
      pointerId: event.pointerId,
      startClientX: event.clientX,
      startClientY: event.clientY,
      originX,
      originY,
    });
  }

  function handleDragMove(event: React.PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    const nextX = drag.originX + (event.clientX - drag.startClientX);
    const nextY = drag.originY + (event.clientY - drag.startClientY);
    onMoveNode(drag.kind, drag.id, nextX, nextY);
  }

  function endDrag(event: React.PointerEvent) {
    if (!drag || event.pointerId !== drag.pointerId) return;
    setDrag(null);
  }

  function handleCompleteWire(toStepId: string, toPort: string) {
    if (!wiring) return;
    if (wiring.kind === 'input') {
      onConnectEdge({
        id: makeInputEdgeId(wiring.inputId, toStepId, toPort),
        kind: 'input',
        fromInputId: wiring.inputId,
        toStepId,
        toPort,
      });
    } else {
      onConnectEdge({
        id: makeStepEdgeId(wiring.stepId, wiring.portName, toStepId, toPort),
        kind: 'step',
        fromStepId: wiring.stepId,
        fromPort: wiring.portName,
        toStepId,
        toPort,
      });
    }
    setWiring(null);
    setCursorPos(null);
  }

  function handleSurfacePointerMove(event: React.PointerEvent) {
    if (!wiring || !surfaceRef.current) return;
    const rect = surfaceRef.current.getBoundingClientRect();
    setCursorPos({
      x: event.clientX - rect.left,
      y: event.clientY - rect.top,
    });
  }

  const renderedEdges = useMemo(() => {
    return graph.edges
      .map((edge) => {
        const toStep = stepById.get(edge.toStepId);
        if (!toStep) return null;
        const toTool = toolByStepId.get(edge.toStepId);
        const end = stepInputAnchor(toStep, toTool, edge.toPort);
        let start: { x: number; y: number } | null = null;
        let label = '';

        if (edge.kind === 'input') {
          const inp = inputById.get(edge.fromInputId);
          if (!inp) return null;
          start = inputOutputAnchor(inp);
          label = `${edge.fromInputId} → ${edge.toPort}`;
        } else {
          const fromStep = stepById.get(edge.fromStepId);
          if (!fromStep) return null;
          const fromTool = toolByStepId.get(edge.fromStepId);
          start = stepOutputAnchor(fromStep, fromTool, edge.fromPort);
          label = `${edge.fromPort} → ${edge.toPort}`;
        }

        const status = validation.edgeStatusById[edge.id];
        const compatible = status ? status.compatible : true;
        return {
          edge,
          start,
          end,
          midX: (start.x + end.x) / 2,
          midY: (start.y + end.y) / 2,
          label,
          compatible,
          reason: status?.reason ?? '',
        };
      })
      .filter((item): item is NonNullable<typeof item> => item !== null);
  }, [graph.edges, inputById, stepById, toolByStepId, validation.edgeStatusById]);

  return (
    <div className="space-y-3">
      {/* Wiring mode banner */}
      {wiring ? (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-foreground/20 bg-muted/60 px-3 py-2 text-xs"
        >
          <span className="flex items-center gap-2">
            <Link2 className="size-3.5 text-foreground" />
            <span>
              Wiring from{' '}
              <Mono className="font-medium text-foreground">
                {wiring.kind === 'input' ? `input:${wiring.inputId}` : `${wiring.stepId}.${wiring.portName}`}
              </Mono>
              — click any step input port handle on the canvas to connect (or press Esc to cancel).
            </span>
          </span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-6 px-2 text-xs"
            onClick={() => {
              setWiring(null);
              setCursorPos(null);
            }}
          >
            <X className="size-3" /> Cancel wire
          </Button>
        </div>
      ) : null}

      {/* Interactive scrollable graph canvas */}
      <div
        data-testid="composer-canvas-scroll"
        className="relative overflow-auto rounded-xl border bg-background shadow-xs"
        style={{
          minHeight: '430px',
          maxHeight: '580px',
          backgroundImage: 'radial-gradient(var(--border) 1px, transparent 1px)',
          backgroundSize: '18px 18px',
        }}
        onClick={() => {
          onSelect(null);
          setWiring(null);
          setCursorPos(null);
        }}
      >
        <div
          ref={surfaceRef}
          data-testid="composer-canvas"
          className="relative select-none"
          style={{ width: canvasSize.width, height: canvasSize.height }}
          onPointerMove={handleSurfacePointerMove}
        >
          {/* Empty state overlay */}
          {graph.inputs.length === 0 && graph.steps.length === 0 ? (
            <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2 p-6 text-center">
              <p className="text-sm font-medium text-foreground">Blank recipe canvas</p>
              <p className="max-w-md text-xs text-muted-foreground">
                Add an Input Port and one or more Tool Steps from the toolbar above, or load one of the {catalog.documents.recipes.length} curated recipes to inspect and customize it offline.
              </p>
            </div>
          ) : null}

          {/* SVG Bezier Edge Layer */}
          <svg
            aria-label="Recipe dataflow edges"
            className="pointer-events-none absolute inset-0 overflow-visible"
            width={canvasSize.width}
            height={canvasSize.height}
          >
            <defs>
              <marker
                id="mw-arrow-valid"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1.5 L 8.5 5 L 0 8.5 z" fill="var(--success)" />
              </marker>
              <marker
                id="mw-arrow-invalid"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1.5 L 8.5 5 L 0 8.5 z" fill="var(--destructive)" />
              </marker>
              <marker
                id="mw-arrow-selected"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1.5 L 8.5 5 L 0 8.5 z" fill="var(--foreground)" />
              </marker>
            </defs>

            {renderedEdges.map(({ edge, start, end, label, compatible, reason }) => {
              const isSelected = selection?.kind === 'edge' && selection.id === edge.id;
              const isHovered = hoveredEdgeId === edge.id;
              const isActive = isSelected || isHovered;
              const edgeFlow = dataFlowPlan?.edgeById[edge.id];
              const isStageCut = compatible && edgeFlow?.transferMode === 'stage-cut';
              const d = bezierPath(start.x, start.y, end.x, end.y);
              const stroke = !compatible
                ? 'var(--destructive)'
                : isActive
                  ? 'var(--foreground)'
                  : 'var(--success)';
              const marker = !compatible
                ? 'url(#mw-arrow-invalid)'
                : isActive
                  ? 'url(#mw-arrow-selected)'
                  : 'url(#mw-arrow-valid)';

              return (
                <g
                  key={edge.id}
                  data-testid={`composer-edge-${edge.id}`}
                  onPointerEnter={() => setHoveredEdgeId(edge.id)}
                  onPointerLeave={() =>
                    setHoveredEdgeId((prev) => (prev === edge.id ? null : prev))
                  }
                >
                  <title>
                    {label}
                    {!compatible && reason
                      ? ` — ${reason}`
                      : edgeFlow
                        ? ` [${edgeFlow.transferMode} · ${edgeFlow.sizingHint}]`
                        : ''}
                  </title>
                  {/* Wide transparent hit area for easy selection and hover */}
                  <path
                    d={d}
                    fill="none"
                    stroke="transparent"
                    strokeWidth={16}
                    className="pointer-events-auto cursor-pointer"
                    onClick={(event) => {
                      event.stopPropagation();
                      onSelect({ kind: 'edge', id: edge.id });
                    }}
                  />
                  <path
                    d={d}
                    fill="none"
                    stroke={stroke}
                    strokeWidth={isSelected ? 2.75 : isHovered ? 2.5 : 2}
                    strokeDasharray={!compatible ? '6 4' : isStageCut ? '5 3' : undefined}
                    markerEnd={marker}
                    className="transition-colors"
                  />
                </g>
              );
            })}

            {/* Simulated byte-packet layer (shown only during structural simulation, never mixed with live telemetry) */}
            {simulation?.active && !liveRunning
              ? simulation.packets.map((pkt) => {
                  const geom = renderedEdges.find((re) => re.edge.id === pkt.edgeId);
                  if (!geom) return null;
                  const pt = bezierPoint(
                    geom.start.x,
                    geom.start.y,
                    geom.end.x,
                    geom.end.y,
                    pkt.progress,
                  );
                  return (
                    <circle
                      key={pkt.id}
                      data-testid="composer-flow-packet"
                      cx={pt.x}
                      cy={pt.y}
                      r={Math.max(2.5, 3.5 * pkt.relativeSize)}
                      fill={pkt.isSummaryEof ? 'var(--background)' : 'var(--foreground)'}
                      stroke="var(--foreground)"
                      strokeWidth={pkt.isSummaryEof ? 1.75 : 1.25}
                    />
                  );
                })
              : null}

            {/* Live draft wire while connecting */}
            {wiring && cursorPos ? (
              <path
                d={bezierPath(wiring.x, wiring.y, cursorPos.x, cursorPos.y)}
                fill="none"
                stroke="var(--foreground)"
                strokeWidth={2}
                strokeDasharray="4 4"
                opacity={0.7}
              />
            ) : null}
          </svg>

          {/* Input Port Nodes */}
          {graph.inputs.map((inp) => {
            const isSelected = selection?.kind === 'input' && selection.id === inp.id;
            const hasError = errorNodeIds.has(inp.id);
            const isWiringSource = wiring?.kind === 'input' && wiring.inputId === inp.id;
            return (
              <div
                key={inp.id}
                data-testid={`composer-input-node-${inp.id}`}
                style={{
                  left: inp.x,
                  top: inp.y,
                  width: INPUT_NODE_WIDTH,
                  height: INPUT_NODE_HEIGHT,
                }}
                className={cn(
                  'absolute flex flex-col justify-between rounded-xl border bg-card shadow-xs transition-shadow',
                  isSelected
                    ? 'border-foreground ring-2 ring-foreground/15'
                    : hasError
                      ? 'border-destructive/70'
                      : 'border-border hover:border-foreground/40',
                )}
                onClick={(event) => {
                  event.stopPropagation();
                  onSelect({ kind: 'input', id: inp.id });
                }}
              >
                <div
                  className="flex cursor-grab items-center justify-between gap-1.5 rounded-t-xl border-b bg-muted/45 px-3 py-1.5 active:cursor-grabbing"
                  onPointerDown={(event) => startDrag(event, 'input', inp.id, inp.x, inp.y)}
                  onPointerMove={handleDragMove}
                  onPointerUp={endDrag}
                >
                  <div className="flex min-w-0 items-center gap-1.5">
                    <GripHorizontal className="size-3.5 shrink-0 text-muted-foreground" />
                    <span className="truncate font-mono text-xs font-semibold text-foreground">
                      {inp.id}
                    </span>
                  </div>
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    input
                  </Badge>
                </div>

                <div className="flex flex-1 flex-col justify-between px-3 py-2">
                  <p className="truncate text-[11px] text-muted-foreground" title={inp.description}>
                    {inp.description || 'External input stream'}
                  </p>
                  <div className="flex flex-wrap items-center gap-1">
                    {inp.formats.length > 0 ? (
                      inp.formats.map((fmt) => (
                        <Badge key={fmt} variant="secondary" className="px-1.5 py-0 text-[10px]">
                          {formatShortLabel(fmt)}
                        </Badge>
                      ))
                    ) : (
                      <Badge variant="destructive" className="px-1.5 py-0 text-[10px]">
                        no format
                      </Badge>
                    )}
                  </div>
                </div>

                {/* Output port handle on right border */}
                <button
                  type="button"
                  data-testid={`port-out-input-${inp.id}`}
                  aria-label={`Wire from input port ${inp.id}`}
                  title={`Click to wire from input "${inp.id}"`}
                  className={cn(
                    'absolute top-1/2 -right-2.5 flex size-5 -translate-y-1/2 items-center justify-center rounded-full border bg-background shadow-xs transition-transform hover:scale-110',
                    isWiringSource
                      ? 'border-foreground bg-foreground text-background'
                      : 'border-foreground/50 text-foreground hover:border-foreground',
                  )}
                  onClick={(event) => {
                    event.stopPropagation();
                    const anchor = inputOutputAnchor(inp);
                    setWiring({ kind: 'input', inputId: inp.id, x: anchor.x, y: anchor.y });
                    setCursorPos({ x: anchor.x + 24, y: anchor.y });
                  }}
                >
                  <span className="size-1.5 rounded-full bg-current" />
                </button>
              </div>
            );
          })}

          {/* Tool Step Nodes */}
          {graph.steps.map((step) => {
            const tool = toolByStepId.get(step.id);
            const custom = step.customArtifact;
            const isCustom = Boolean(custom);
            const isSelected = selection?.kind === 'step' && selection.id === step.id;
            const hasError = errorNodeIds.has(step.id);
            const isSink = sinkSet.has(step.id);
            const isMultiInput = (tool?.inputs.length ?? 0) > 1;
            const height = stepNodeHeight(tool, isCustom);
            const headerHeight = isCustom ? CUSTOM_STEP_HEADER_HEIGHT : STEP_HEADER_HEIGHT;
            const rows = Math.max(tool?.inputs.length ?? 1, tool?.outputs.length ?? 1, 1);
            const missingByoBinary = Boolean(custom && byoModules && !byoModules.has(custom.sha256));
            const stepFlow = dataFlowPlan?.stepById[step.id];
            const stageFill =
              simulation?.active && !liveRunning
                ? (simulation.stageFillByStepId[step.id] ?? 0)
                : 0;
            const isLiveActive = Boolean(liveRunning && liveActiveStepId === step.id);

            return (
              <div
                key={step.id}
                data-testid={`composer-step-node-${step.id}`}
                style={{
                  left: step.x,
                  top: step.y,
                  width: STEP_NODE_WIDTH,
                  height,
                }}
                className={cn(
                  'absolute flex flex-col rounded-xl border bg-card shadow-xs transition-shadow',
                  isSelected
                    ? 'border-foreground ring-2 ring-foreground/15'
                    : isLiveActive
                      ? 'border-foreground/70 ring-2 ring-foreground/15'
                      : hasError
                        ? 'border-destructive/70'
                        : isCustom
                          ? 'border-warning/70 hover:border-warning'
                          : 'border-border hover:border-foreground/40',
                )}
                onClick={(event) => {
                  event.stopPropagation();
                  onSelect({ kind: 'step', id: step.id });
                }}
              >
                {/* Draggable step header */}
                <div
                  style={{ height: headerHeight }}
                  className={cn(
                    'relative flex cursor-grab flex-col justify-center gap-1 overflow-hidden rounded-t-xl border-b px-3 py-2 active:cursor-grabbing',
                    isCustom ? 'bg-warning/10 border-warning/30' : 'bg-muted/35',
                  )}
                  onPointerDown={(event) => startDrag(event, 'step', step.id, step.x, step.y)}
                  onPointerMove={handleDragMove}
                  onPointerUp={endDrag}
                >
                  <div className="flex items-center justify-between gap-1.5">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <GripHorizontal className="size-3.5 shrink-0 text-muted-foreground" />
                      <span className="truncate font-mono text-xs font-semibold text-foreground">
                        {step.id}
                      </span>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      {stepFlow ? (
                        <Badge
                          variant="outline"
                          data-testid={`composer-step-wave-${step.id}`}
                          title={`Wave ${stepFlow.waveIndex} · ${stepFlow.memoryClass} · ${stepFlow.volumeProfile} (${stepFlow.computeWeight})`}
                          className="px-1.5 py-0 font-mono text-[10px]"
                        >
                          W{stepFlow.waveIndex}
                        </Badge>
                      ) : null}
                      {!isCustom && isMultiInput ? (
                        <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                          abi-v2
                        </Badge>
                      ) : null}
                      {isSink ? (
                        <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                          sink
                        </Badge>
                      ) : null}
                      {hasError ? (
                        <AlertTriangle
                          aria-label={`Step ${step.id} has validation errors`}
                          className="size-3.5 text-destructive"
                        />
                      ) : isCustom ? (
                        <AlertTriangle
                          aria-label={`Step ${step.id} is user-supplied unverified WASM`}
                          className="size-3.5 text-warning"
                        />
                      ) : (
                        <CheckCircle2
                          aria-label={`Step ${step.id} is valid`}
                          className="size-3.5 text-success"
                        />
                      )}
                    </div>
                  </div>
                  {custom ? (
                    <>
                      <div className="flex items-center gap-1">
                        <Badge
                          variant="warning"
                          data-testid={`composer-byo-badge-${step.id}`}
                          className="px-1.5 py-0 text-[10px]"
                        >
                          User-supplied WASM · unverified
                        </Badge>
                      </div>
                      <div className="flex items-center justify-between gap-1.5 font-mono text-[10px] text-muted-foreground">
                        <span className="truncate" title={custom.sha256}>
                          sha256:{custom.sha256.slice(0, 10)}
                        </span>
                        <span className="shrink-0 text-foreground/80">
                          {missingByoBinary ? 'select .wasm' : custom.abi}
                        </span>
                      </div>
                    </>
                  ) : (
                    <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
                      <span className="truncate font-medium text-foreground/85">
                        {tool?.name ?? step.toolRef.id}
                      </span>
                      <span className="shrink-0 font-mono text-[10px]">{step.toolRef.version}</span>
                    </div>
                  )}
                  {stageFill > 0 ? (
                    <div
                      data-testid={`composer-stage-fill-${step.id}`}
                      aria-hidden="true"
                      style={{ width: `${Math.round(stageFill * 100)}%` }}
                      className="pointer-events-none absolute right-0 bottom-0 left-0 h-0.5 bg-foreground/60 transition-all"
                    />
                  ) : null}
                </div>

                {/* Ports area */}
                <div className="relative flex-1 px-3 pt-3">
                  {Array.from({ length: rows }).map((_, rowIndex) => {
                    const inPort = tool?.inputs[rowIndex];
                    const outPort = tool?.outputs[rowIndex];
                    const inBound = inPort ? boundPortKeys.has(`${step.id}.${inPort.name}`) : false;
                    const portRole = inPort ? stepFlow?.portRoles[inPort.name] : undefined;
                    const portRoleShort =
                      portRole === 'materialize-index'
                        ? 'index'
                        : portRole === 'materialize-all'
                          ? 'buffer'
                          : portRole
                            ? 'stream'
                            : null;
                    const isWiringFromOut =
                      outPort
                      && wiring?.kind === 'step'
                      && wiring.stepId === step.id
                      && wiring.portName === outPort.name;

                    return (
                      <div
                        key={rowIndex}
                        style={{ height: PORT_ROW_HEIGHT }}
                        className="relative flex items-center justify-between gap-2 text-[11px]"
                      >
                        {/* Input port handle & label */}
                        {inPort ? (
                          <div className="flex min-w-0 items-center gap-1.5">
                            <button
                              type="button"
                              data-testid={`port-in-${step.id}-${inPort.name}`}
                              aria-label={`Connect into ${step.id}.${inPort.name}`}
                              title={
                                wiring
                                  ? `Click to connect wire into ${step.id}.${inPort.name}`
                                  : `Input port ${inPort.name} (${inPort.semanticContractRef})`
                              }
                              className={cn(
                                'absolute -left-[22px] flex size-5 items-center justify-center rounded-full border bg-background shadow-xs transition-transform',
                                wiring
                                  ? 'scale-110 border-foreground bg-accent text-foreground ring-2 ring-foreground/20'
                                  : inBound
                                    ? 'border-success text-success'
                                    : 'border-destructive/70 text-destructive',
                              )}
                              onClick={(event) => {
                                event.stopPropagation();
                                if (wiring) {
                                  handleCompleteWire(step.id, inPort.name);
                                } else {
                                  onSelect({ kind: 'step', id: step.id });
                                }
                              }}
                            >
                              <span className="size-1.5 rounded-full bg-current" />
                            </button>
                            <span className="truncate font-mono text-foreground">{inPort.name}</span>
                            <span className="shrink-0 rounded bg-muted px-1 py-0.5 font-mono text-[9px] text-muted-foreground">
                              {portFormatBadge(inPort, step.config)}
                            </span>
                            {portRoleShort ? (
                              <span
                                title={`Port role: ${portRole}`}
                                className="shrink-0 rounded border border-border/80 bg-background px-1 py-0 font-mono text-[9px] text-muted-foreground"
                              >
                                {portRoleShort}
                              </span>
                            ) : null}
                          </div>
                        ) : (
                          <span />
                        )}

                        {/* Output port label & handle */}
                        {outPort ? (
                          <div className="flex min-w-0 items-center gap-1.5">
                            <span className="shrink-0 rounded bg-muted px-1 py-0.5 font-mono text-[9px] text-muted-foreground">
                              {portFormatBadge(outPort, step.config)}
                            </span>
                            <span className="truncate font-mono text-foreground">{outPort.name}</span>
                            <button
                              type="button"
                              data-testid={`port-out-${step.id}-${outPort.name}`}
                              aria-label={`Wire from ${step.id}.${outPort.name}`}
                              title={`Click to wire from ${step.id}.${outPort.name}`}
                              className={cn(
                                'absolute -right-[22px] flex size-5 items-center justify-center rounded-full border bg-background shadow-xs transition-transform hover:scale-110',
                                isWiringFromOut
                                  ? 'border-foreground bg-foreground text-background'
                                  : 'border-foreground/50 text-foreground hover:border-foreground',
                              )}
                              onClick={(event) => {
                                event.stopPropagation();
                                const anchor = stepOutputAnchor(step, tool, outPort.name);
                                setWiring({
                                  kind: 'step',
                                  stepId: step.id,
                                  portName: outPort.name,
                                  x: anchor.x,
                                  y: anchor.y,
                                });
                                setCursorPos({ x: anchor.x + 24, y: anchor.y });
                              }}
                            >
                              <span className="size-1.5 rounded-full bg-current" />
                            </button>
                          </div>
                        ) : (
                          <span />
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            );
          })}

          {/* Compact edge midpoint controls rendered above cards (z-20) so they never clip.
              At rest: clean wire only for valid edges, stationary 20px warning badge for mismatches.
              On hover or selection: compact 20px circular disconnect button (beside the warning
              badge on incompatible edges so clicking the warning never accidentally deletes the edge). */}
          {renderedEdges.map(({ edge, midX, midY, label, compatible, reason }) => {
            const isSelected = selection?.kind === 'edge' && selection.id === edge.id;
            const isHovered = hoveredEdgeId === edge.id;
            const showDisconnect = isSelected || isHovered;
            if (!showDisconnect && compatible) return null;

            return (
              <div
                key={`midpoint-${edge.id}`}
                style={{ left: midX, top: midY }}
                className="pointer-events-auto absolute z-20 -translate-x-1/2 -translate-y-1/2"
                onPointerEnter={() => setHoveredEdgeId(edge.id)}
                onPointerLeave={() =>
                  setHoveredEdgeId((prev) => (prev === edge.id ? null : prev))
                }
              >
                {!compatible ? (
                  <div className="relative flex items-center">
                    <button
                      type="button"
                      data-testid={`composer-edge-warning-${edge.id}`}
                      aria-label={`Incompatible edge ${label}`}
                      title={`${label}: ${reason || 'Incompatible formats'}`}
                      className={cn(
                        'flex size-5 items-center justify-center rounded-full border border-destructive bg-background text-destructive shadow-xs transition-transform hover:scale-110',
                        isSelected && 'ring-2 ring-destructive/30',
                      )}
                      onClick={(event) => {
                        event.stopPropagation();
                        onSelect({ kind: 'edge', id: edge.id });
                      }}
                    >
                      <AlertTriangle className="size-2.5" />
                    </button>
                    {showDisconnect ? (
                      <button
                        type="button"
                        data-testid={`composer-edge-remove-${edge.id}`}
                        aria-label={`Remove edge ${label}`}
                        title={`Disconnect ${label}${reason ? ` (${reason})` : ''}`}
                        className="absolute top-0 left-full ml-1 flex size-5 items-center justify-center rounded-full border border-destructive bg-background text-destructive shadow-xs transition-colors hover:bg-destructive hover:text-destructive-foreground"
                        onClick={(event) => {
                          event.stopPropagation();
                          setHoveredEdgeId(null);
                          onRemoveEdge(edge.id);
                        }}
                      >
                        <X className="size-3" />
                      </button>
                    ) : null}
                  </div>
                ) : (
                  <button
                    type="button"
                    data-testid={`composer-edge-remove-${edge.id}`}
                    aria-label={`Remove edge ${label}`}
                    title={`Disconnect ${label}`}
                    className="flex size-5 items-center justify-center rounded-full border border-foreground/70 bg-background text-foreground shadow-xs transition-colors hover:border-destructive hover:bg-destructive hover:text-destructive-foreground"
                    onClick={(event) => {
                      event.stopPropagation();
                      setHoveredEdgeId(null);
                      onRemoveEdge(edge.id);
                    }}
                  >
                    <X className="size-3" />
                  </button>
                )}
              </div>
            );
          })}
        </div>
      </div>

      {/* Accessible Quick-Connect Edge Bar + Edge List */}
      <div className="rounded-lg border bg-muted/20 p-3 space-y-2.5">
        <div className="flex flex-wrap items-end gap-2">
          <div className="min-w-[12rem] flex-1">
            <label htmlFor="composer-wire-source" className="mb-1 block text-xs font-medium text-muted-foreground">
              Connect from (input or step output)
            </label>
            <NativeSelect
              id="composer-wire-source"
              aria-label="Edge source port"
              className="h-8 bg-background text-xs"
              value={effectiveQuickSource}
              disabled={sourceOptions.length === 0}
              onChange={(event) => setQuickSource(event.target.value)}
            >
              {sourceOptions.length === 0 ? (
                <option value="">Add an input or step first</option>
              ) : (
                sourceOptions.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))
              )}
            </NativeSelect>
          </div>

          <ArrowRight aria-hidden="true" className="mb-2 hidden size-4 text-muted-foreground sm:block" />

          <div className="min-w-[12rem] flex-1">
            <label htmlFor="composer-wire-target" className="mb-1 block text-xs font-medium text-muted-foreground">
              To step input port
            </label>
            <NativeSelect
              id="composer-wire-target"
              aria-label="Edge target port"
              className="h-8 bg-background text-xs"
              value={effectiveQuickTarget}
              disabled={targetOptions.length === 0}
              onChange={(event) => setQuickTarget(event.target.value)}
            >
              {targetOptions.length === 0 ? (
                <option value="">Add a tool step first</option>
              ) : (
                targetOptions.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))
              )}
            </NativeSelect>
          </div>

          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-8"
            disabled={!effectiveQuickSource || !effectiveQuickTarget}
            onClick={handleQuickConnect}
          >
            <Plus className="size-3.5" /> Connect edge
          </Button>
        </div>

        {graph.edges.length > 0 ? (
          <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
            <span className="text-xs text-muted-foreground">Wired edges:</span>
            {graph.edges.map((edge) => {
              const status = validation.edgeStatusById[edge.id];
              const compatible = status ? status.compatible : true;
              const edgeLabel =
                edge.kind === 'input'
                  ? `input:${edge.fromInputId} → ${edge.toStepId}.${edge.toPort}`
                  : `${edge.fromStepId}.${edge.fromPort} → ${edge.toStepId}.${edge.toPort}`;
              return (
                <span
                  key={edge.id}
                  className={cn(
                    'inline-flex items-center gap-1 rounded-md border px-2 py-0.5 font-mono text-[11px]',
                    compatible
                      ? 'border-border bg-background text-foreground'
                      : 'border-destructive/50 bg-destructive/5 text-destructive',
                  )}
                >
                  <button
                    type="button"
                    className="hover:underline"
                    onClick={() => onSelect({ kind: 'edge', id: edge.id })}
                  >
                    {edgeLabel}
                  </button>
                  <button
                    type="button"
                    aria-label={`Delete edge ${edgeLabel}`}
                    className="rounded p-0.5 text-muted-foreground hover:text-destructive"
                    onClick={() => onRemoveEdge(edge.id)}
                  >
                    <Trash2 className="size-3" />
                  </button>
                </span>
              );
            })}
          </div>
        ) : null}
      </div>
    </div>
  );
}

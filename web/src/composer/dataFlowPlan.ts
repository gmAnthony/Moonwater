import { findTool } from '../catalog/model.ts';
import type {
  Catalog,
  DataFlowComputeWeight,
  DataFlowEmission,
  DataFlowMemoryClass,
  DataFlowPortRole,
  DataFlowProfile,
  DataFlowVolumeProfile,
} from '../catalog/types.ts';
import type { ByoWasmModule } from './byoWasm.ts';
import type { ComposerEdge, ComposerGraph, ComposerStepNode } from './types.ts';

export type ComposerEdgeTransferMode = 'stream' | 'stage-cut';

export type ComposerStepDataFlow = {
  stepId: string;
  waveIndex: number;
  memoryClass: DataFlowMemoryClass;
  emission: DataFlowEmission;
  volumeProfile: DataFlowVolumeProfile;
  computeWeight: DataFlowComputeWeight;
  pipelineBreaker: boolean;
  hostGuidance: string;
  portRoles: Record<string, DataFlowPortRole>;
};

export type ComposerEdgeDataFlow = {
  edgeId: string;
  transferMode: ComposerEdgeTransferMode;
  targetRole: DataFlowPortRole;
  fromWave: number;
  toWave: number;
  sizingHint: string;
};

export type ComposerWaveSummary = {
  waveIndex: number;
  stepIds: string[];
  edgeIds: string[];
};

export type ComposerDataFlowPlan = {
  numWaves: number;
  hasCycle: boolean;
  stepById: Record<string, ComposerStepDataFlow>;
  edgeById: Record<string, ComposerEdgeDataFlow>;
  waves: ComposerWaveSummary[];
};

export type FlowPacket = {
  id: string;
  edgeId: string;
  progress: number;
  relativeSize: number;
  isSummaryEof?: boolean;
};

export type FlowSimulationState = {
  active: boolean;
  playing: boolean;
  tick: number;
  waveTick: number;
  currentWave: number;
  numWaves: number;
  packets: FlowPacket[];
  stageFillByStepId: Record<string, number>;
  completedWaves: number[];
  completed: boolean;
  nextPacketSeq: number;
};

const STREAM_CHUNKS_HINT = '256 KiB stream chunks · lockstep single-pass';

function resolveStepProfile(
  catalog: Catalog,
  step: ComposerStepNode,
  byoModules?: ReadonlyMap<string, ByoWasmModule>,
): DataFlowProfile {
  if (step.customArtifact) {
    const mod = byoModules?.get(step.customArtifact.sha256);
    const streams =
      step.customArtifact.abi === 'moonwater-stream-v1'
      || Boolean(mod?.supportsStreaming);
    const ports = step.customArtifact.inputPorts;
    return {
      memoryClass: streams ? 'O(1)-streaming' : 'full-reference-or-sort',
      inputPorts: ports.map((port, idx) => ({
        port,
        role:
          streams && idx === ports.length - 1
            ? 'stream-probe'
            : streams
              ? 'lockstep-stream'
              : 'materialize-all',
      })),
      emission: streams ? 'incremental-records' : 'summary-at-finish',
      pipelineBreaker: !streams,
      volumeProfile: 'preserving',
      computeWeight: 'light',
      hostGuidance: streams
        ? 'User-supplied moonwater-stream-v1 module; fed bounded 256 KiB chunks when placed in a compatible stream wave.'
        : 'User-supplied batch module; forces a StageCut barrier so its full input is materialized before invocation.',
    };
  }

  const tool = findTool(catalog, step.toolRef.id, step.toolRef.version);
  const doc = tool
    ? (catalog.documents?.documentation ?? []).find((item) => item.id === tool.documentationRef)
    : undefined;
  if (doc?.dataFlow) {
    return doc.dataFlow;
  }

  const inputPorts = tool?.inputs.map((port, idx) => ({
    port: port.name,
    role: (tool.inputs.length <= 1 || idx === tool.inputs.length - 1
      ? 'stream-probe'
      : 'materialize-index') as DataFlowPortRole,
  })) ?? [{ port: 'input', role: 'stream-probe' as DataFlowPortRole }];

  return {
    memoryClass: 'O(1)-streaming',
    inputPorts,
    emission: 'incremental-records',
    pipelineBreaker: false,
    volumeProfile: 'preserving',
    computeWeight: 'light',
    hostGuidance: 'Streams bounded chunks cleanly across compatible neighbors.',
  };
}

function defaultPortRole(profile: DataFlowProfile, toPort: string): DataFlowPortRole {
  const matched = profile.inputPorts.find((p) => p.port === toPort);
  if (matched) return matched.role;
  return profile.pipelineBreaker ? 'materialize-all' : 'stream-probe';
}

export function planComposerDataFlow(
  catalog: Catalog,
  graph: ComposerGraph,
  byoModules?: ReadonlyMap<string, ByoWasmModule>,
): ComposerDataFlowPlan {
  const n = graph.steps.length;
  const stepIndexById = new Map<string, number>();
  for (let i = 0; i < n; i += 1) {
    stepIndexById.set(graph.steps[i].id, i);
  }

  const profiles = graph.steps.map((step) => resolveStepProfile(catalog, step, byoModules));

  // Kahn's topological sort guarded against partial/cyclic canvas graphs.
  const inDegree = new Array<number>(n).fill(0);
  const adj: number[][] = Array.from({ length: n }, () => []);
  for (const edge of graph.edges) {
    if (edge.kind !== 'step') continue;
    const u = stepIndexById.get(edge.fromStepId);
    const v = stepIndexById.get(edge.toStepId);
    if (u === undefined || v === undefined || u === v) continue;
    adj[u].push(v);
    inDegree[v] += 1;
  }

  const queue: number[] = [];
  for (let i = 0; i < n; i += 1) {
    if (inDegree[i] === 0) queue.push(i);
  }
  const topoOrder: number[] = [];
  let qHead = 0;
  while (qHead < queue.length) {
    const u = queue[qHead++];
    topoOrder.push(u);
    for (const v of adj[u]) {
      inDegree[v] -= 1;
      if (inDegree[v] === 0) queue.push(v);
    }
  }

  const hasCycle =
    topoOrder.length < n
    || graph.edges.some((e) => e.kind === 'step' && e.fromStepId === e.toStepId);

  if (topoOrder.length < n) {
    const seen = new Set(topoOrder);
    for (let i = 0; i < n; i += 1) {
      if (!seen.has(i)) topoOrder.push(i);
    }
  }

  const topoRankByIdx = new Array<number>(n).fill(0);
  for (let r = 0; r < topoOrder.length; r += 1) {
    topoRankByIdx[topoOrder[r]] = r;
  }

  type InternalStepEdge = {
    edge: ComposerEdge;
    fromIdx: number;
    toIdx: number;
  };
  const stepEdges: InternalStepEdge[] = [];
  const incomingByIdx: number[][] = Array.from({ length: n }, () => []);
  const outgoingByIdx: number[][] = Array.from({ length: n }, () => []);

  for (const edge of graph.edges) {
    if (edge.kind !== 'step') continue;
    const u = stepIndexById.get(edge.fromStepId);
    const v = stepIndexById.get(edge.toStepId);
    if (u === undefined || v === undefined) continue;
    if (topoRankByIdx[u] >= topoRankByIdx[v]) {
      // Back-edge or self-loop in cyclic draft: never stream-fuse.
      continue;
    }
    const ei = stepEdges.length;
    stepEdges.push({ edge, fromIdx: u, toIdx: v });
    incomingByIdx[v].push(ei);
    outgoingByIdx[u].push(ei);
  }

  const edgeKinds: ComposerEdgeTransferMode[] = new Array(stepEdges.length).fill('stage-cut');
  for (let toIdx = 0; toIdx < n; toIdx += 1) {
    const profile = profiles[toIdx];
    const sortedIn = [...incomingByIdx[toIdx]].sort((a, b) => {
      const ea = stepEdges[a].edge;
      const eb = stepEdges[b].edge;
      const ka = ea.kind === 'step' ? `${ea.fromStepId}:${ea.toPort}` : ea.id;
      const kb = eb.kind === 'step' ? `${eb.fromStepId}:${eb.toPort}` : eb.id;
      return ka < kb ? -1 : ka > kb ? 1 : 0;
    });
    let chosenStream = false;
    for (const ei of sortedIn) {
      const role = defaultPortRole(profile, stepEdges[ei].edge.toPort);
      if (!chosenStream && role === 'stream-probe') {
        edgeKinds[ei] = 'stream';
        chosenStream = true;
      }
    }
  }

  const waveOfIdx = new Array<number>(n).fill(0);
  for (let pass = 0; pass <= stepEdges.length; pass += 1) {
    let mixedDemoted = false;
    for (const outList of outgoingByIdx) {
      const hasCut = outList.some((ei) => edgeKinds[ei] === 'stage-cut');
      const hasStream = outList.some((ei) => edgeKinds[ei] === 'stream');
      if (hasCut && hasStream) {
        for (const ei of outList) edgeKinds[ei] = 'stage-cut';
        mixedDemoted = true;
      }
    }

    waveOfIdx.fill(0);
    for (const idx of topoOrder) {
      let w = 0;
      for (const ei of incomingByIdx[idx]) {
        const parentW = waveOfIdx[stepEdges[ei].fromIdx];
        w = Math.max(w, edgeKinds[ei] === 'stage-cut' ? parentW + 1 : parentW);
      }
      waveOfIdx[idx] = w;
    }

    for (let r = topoOrder.length - 1; r >= 0; r -= 1) {
      const u = topoOrder[r];
      const outList = outgoingByIdx[u];
      if (outList.length > 0 && outList.every((ei) => edgeKinds[ei] === 'stream')) {
        let minChildWave = Number.POSITIVE_INFINITY;
        for (const ei of outList) {
          const toW = waveOfIdx[stepEdges[ei].toIdx];
          if (toW < minChildWave) minChildWave = toW;
        }
        if (Number.isFinite(minChildWave) && minChildWave > waveOfIdx[u]) {
          waveOfIdx[u] = minChildWave;
        }
      }
    }

    let crossWaveDemoted = false;
    for (let ei = 0; ei < stepEdges.length; ei += 1) {
      if (edgeKinds[ei] === 'stream') {
        const se = stepEdges[ei];
        if (waveOfIdx[se.fromIdx] !== waveOfIdx[se.toIdx]) {
          edgeKinds[ei] = 'stage-cut';
          crossWaveDemoted = true;
        }
      }
    }

    if (!mixedDemoted && !crossWaveDemoted) break;
  }

  let maxWave = 0;
  for (const w of waveOfIdx) {
    if (w > maxWave) maxWave = w;
  }
  const numWaves = n === 0 ? 0 : maxWave + 1;

  const stepById: Record<string, ComposerStepDataFlow> = {};
  for (let i = 0; i < n; i += 1) {
    const step = graph.steps[i];
    const profile = profiles[i];
    const portRoles: Record<string, DataFlowPortRole> = {};
    for (const ip of profile.inputPorts) {
      portRoles[ip.port] = ip.role;
    }
    stepById[step.id] = {
      stepId: step.id,
      waveIndex: waveOfIdx[i],
      memoryClass: profile.memoryClass,
      emission: profile.emission,
      volumeProfile: profile.volumeProfile,
      computeWeight: profile.computeWeight,
      pipelineBreaker: profile.pipelineBreaker,
      hostGuidance: profile.hostGuidance,
      portRoles,
    };
  }

  const streamKindByStepEdgeId = new Map<string, ComposerEdgeTransferMode>();
  const stepReceivingInternalStream = new Set<string>();
  for (let ei = 0; ei < stepEdges.length; ei += 1) {
    const kind = edgeKinds[ei];
    const edge = stepEdges[ei].edge;
    streamKindByStepEdgeId.set(edge.id, kind);
    if (kind === 'stream') {
      stepReceivingInternalStream.add(edge.toStepId);
    }
  }

  const externalStreamClaimed = new Set<string>();
  const edgeById: Record<string, ComposerEdgeDataFlow> = {};
  for (const edge of graph.edges) {
    const toIdx = stepIndexById.get(edge.toStepId);
    const toProfile = toIdx !== undefined ? profiles[toIdx] : undefined;
    const targetRole: DataFlowPortRole = toProfile
      ? defaultPortRole(toProfile, edge.toPort)
      : 'materialize-all';
    const toWave = toIdx !== undefined ? waveOfIdx[toIdx] : 0;

    if (edge.kind === 'step') {
      const fromIdx = stepIndexById.get(edge.fromStepId);
      const fromWave = fromIdx !== undefined ? waveOfIdx[fromIdx] : 0;
      const transferMode = streamKindByStepEdgeId.get(edge.id) ?? 'stage-cut';
      const sizingHint =
        transferMode === 'stream'
          ? STREAM_CHUNKS_HINT
          : targetRole === 'materialize-index'
            ? 'StageCut · builds in-memory lookup index before consumer wave'
            : 'StageCut · materializes full intermediate output between waves';
      edgeById[edge.id] = {
        edgeId: edge.id,
        transferMode,
        targetRole,
        fromWave,
        toWave,
        sizingHint,
      };
    } else {
      const canStreamExternal =
        targetRole === 'stream-probe'
        && !stepReceivingInternalStream.has(edge.toStepId)
        && !externalStreamClaimed.has(edge.toStepId);
      if (canStreamExternal) {
        externalStreamClaimed.add(edge.toStepId);
      }
      const transferMode: ComposerEdgeTransferMode = canStreamExternal ? 'stream' : 'stage-cut';
      const sizingHint =
        transferMode === 'stream'
          ? '256 KiB host input chunks streamed lockstep into wave'
          : targetRole === 'materialize-index'
            ? 'Preloaded index input · materialized before probe wave streams'
            : 'Buffered external input · materialized prior to step invocation';
      edgeById[edge.id] = {
        edgeId: edge.id,
        transferMode,
        targetRole,
        fromWave: toWave,
        toWave,
        sizingHint,
      };
    }
  }

  const waves: ComposerWaveSummary[] = Array.from({ length: numWaves }, (_, waveIndex) => ({
    waveIndex,
    stepIds: [],
    edgeIds: [],
  }));
  for (const idx of topoOrder) {
    const stepId = graph.steps[idx].id;
    const w = waveOfIdx[idx];
    waves[w]?.stepIds.push(stepId);
  }
  for (const edge of graph.edges) {
    const ef = edgeById[edge.id];
    if (ef && waves[ef.toWave]) {
      waves[ef.toWave].edgeIds.push(edge.id);
    }
  }

  return {
    numWaves,
    hasCycle,
    stepById,
    edgeById,
    waves,
  };
}

export function createFlowSimulation(
  plan: ComposerDataFlowPlan,
  options?: { playing?: boolean; active?: boolean },
): FlowSimulationState {
  const stageFillByStepId: Record<string, number> = {};
  for (const stepId of Object.keys(plan.stepById)) {
    stageFillByStepId[stepId] = 0;
  }
  return {
    active: options?.active ?? false,
    playing: options?.playing ?? false,
    tick: 0,
    waveTick: 0,
    currentWave: 0,
    numWaves: Math.max(1, plan.numWaves),
    packets: [],
    stageFillByStepId,
    completedWaves: [],
    completed: false,
    nextPacketSeq: 1,
  };
}

export function resetFlowSimulation(
  plan: ComposerDataFlowPlan,
  options?: { playing?: boolean; active?: boolean },
): FlowSimulationState {
  return createFlowSimulation(plan, options);
}

const BURST_TICKS_PER_WAVE = 4;

export function stepFlowSimulation(
  state: FlowSimulationState,
  plan: ComposerDataFlowPlan,
  graph: ComposerGraph,
  deltaProgress = 0.25,
): FlowSimulationState {
  if (plan.numWaves === 0 || graph.edges.length === 0) {
    return {
      ...state,
      tick: state.tick + 1,
      packets: [],
      completed: true,
    };
  }

  // Loop cleanly from wave 0 when stepping after completion.
  let working = state.completed
    ? createFlowSimulation(plan, { active: state.active, playing: state.playing })
    : state;

  const w = Math.min(working.currentWave, plan.numWaves - 1);
  const waveStepSet = new Set(plan.waves[w]?.stepIds ?? []);
  const outgoingByStep = new Map<string, ComposerEdge[]>();
  const edgeById = new Map<string, ComposerEdge>();
  for (const edge of graph.edges) {
    edgeById.set(edge.id, edge);
    if (edge.kind === 'step') {
      const list = outgoingByStep.get(edge.fromStepId) ?? [];
      list.push(edge);
      outgoingByStep.set(edge.fromStepId, list);
    }
  }

  let nextSeq = working.nextPacketSeq;
  const stageFill = { ...working.stageFillByStepId };
  const surviving: FlowPacket[] = [];
  const spawned: FlowPacket[] = [];

  const spawnPacket = (edgeId: string, progress: number, relativeSize: number, isSummaryEof?: boolean) => {
    spawned.push({
      id: `pkt-${nextSeq++}`,
      edgeId,
      progress,
      relativeSize,
      isSummaryEof,
    });
  };

  // Emit wave w input/stage-cut bursts during ticks 0..BURST_TICKS_PER_WAVE-1.
  if (working.waveTick < BURST_TICKS_PER_WAVE) {
    for (const edge of graph.edges) {
      if (!waveStepSet.has(edge.toStepId)) continue;
      if (edge.kind === 'input') {
        spawnPacket(edge.id, 0.14, 1.0);
      } else {
        const edgeFlow = plan.edgeById[edge.id];
        if (
          working.waveTick === 0
          && edgeFlow
          && edgeFlow.transferMode === 'stage-cut'
          && edgeFlow.fromWave < w
          && (stageFill[edge.toStepId] ?? 0) < 0.999
        ) {
          spawnPacket(edge.id, 0.14, 0.9);
        }
      }
    }
  }

  // Advance existing packets and handle step-boundary propagation.
  const flushedStepInTick = new Set<string>();
  for (const pkt of working.packets) {
    const nextProgress = pkt.progress + deltaProgress;
    if (nextProgress < 0.999) {
      surviving.push({ ...pkt, progress: nextProgress });
      continue;
    }

    const arrivedEdge = edgeById.get(pkt.edgeId);
    if (!arrivedEdge) continue;
    const edgeFlow = plan.edgeById[arrivedEdge.id];
    const targetStepFlow = plan.stepById[arrivedEdge.toStepId];
    if (!targetStepFlow) continue;

    // Cross-wave stage-cut edge from wave w feeding wave > w fills target buffer.
    if (edgeFlow && edgeFlow.fromWave === w && edgeFlow.toWave > w) {
      stageFill[arrivedEdge.toStepId] = 1;
      continue;
    }

    // Pipeline-breaker / summary-at-finish step inside current wave absorbs bytes into stageFill,
    // then emits an EOF/materialized packet downstream once filled (or on wave drain).
    const isAccumulating =
      targetStepFlow.pipelineBreaker
      || targetStepFlow.emission === 'on-port-eof'
      || targetStepFlow.emission === 'summary-at-finish';

    if (isAccumulating) {
      const nextFill = Math.min(1, (stageFill[targetStepFlow.stepId] ?? 0) + 0.25);
      stageFill[targetStepFlow.stepId] = nextFill;
      if (nextFill >= 0.999 && !flushedStepInTick.has(targetStepFlow.stepId)) {
        flushedStepInTick.add(targetStepFlow.stepId);
        const outs = outgoingByStep.get(targetStepFlow.stepId) ?? [];
        for (const outEdge of outs) {
          const outFlow = plan.edgeById[outEdge.id];
          const isEof = targetStepFlow.volumeProfile === 'fixed-summary';
          if (outFlow && (outFlow.transferMode === 'stream' || outFlow.toWave > w)) {
            spawnPacket(outEdge.id, 0.08, isEof ? 0.65 : 0.95, isEof);
          }
        }
      }
      continue;
    }

    // Streaming incremental transform inside wave w: forward (with fan-out split & volume scaling).
    const outs = outgoingByStep.get(targetStepFlow.stepId) ?? [];
    if (outs.length === 0) continue;

    let outSize = pkt.relativeSize;
    if (targetStepFlow.volumeProfile === 'filtering') {
      // Keep first emitted packet and 2 out of every 3 downstream to visualize filtering.
      if (nextSeq % 3 === 0) continue;
      outSize = Math.max(0.5, pkt.relativeSize * 0.65);
    } else if (targetStepFlow.volumeProfile === 'expanding') {
      outSize = Math.min(1.45, pkt.relativeSize * 1.25);
    } else if (targetStepFlow.volumeProfile === 'fixed-summary') {
      outSize = 0.65;
    }

    for (const outEdge of outs) {
      spawnPacket(outEdge.id, 0.08, outSize);
    }
  }

  const nextWaveTick = working.waveTick + 1;
  let allPackets = [...surviving, ...spawned];

  // Ensure pipeline-breakers/stage-cuts in wave w flush cleanly if burst finished with pending fill.
  if (nextWaveTick >= BURST_TICKS_PER_WAVE && allPackets.length === 0) {
    for (const sid of plan.waves[w]?.stepIds ?? []) {
      const sf = plan.stepById[sid];
      if (!sf) continue;
      if (
        (sf.pipelineBreaker || sf.emission === 'on-port-eof' || sf.emission === 'summary-at-finish')
        && (stageFill[sid] ?? 0) > 0
        && (stageFill[sid] ?? 0) < 1
      ) {
        stageFill[sid] = 1;
        for (const outEdge of outgoingByStep.get(sid) ?? []) {
          const isEof = sf.volumeProfile === 'fixed-summary';
          spawnPacket(outEdge.id, 0.12, isEof ? 0.65 : 0.95, isEof);
        }
      }
    }
    allPackets = [...surviving, ...spawned];
  }

  const waveDrained = nextWaveTick >= BURST_TICKS_PER_WAVE && allPackets.length === 0;
  let nextWave = w;
  let completedWaves = working.completedWaves;
  let completed = false;
  let resetWaveTick = nextWaveTick;

  if (waveDrained) {
    completedWaves = completedWaves.includes(w) ? completedWaves : [...completedWaves, w];
    if (w + 1 < plan.numWaves) {
      nextWave = w + 1;
      resetWaveTick = 0;
    } else {
      completed = true;
    }
  }

  return {
    active: working.active,
    playing: working.playing,
    tick: working.tick + 1,
    waveTick: resetWaveTick,
    currentWave: nextWave,
    numWaves: plan.numWaves,
    packets: allPackets,
    stageFillByStepId: stageFill,
    completedWaves,
    completed,
    nextPacketSeq: nextSeq,
  };
}

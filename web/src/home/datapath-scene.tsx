import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { Pause, Play, RotateCcw } from 'lucide-react';
import { Button } from '../components/ui/button.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { DATAPATH_PROVENANCE, LANES, fmtMB, emptyRssBytes, rssBytes, type LaneId } from './datapath.ts';
import { LANE_Z, SLOWDOWN, X, blocksAt, cubeEdge, fileEdge, lane, laneEndS, loopS, ramSide, realMs, type Vec3 } from './datapath-scene-model.ts';
import { prefersReducedMotion, useInView } from './motion-context.ts';

/*
 * A small hand-rolled 3D renderer: orthographic projection, back-face
 * culling and painter's sort on a 2D canvas. No 3D library (Constitution
 * Article 10: no new dependencies without a recorded decision).
 */

type View = { yaw: number; pitch: number };
const DEFAULT_VIEW: View = { yaw: -0.62, pitch: 0.5 };
const PITCH_MIN = 0.22;
const PITCH_MAX = 1.25;

type Face = { pts: Vec3[]; normal: Vec3; fill: string; stroke?: string; dashed?: boolean; seeThrough?: boolean; depth?: number };
type Label = { at: Vec3; text: string; mono?: boolean; strong?: boolean; small?: boolean; align?: CanvasTextAlign; wideOnly?: boolean; dy?: number };

const grey = (l: number, a = 1) => `rgba(${l}, ${l}, ${l}, ${a})`;

/** A box's six faces; `shadeFace` picks a fill per face from its normal. */
function box(center: Vec3, size: Vec3, fill: (normal: Vec3) => string, stroke?: string): Face[] {
  const [cx, cy, cz] = center;
  const [hx, hy, hz] = [size[0] / 2, size[1] / 2, size[2] / 2];
  const v = (sx: number, sy: number, sz: number): Vec3 => [cx + sx * hx, cy + sy * hy, cz + sz * hz];
  const quads: Array<[Vec3, Vec3[]]> = [
    [[1, 0, 0], [v(1, -1, -1), v(1, 1, -1), v(1, 1, 1), v(1, -1, 1)]],
    [[-1, 0, 0], [v(-1, -1, 1), v(-1, 1, 1), v(-1, 1, -1), v(-1, -1, -1)]],
    [[0, 1, 0], [v(-1, 1, -1), v(-1, 1, 1), v(1, 1, 1), v(1, 1, -1)]],
    [[0, -1, 0], [v(-1, -1, 1), v(-1, -1, -1), v(1, -1, -1), v(1, -1, 1)]],
    [[0, 0, 1], [v(-1, -1, 1), v(1, -1, 1), v(1, 1, 1), v(-1, 1, 1)]],
    [[0, 0, -1], [v(1, -1, -1), v(-1, -1, -1), v(-1, 1, -1), v(1, 1, -1)]],
  ];
  return quads.map(([normal, pts]) => ({ pts, normal, fill: fill(normal), stroke }));
}

/** Light from above-left: top faces brightest. */
const lightOf = (n: Vec3) => (n[1] > 0 ? 1 : n[0] !== 0 ? 0.86 : n[2] !== 0 ? 0.74 : 0.6);

/** Block colour: light grey for raw bytes, ink once parsed; fades when used up. */
function blockFill(shade: number, opacity: number) {
  const base = 212 - shade * 180;
  return (n: Vec3) => grey(Math.round(Math.min(245, base * lightOf(n) + (1 - lightOf(n)) * 30 * shade)), opacity);
}

/** The input file: one cube, to the shared volume scale. */
function fileCube(): Face[] {
  const e = fileEdge();
  return box([X.file, e / 2, 0], [e, e, e], (n) => grey(Math.round(200 * lightOf(n) + 30), 0.92), grey(90, 0.6));
}

/** A lane's peak memory: a box the data runs through, its volume to the shared scale. */
function ramBox(id: LaneId): Face[] {
  const s = ramSide(id);
  const len = X.ramEnd - X.ramStart;
  return box([X.ramStart + len / 2, s / 2, LANE_Z[id]], [len, s, s], () => grey(90, 0.07), grey(30, 0.85)).map((face) => ({ ...face, seeThrough: true }));
}

/** A stage inside the memory box: a thin plate across it. */
function stagePlate(id: LaneId, x: number): Face[] {
  const s = ramSide(id);
  return box([x, s / 2, LANE_Z[id]], [0.012, s, s], () => grey(60, 0.12), grey(60, 0.35));
}

/** What a lane's program needs installed: a dashed cube, to the shared scale. */
function installedCube(id: LaneId): Face[] {
  const e = cubeEdge(lane(id).sizeBytes);
  return box([X.installed, e / 2, LANE_Z[id]], [e, e, e], () => grey(120, 0.04), grey(40, 0.7)).map((face) => ({ ...face, dashed: true }));
}

function staticScene(): { faces: Face[]; labels: Label[] } {
  const faces: Face[] = [...fileCube()];
  const labels: Label[] = [{ at: [X.file, fileEdge() + 0.12, 0], text: `FASTQ file · ${fmtMB(DATAPATH_PROVENANCE.inputBytes)}`, strong: true }];
  const laneDepth = 1.5;
  for (const l of LANES) {
    const z = LANE_Z[l.id];
    faces.push({
      pts: [
        [X.ramStart - 0.2, 0, z - laneDepth / 2],
        [X.ramStart - 0.2, 0, z + laneDepth / 2],
        [X.installed + 0.8, 0, z + laneDepth / 2],
        [X.installed + 0.8, 0, z - laneDepth / 2],
      ],
      normal: [0, 1, 0],
      fill: grey(245),
      depth: -1e3,
    });
    faces.push(...ramBox(l.id), ...installedCube(l.id));
    for (const x of X.stages) faces.push(...stagePlate(l.id, x));
    const top = ramSide(l.id);
    labels.push(
      { at: [X.ramStart - 0.2, 0.02, z + laneDepth / 2 - 0.12], text: l.label, strong: true, align: 'left' },
      { at: [X.ramStart - 0.2, 0.02, z + laneDepth / 2 - 0.12], text: `RAM ${fmtMB(rssBytes(l))} peak`, mono: true, align: 'left', dy: 15 },
      { at: [X.installed, cubeEdge(l.sizeBytes) + 0.1, z], text: `installed ${fmtMB(l.sizeBytes)}`, mono: true, wideOnly: true },
    );
    l.stages.forEach((stage, i) => labels.push({ at: [X.stages[i], top + 0.1, z], text: `${i + 1} ${stage.label}`, mono: true, wideOnly: true, small: true }));
  }
  return { faces, labels };
}

const STATIC = staticScene();
const STAGE_HEADS = ['1 · Buffer', '2 · Parse', '3 · Compute', '4 · Kept'];

function project(p: Vec3, view: View) {
  const cyaw = Math.cos(view.yaw);
  const syaw = Math.sin(view.yaw);
  const cp = Math.cos(view.pitch);
  const sp = Math.sin(view.pitch);
  const x = p[0] - 1.9;
  const xr = x * cyaw + p[2] * syaw;
  const zr = -x * syaw + p[2] * cyaw;
  return { x: xr, y: p[1] * cp - zr * sp, depth: p[1] * sp + zr * cp };
}

function facesViewer(n: Vec3, view: View) {
  return project([n[0] + 1.9, n[1], n[2]], view).depth > 1e-6;
}

function draw(canvas: HTMLCanvasElement, view: View, t: number) {
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth;
  const h = canvas.clientHeight;
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const scale = Math.min(w / (w < 640 ? 8.6 : 7.8), h / 4.6);
  const cx = w / 2;
  const cy = h / 2 + scale * 0.15;
  const toScreen = (p: Vec3) => {
    const q = project(p, view);
    return { sx: cx + q.x * scale, sy: cy - q.y * scale, depth: q.depth };
  };

  const faces: Face[] = [...STATIC.faces];
  for (const l of LANES) {
    for (const b of blocksAt(l.id, t)) faces.push(...box(b.center, [b.size, b.size, b.size], blockFill(b.shade, b.opacity)));
  }

  const drawn = faces
    .filter((face) => face.depth !== undefined || face.dashed || face.seeThrough || facesViewer(face.normal, view))
    .map((face) => {
      const pts = face.pts.map(toScreen);
      const depth = face.depth ?? pts.reduce((sum, p) => sum + p.depth, 0) / pts.length;
      return { face, pts, depth };
    })
    .sort((a, b) => a.depth - b.depth);

  ctx.lineJoin = 'round';
  for (const { face, pts } of drawn) {
    ctx.beginPath();
    pts.forEach((p, i) => (i === 0 ? ctx.moveTo(p.sx, p.sy) : ctx.lineTo(p.sx, p.sy)));
    ctx.closePath();
    ctx.fillStyle = face.fill;
    ctx.fill();
    if (face.stroke) {
      ctx.strokeStyle = face.stroke;
      ctx.lineWidth = face.dashed ? 1 : 0.75;
      ctx.setLineDash(face.dashed ? [4, 3] : []);
      ctx.stroke();
    }
  }

  const style = getComputedStyle(canvas);
  const sans = style.getPropertyValue('--font-sans').trim() || 'sans-serif';
  const mono = style.getPropertyValue('--font-mono').trim() || 'monospace';
  ctx.textBaseline = 'alphabetic';
  for (const label of STATIC.labels) {
    if (label.wideOnly && w < 640) continue;
    const p = toScreen(label.at);
    ctx.font = label.strong ? `500 13px ${sans}` : `${label.small ? 10 : 11}px ${label.mono ? mono : sans}`;
    ctx.fillStyle = label.strong ? '#0a0a0a' : '#6b6b6b';
    ctx.textAlign = label.align ?? 'center';
    ctx.lineWidth = 4;
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.9)';
    ctx.strokeText(label.text, p.sx, p.sy + (label.dy ?? 0));
    ctx.fillText(label.text, p.sx, p.sy + (label.dy ?? 0));
  }
}

const fmtMs = (ms: number) => ms.toFixed(0).padStart(3, '\u2007');

/**
 * The same FASTQ summary run by Moonwater, plain Python and Biopython, as
 * gray blocks moving through each program. Drag (or use the arrow keys) to
 * turn it.
 */
export function DataPathScene() {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const clockRefs = useRef<Record<LaneId, HTMLSpanElement | null>>({ moonwater: null, python: null, biopython: null });
  const view = useRef<View>({ ...DEFAULT_VIEW });
  const time = useRef(laneEndS('moonwater'));
  const drag = useRef<{ x: number; y: number; id: number; pointer: string } | null>(null);
  const [wrapRef, inView] = useInView<HTMLDivElement>();
  // With reduced motion the scene starts paused on a representative frame.
  const [paused, setPaused] = useState(prefersReducedMotion);
  const playing = inView && !paused;
  const started = useRef(false);
  const [visible, setVisible] = useState(true);

  const render = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    draw(canvas, view.current, time.current);
    for (const l of LANES) {
      const node = clockRefs.current[l.id];
      if (node) node.textContent = fmtMs(realMs(l.id, time.current));
    }
  }, []);

  // Pause off-screen and in background tabs.
  useEffect(() => {
    const node = wrapRef.current;
    if (!node || typeof IntersectionObserver === 'undefined') return undefined;
    const observer = new IntersectionObserver((entries) => setVisible(entries.some((e) => e.isIntersecting)));
    observer.observe(node);
    return () => observer.disconnect();
  }, [wrapRef]);

  useEffect(() => {
    render();
    if (!playing || !visible) return undefined;
    if (!started.current) {
      started.current = true;
      time.current = 0;
    }
    let frame = 0;
    let last = performance.now();
    const tick = (now: number) => {
      if (!document.hidden) time.current = (time.current + Math.min(0.1, (now - last) / 1000)) % loopS();
      last = now;
      render();
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [playing, visible, render]);

  useEffect(() => {
    const onResize = () => render();
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [render]);

  const turn = (dYaw: number, dPitch: number) => {
    view.current = { yaw: view.current.yaw + dYaw, pitch: Math.max(PITCH_MIN, Math.min(PITCH_MAX, view.current.pitch + dPitch)) };
    if (!playing) render();
  };

  const onPointerDown = (e: PointerEvent<HTMLCanvasElement>) => {
    drag.current = { x: e.clientX, y: e.clientY, id: e.pointerId, pointer: e.pointerType };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onPointerMove = (e: PointerEvent<HTMLCanvasElement>) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    // On touch, vertical drags scroll the page; only horizontal drags turn the scene.
    turn((e.clientX - d.x) * 0.008, d.pointer === 'touch' ? 0 : (e.clientY - d.y) * 0.006);
    drag.current = { ...d, x: e.clientX, y: e.clientY };
  };
  const onPointerUp = () => {
    drag.current = null;
  };
  const onKeyDown = (e: KeyboardEvent<HTMLCanvasElement>) => {
    const step = { ArrowLeft: [-0.12, 0], ArrowRight: [0.12, 0], ArrowUp: [0, -0.08], ArrowDown: [0, 0.08] }[e.key];
    if (!step) return;
    e.preventDefault();
    turn(step[0], step[1]);
  };

  const summary = LANES.map((l) => `${l.label}: ${Math.round(l.medianMs)} ms, ${fmtMB(l.sizeBytes)} installed, ${l.how}`).join('; ');

  return (
    <div ref={wrapRef} className="space-y-4">
      <canvas
        ref={canvasRef}
        tabIndex={0}
        role="img"
        aria-label={`Gray blocks of FASTQ data moving through three programs that compute the same summary. ${summary}. Drag or use the arrow keys to turn the view.`}
        className="mw-scene block h-[18rem] w-full cursor-grab touch-pan-y rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring active:cursor-grabbing sm:h-[28rem]"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onKeyDown={onKeyDown}
      />
        <div className="flex flex-wrap items-center justify-between gap-3">
          <p className="mw-num text-xs text-muted-foreground">shown {SLOWDOWN}× slower</p>
        <div className="flex gap-2">
          <Button variant="outline" size="sm" onClick={() => setPaused((p) => !p)} aria-pressed={playing}>
            {playing ? <Pause aria-hidden="true" /> : <Play aria-hidden="true" />}
            {playing ? 'Pause' : 'Play'}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              view.current = { ...DEFAULT_VIEW };
              time.current = 0;
              render();
            }}
          >
            <RotateCcw aria-hidden="true" />
            Restart
          </Button>
          </div>
        </div>
      <div className="overflow-x-auto">
        <Table className="mw-table w-full text-sm whitespace-nowrap sm:w-auto">
          <TableHeader>
            <TableRow>
              <TableHead>Program</TableHead>
              <TableHead className="text-right">Time, ms</TableHead>
              <TableHead className="text-right">Peak RAM</TableHead>
              <TableHead className="text-right">On an empty file</TableHead>
              <TableHead className="text-right">Installed</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {LANES.map((l) => (
              <TableRow key={l.id}>
                <TableCell className={l.id === 'moonwater' ? 'font-medium' : undefined}>{l.label}</TableCell>
                <TableCell className="mw-num text-right">
                  <span ref={(node) => { clockRefs.current[l.id] = node; }} /> <span className="text-muted-foreground">/ {Math.round(l.medianMs)}</span>
                </TableCell>
                <TableCell className="mw-num text-right">{fmtMB(rssBytes(l))}</TableCell>
                <TableCell className="mw-num text-right text-muted-foreground">{fmtMB(emptyRssBytes(l))}</TableCell>
                <TableCell className="mw-num text-right">{fmtMB(l.sizeBytes)}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <div className="overflow-x-auto">
        <Table className="mw-table w-full text-sm">
          <TableHeader>
            <TableRow>
              <TableHead>Where the data goes</TableHead>
              {STAGE_HEADS.map((h) => (
                <TableHead key={h}>{h}</TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {LANES.map((l) => (
              <TableRow key={l.id}>
                <TableCell className={l.id === 'moonwater' ? 'font-medium align-top' : 'align-top'}>{l.label}</TableCell>
                {l.stages.map((st) => (
                  <TableCell key={st.label} className="min-w-[9rem] align-top whitespace-normal">
                    <span className="mw-num block">{st.label}</span>
                    <span className="block text-xs text-muted-foreground">{st.detail}</span>
                  </TableCell>
                ))}
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </div>
  );
}


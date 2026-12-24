import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { Pause, Play, RotateCcw } from 'lucide-react';
import { Button } from '../components/ui/button.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { LANES, fmtMB, type LaneId } from './datapath.ts';
import { LANE_Z, SLOWDOWN, X, blocksAt, laneEndS, loopS, programEdge, realMs, type Vec3 } from './datapath-scene-model.ts';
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

type Face = { pts: Vec3[]; normal: Vec3; fill: string; stroke?: string; dashed?: boolean; depth?: number };
type Label = { at: Vec3; text: string; mono?: boolean; strong?: boolean; align?: CanvasTextAlign; wideOnly?: boolean };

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

/** Block colour: light grey for text, ink once parsed into a record. */
function blockFill(shade: number) {
  const base = 212 - shade * 180;
  return (n: Vec3) => grey(Math.round(Math.min(245, base * lightOf(n) + (1 - lightOf(n)) * 30 * shade)));
}

/** A translucent cube for a lane's program; its volume is proportional to its installed size. */
function program(id: LaneId): Face[] {
  const e = programEdge(id);
  return box([X.program, e / 2, LANE_Z[id]], [e, e, e], () => grey(120, 0.05), grey(40, 0.7)).map((face) => ({ ...face, dashed: true }));
}

/** Where a lane's results land. */
function sink(z: number): Face[] {
  return box([X.sink + 0.12, 0.16, z], [0.16, 0.32, 0.5], (n) => grey(Math.round(70 * lightOf(n) + 20)), grey(20, 0.6));
}

function staticScene(): { faces: Face[]; labels: Label[] } {
  const faces: Face[] = [];
  const labels: Label[] = [];
  const laneDepth = 1.45;
  for (const l of LANES) {
    const z = LANE_Z[l.id];
    faces.push({
      pts: [
        [X.start - 0.3, 0, z - laneDepth / 2],
        [X.start - 0.3, 0, z + laneDepth / 2],
        [X.sink + 0.4, 0, z + laneDepth / 2],
        [X.sink + 0.4, 0, z - laneDepth / 2],
      ],
      normal: [0, 1, 0],
      fill: grey(244),
      depth: -1e3,
    });
    faces.push(...program(l.id), ...sink(z));
    labels.push(
      { at: [X.start - 0.3, 0.3, z], text: `${l.label} · ${fmtMB(l.sizeBytes)}`, strong: true, align: 'left' },
      { at: [X.program, programEdge(l.id) + 0.14, z], text: l.how, mono: true, wideOnly: true },
    );
  }
  return { faces, labels };
}

const STATIC = staticScene();

function project(p: Vec3, view: View) {
  const cyaw = Math.cos(view.yaw);
  const syaw = Math.sin(view.yaw);
  const cp = Math.cos(view.pitch);
  const sp = Math.sin(view.pitch);
  const x = p[0] - 2.2;
  const xr = x * cyaw + p[2] * syaw;
  const zr = -x * syaw + p[2] * cyaw;
  return { x: xr, y: p[1] * cp - zr * sp, depth: p[1] * sp + zr * cp };
}

function facesViewer(n: Vec3, view: View) {
  return project([n[0] + 2.2, n[1], n[2]], view).depth > 1e-6;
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
  const scale = Math.min(w / (w < 640 ? 7.4 : 6.6), h / 4.1);
  const cx = w / 2;
  const cy = h / 2 + scale * 0.15;
  const toScreen = (p: Vec3) => {
    const q = project(p, view);
    return { sx: cx + q.x * scale, sy: cy - q.y * scale, depth: q.depth };
  };

  const faces: Face[] = [...STATIC.faces];
  for (const l of LANES) {
    for (const b of blocksAt(l.id, t)) faces.push(...box(b.center, [b.size, b.size, b.size * 0.8], blockFill(b.shade)));
  }

  const drawn = faces
    .filter((face) => face.depth !== undefined || face.dashed || facesViewer(face.normal, view))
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
    ctx.font = label.strong ? `500 13px ${sans}` : `11px ${label.mono ? mono : sans}`;
    ctx.fillStyle = label.strong ? '#0a0a0a' : '#6b6b6b';
    ctx.textAlign = label.align ?? 'center';
    ctx.lineWidth = 4;
    ctx.strokeStyle = 'rgba(255, 255, 255, 0.9)';
    ctx.strokeText(label.text, p.sx, p.sy);
    ctx.fillText(label.text, p.sx, p.sy);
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
              <TableHead className="text-right">Installed</TableHead>
              <TableHead className="text-right">Peak memory</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {LANES.map((l) => (
              <TableRow key={l.id}>
                <TableCell className={l.id === 'moonwater' ? 'font-medium' : undefined}>{l.label}</TableCell>
                <TableCell className="mw-num text-right">
                  <span ref={(node) => { clockRefs.current[l.id] = node; }} /> <span className="text-muted-foreground">/ {Math.round(l.medianMs)}</span>
                </TableCell>
                <TableCell className="mw-num text-right">{fmtMB(l.sizeBytes)}</TableCell>
                <TableCell className="mw-num text-right">{l.rssMiB} MiB</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </div>
  );
}


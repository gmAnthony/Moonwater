import { useEffect, useRef } from 'react';
import { prefersReducedMotion } from '../home/motion-context.ts';

/*
 * Decorative, dithered water surface behind the hero. A small height field
 * (one cell per PIXEL × PIXEL screen block) runs the classic two-buffer ripple
 * recurrence; each cell is shaded from the surface slope plus a faint depth
 * gradient and drawn as an on/off pixel through a 4 × 4 Bayer matrix.
 *
 * Cost control: about 60k cells at 1440 px wide, and the loop only runs while
 * the hero is on screen and the tab is visible. Under reduced motion the swell
 * is frozen and there are no ambient drops; the loop runs only while a ripple
 * from a click is settling, because the visitor asked for that one.
 */

const PIXEL = 4;
const DAMPING = 0.975;
const SETTLE = 0.02;
const STEP_MS = 1000 / 60;
const AMBIENT_MS = [2200, 4200] as const;
const BAYER = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5].map((v) => (v + 0.5) / 16);
/** Dot color: a light grey from the neutral ramp, so text above stays crisp. */
const INK: [number, number, number] = [196, 196, 196];

/**
 * How the resting texture fades toward the left, behind text: the column weight
 * runs from `floor` up to 1 between `from` and `to` (fractions of the width).
 */
type Ramp = { floor: number; from: number; to: number };
const RAMPS = {
  /** Home hero: tall, with a short headline column on the left. */
  hero: { floor: 0.3, from: 0.28, to: 0.62 },
  /** Page headers: short band, text runs further right, so keep the left clear. */
  band: { floor: 0, from: 0.42, to: 0.85 },
} satisfies Record<string, Ramp>;

type Surface = { w: number; h: number; cur: Float32Array; next: Float32Array; image: ImageData };

function makeSurface(ctx: CanvasRenderingContext2D, cssW: number, cssH: number): Surface {
  const w = Math.max(8, Math.ceil(cssW / PIXEL));
  const h = Math.max(8, Math.ceil(cssH / PIXEL));
  return { w, h, cur: new Float32Array(w * h), next: new Float32Array(w * h), image: ctx.createImageData(w, h) };
}

function drop(s: Surface, cx: number, cy: number, radius: number, strength: number) {
  const r2 = radius * radius;
  for (let y = Math.max(1, Math.floor(cy - radius)); y < Math.min(s.h - 1, cy + radius); y++) {
    for (let x = Math.max(1, Math.floor(cx - radius)); x < Math.min(s.w - 1, cx + radius); x++) {
      const d2 = (x - cx) ** 2 + (y - cy) ** 2;
      if (d2 < r2) s.cur[y * s.w + x] += strength * Math.cos((Math.sqrt(d2) / radius) * (Math.PI / 2));
    }
  }
}

/** One step of the ripple recurrence; returns the largest height so the loop knows when to stop. */
function step(s: Surface): number {
  const { w, h, cur, next } = s;
  let peak = 0;
  for (let y = 1; y < h - 1; y++) {
    for (let x = 1; x < w - 1; x++) {
      const i = y * w + x;
      const v = ((cur[i - 1] + cur[i + 1] + cur[i - w] + cur[i + w]) * 0.5 - next[i]) * DAMPING;
      next[i] = v;
      const a = v < 0 ? -v : v;
      if (a > peak) peak = a;
    }
  }
  s.cur = next;
  s.next = cur;
  return peak;
}

const smooth = (a: number, b: number, v: number) => {
  const t = Math.min(1, Math.max(0, (v - a) / (b - a)));
  return t * t * (3 - 2 * t);
};

/**
 * Shade every cell and dither it. `time` drives a slow, low-frequency swell
 * (horizontally stretched, crossed sine fields) so the resting surface shimmers like water; the
 * ripple slope rides on top. The resting texture is lighter on the left, behind
 * the copy; ripples a visitor makes show at full strength everywhere.
 */
function render(ctx: CanvasRenderingContext2D, s: Surface, time: number, ramp: Ramp) {
  const { w, h, cur, image } = s;
  const data = image.data;
  const column = new Float32Array(w);
  for (let x = 0; x < w; x++) column[x] = ramp.floor + (1 - ramp.floor) * smooth(ramp.from, ramp.to, x / w);
  for (let y = 0; y < h; y++) {
    const t = y / (h - 1);
    const depth = 0.1 * t * t;
    for (let x = 0; x < w; x++) {
      const i = y * w + x;
      const swell = Math.sin(x * 0.045 + Math.sin(y * 0.19 + time * 0.3) * 1.6 + time * 0.45) * Math.sin(y * 0.24 + x * 0.011 - time * 0.7);
      const slope = x > 0 && x < w - 1 && y > 0 && y < h - 1 ? cur[i - 1] - cur[i + 1] + (cur[i - w] - cur[i + w]) * 0.6 : 0;
      const density = (depth + Math.max(0, swell) * (0.05 + 0.1 * t)) * column[x] + slope * 0.9;
      const o = i * 4;
      data[o] = INK[0];
      data[o + 1] = INK[1];
      data[o + 2] = INK[2];
      data[o + 3] = density > BAYER[((y & 3) << 2) | (x & 3)] ? 255 : 0;
    }
  }
  ctx.putImageData(image, 0, 0);
}

/**
 * Stretch the host from the main column's left edge to its right edge and up to
 * the header, so the water bleeds past the content width without causing a
 * horizontal scrollbar (100vw would, wherever scrollbars take up space).
 */
function bleed(host: HTMLElement) {
  const parent = host.offsetParent as HTMLElement | null;
  const main = host.closest('main');
  if (!parent || !main) return;
  const p = parent.getBoundingClientRect();
  const m = main.getBoundingClientRect();
  host.style.left = `${m.left - p.left}px`;
  host.style.width = `${m.width}px`;
  host.style.top = `${m.top - p.top}px`;
}

/**
 * Place inside a `relative` element marked `data-water-zone`; clicks anywhere in that zone ripple.
 * `hero` is the home page; `band` is the shorter page-header flourish.
 */
export function WaterBackground({ variant = 'hero' }: { variant?: keyof typeof RAMPS } = {}) {
  const ramp = RAMPS[variant];
  const hostRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    const host = hostRef.current;
    const ctx = canvas?.getContext('2d');
    if (!canvas || !host || !ctx) return undefined;

    const reduced = prefersReducedMotion();
    let surface = makeSurface(ctx, host.clientWidth, host.clientHeight);
    let frame = 0;
    let last = 0;
    let carry = 0;
    let moving = false;
    let visible = true;
    let ambient = 0;
    let clock = 12;

    const resize = () => {
      bleed(host);
      surface = makeSurface(ctx, host.clientWidth, host.clientHeight);
      canvas.width = surface.w;
      canvas.height = surface.h;
      render(ctx, surface, clock, ramp);
    };

    const loop = (now: number) => {
      frame = 0;
      carry += Math.min(100, now - (last || now));
      last = now;
      let peak = SETTLE + 1;
      let steps = 0;
      while (carry >= STEP_MS && steps < 4) {
        peak = step(surface);
        carry -= STEP_MS;
        steps++;
      }
      if (!reduced) clock = now / 1000;
      render(ctx, surface, clock, ramp);
      moving = peak > SETTLE;
      // The swell keeps the loop alive unless motion is reduced; then it stops once ripples settle.
      if ((moving || !reduced) && visible && !document.hidden) frame = requestAnimationFrame(loop);
    };

    const wake = () => {
      if (frame || !visible || document.hidden) return;
      last = 0;
      carry = STEP_MS;
      frame = requestAnimationFrame(loop);
    };

    const scheduleAmbient = () => {
      if (reduced) return;
      const [lo, hi] = AMBIENT_MS;
      ambient = window.setTimeout(() => {
        if (visible && !document.hidden) {
          // Ambient drops land in the right half, where the hero is empty.
          drop(surface, surface.w * (0.55 + Math.random() * 0.4), surface.h * (0.2 + Math.random() * 0.65), 2.5, 1.2);
          wake();
        }
        scheduleAmbient();
      }, lo + Math.random() * (hi - lo));
    };

    const onPointerDown = (event: PointerEvent) => {
      if ((event.target as Element | null)?.closest('a, button, input, [role="tab"]')) return;
      const rect = canvas.getBoundingClientRect();
      const x = ((event.clientX - rect.left) / rect.width) * surface.w;
      const y = ((event.clientY - rect.top) / rect.height) * surface.h;
      if (x < 0 || y < 0 || x >= surface.w || y >= surface.h) return;
      drop(surface, x, y, 4, 3);
      wake();
    };

    const resizeObserver = new ResizeObserver(resize);
    resizeObserver.observe(host);
    const zoneForResize = host.closest('main');
    if (zoneForResize) resizeObserver.observe(zoneForResize);
    const intersection =
      typeof IntersectionObserver === 'undefined'
        ? undefined
        : new IntersectionObserver((entries) => {
            visible = entries.some((entry) => entry.isIntersecting);
            if (visible && (moving || !reduced)) wake();
          });
    intersection?.observe(canvas);
    const zone = host.closest<HTMLElement>('[data-water-zone]') ?? host;
    zone.addEventListener('pointerdown', onPointerDown);
    const onVisibility = () => {
      if (!document.hidden && (moving || !reduced)) wake();
    };
    document.addEventListener('visibilitychange', onVisibility);
    resize();
    if (!reduced) wake();
    scheduleAmbient();

    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(ambient);
      resizeObserver.disconnect();
      intersection?.disconnect();
      zone.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [ramp]);

  return (
    <div ref={hostRef} aria-hidden="true" className="mw-water pointer-events-none absolute bottom-0 -z-10">
      <canvas ref={canvasRef} data-testid="hero-water" className="block size-full" />
    </div>
  );
}

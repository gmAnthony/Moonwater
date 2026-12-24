import { useEffect, useRef, useState, type CSSProperties } from 'react';

export function prefersReducedMotion(): boolean {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/**
 * A step counter for frame-by-frame illustrations. It advances only while
 * `active` (allowed to play and on screen), and starts at `staticTick`, a
 * representative frame, so a paused or reduced-motion page still shows a
 * meaningful picture.
 */
export function useTicker(length: number, periodMs: number, staticTick: number, active: boolean): number {
  const [tick, setTick] = useState(staticTick);
  useEffect(() => {
    if (!active) return undefined;
    const id = window.setInterval(() => setTick((current) => (current + 1) % length), periodMs);
    return () => window.clearInterval(id);
  }, [active, length, periodMs]);
  return tick % length;
}

/**
 * True once the element has scrolled a little way into view, and stays true.
 * With reduced motion, or without IntersectionObserver, it is true from the
 * start, so nothing is ever hidden waiting for an animation.
 */
export function useInView<T extends Element>() {
  const ref = useRef<T | null>(null);
  const [inView, setInView] = useState(() => typeof IntersectionObserver === 'undefined' || prefersReducedMotion());

  useEffect(() => {
    if (inView) return;
    const node = ref.current;
    if (!node) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setInView(true);
          observer.disconnect();
        }
      },
      { rootMargin: '0px 0px -15% 0px', threshold: 0.15 },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [inView]);

  return [ref, inView] as const;
}

/** Stagger for the i-th of n marks, ordered left to right, spread over `spread` ms. */
export function stagger(position: number, spread = 700, offset = 120) {
  return { '--mw-d': `${Math.round(offset + Math.max(0, Math.min(1, position)) * spread)}ms` } as CSSProperties;
}

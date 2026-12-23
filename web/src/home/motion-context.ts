import { createContext, useEffect, useState } from 'react';

export type MotionState = { playing: boolean; setPlaying: (playing: boolean) => void };

/** Page-wide play/pause for explanatory animations (WCAG 2.2.2 pause, stop, hide). */
export const MotionContext = createContext<MotionState>({ playing: false, setPlaying: () => {} });

export function prefersReducedMotion(): boolean {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/**
 * A step counter for frame-by-frame illustrations. It advances only while
 * `active` (the illustration is allowed to play and is on screen), and starts
 * at `staticTick`, a representative frame, so a paused or reduced-motion page
 * still shows a meaningful picture.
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

/**
 * Geometry and timing for the home page's fused-vs-unfused scene. Pure
 * functions only, so the pacing can be unit-tested against the record.
 *
 * What it depicts, from crates/cli/src/fusion.rs (SeqFilterFanoutKernel) and
 * recipes/fastq-qc-bundle.json: unfused, seq-filter parses the FASTQ, writes
 * the passing reads back out as FASTQ text, and seq-stats, seq-qual and
 * seq-kmer each parse that text again. Fused, one kernel parses each record
 * once and hands the same borrowed record to all three. Data never passes
 * through the IR itself: the IR decides which program is generated.
 */

import { FUSION_ROWS, type FusionRow } from './fusion.ts';

export type Vec3 = readonly [number, number, number];

/** How many times slower than measured the scene plays. */
export const SLOWDOWN = 20;
/** Blocks per lane; each stands for an equal share of the input. */
export const BLOCKS = 16;
/** Seconds one block takes to cross the scene, start to sink. */
export const TRAVEL_S = 1.6;
/** Pause after both lanes finish, before the loop restarts. */
export const HOLD_S = 2.5;

/** Positions along the flow (x). */
export const X = { start: 0, parse: 1, write: 2, reparse: 3, sink: 4.3 } as const;
export const LANE_Z = { unfused: -1.15, fused: 1.15 } as const;
/** Sub-track offsets for the three consumers. */
export const TRACK_DZ = [-0.42, 0, 0.42] as const;

export type LaneId = keyof typeof LANE_Z;

/** The record row the scene is paced by. */
export const SCENE_ROW: FusionRow = FUSION_ROWS.find((row) => row.recipe === 'fastq-qc-bundle')!;

export function laneWallMs(lane: LaneId, row: FusionRow = SCENE_ROW): number {
  return Number(lane === 'fused' ? row.fused4.wallMs : row.unfused4.wallMs);
}

/** Scene seconds at which the lane's last block reaches its sinks. */
export const laneEndS = (lane: LaneId) => (laneWallMs(lane) / 1000) * SLOWDOWN;

/** Total loop length in scene seconds. */
export const loopS = () => Math.max(laneEndS('fused'), laneEndS('unfused')) + HOLD_S;

/** When block i enters the lane, so that the last one arrives at the lane's measured end time. */
export function emitS(lane: LaneId, i: number): number {
  const span = Math.max(0, laneEndS(lane) - TRAVEL_S);
  return BLOCKS > 1 ? (span * i) / (BLOCKS - 1) : 0;
}

/** Real (unscaled) milliseconds elapsed in a lane at scene time t, capped at the lane's wall time. */
export const realMs = (lane: LaneId, t: number) => Math.min(laneWallMs(lane), (t / SLOWDOWN) * 1000);

/** Where the lane splits into three consumers. */
export const splitX = (lane: LaneId) => (lane === 'fused' ? X.parse + 0.25 : X.write + 0.25);

const smooth = (a: number, b: number, v: number) => {
  const k = Math.max(0, Math.min(1, (v - a) / (b - a)));
  return k * k * (3 - 2 * k);
};

/**
 * Parsed-ness of a block at position x, 0 (raw text, light grey) to 1
 * (parsed record, ink). Unfused blocks go back to text when re-serialized.
 */
export function shadeAt(lane: LaneId, x: number): number {
  const parsed = smooth(X.parse - 0.05, X.parse + 0.15, x);
  if (lane === 'fused') return parsed;
  const written = smooth(X.write - 0.05, X.write + 0.15, x);
  const reparsed = smooth(X.reparse - 0.05, X.reparse + 0.15, x);
  return Math.max(0, parsed - written) + reparsed;
}

export type BlockPose = { center: Vec3; shade: number };

/** Every block visible in a lane at scene time t (one per consumer after the split). */
export function blocksAt(lane: LaneId, t: number): BlockPose[] {
  const out: BlockPose[] = [];
  const z0 = LANE_Z[lane];
  const split = splitX(lane);
  for (let i = 0; i < BLOCKS; i++) {
    const p = (t - emitS(lane, i)) / TRAVEL_S;
    if (p < 0 || p > 1) continue;
    const x = X.start + p * (X.sink - X.start);
    const shade = shadeAt(lane, x);
    const fan = smooth(split, split + 0.45, x);
    if (fan === 0) {
      out.push({ center: [x, BLOCK / 2, z0], shade });
    } else {
      for (const dz of TRACK_DZ) out.push({ center: [x, BLOCK / 2, z0 + dz * fan], shade });
    }
  }
  return out;
}

export const BLOCK = 0.26;

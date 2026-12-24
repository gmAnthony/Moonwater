/**
 * Geometry and timing for the home page's data-path scene: the same FASTQ
 * summary run by Moonwater, a plain Python script and Biopython. Pure
 * functions only, so the pacing and sizes can be unit-tested against the
 * record (datapath.ts).
 *
 * What it depicts: Moonwater's reader (crates/seqio) scans each buffer in
 * place and reuses it, so a block of input stays one block. Plain Python
 * makes a new string for every line (four per read); Biopython's
 * SeqIO.parse makes a SeqRecord, a Seq and a quality list for every read.
 * Each lane's program is drawn as a translucent cube whose volume is
 * proportional to what it needs installed.
 */

import { LANES, type Lane, type LaneId } from './datapath.ts';

export type Vec3 = readonly [number, number, number];

/** How many times slower than measured the scene plays. */
export const SLOWDOWN = 6;
/** Blocks per lane; each stands for an equal share of the input. */
export const BLOCKS = 12;
/** Seconds one block takes to cross the scene. */
export const TRAVEL_S = 1.4;
/** Pause after every lane has finished, before the loop restarts. */
export const HOLD_S = 2;

export const BLOCK = 0.17;
export const X = { start: 0, program: 1.7, sink: 4.4 } as const;
export const LANE_Z: Record<LaneId, number> = { biopython: -1.7, python: 0, moonwater: 1.7 };
/** Edge of the largest program cube; others scale by the cube root of their size. */
const MAX_EDGE = 1.3;

export const lane = (id: LaneId): Lane => LANES.find((l) => l.id === id)!;

/** Cube edge whose volume is proportional to the lane's installed size. */
export function programEdge(id: LaneId): number {
  const max = Math.max(...LANES.map((l) => l.sizeBytes));
  return MAX_EDGE * Math.cbrt(lane(id).sizeBytes / max);
}

/** Scene seconds at which the lane's last block reaches the sink. */
export const laneEndS = (id: LaneId) => (lane(id).medianMs / 1000) * SLOWDOWN;

export const loopS = () => Math.max(...LANES.map((l) => laneEndS(l.id))) + HOLD_S;

/** When block i enters, so that the last one arrives at the lane's measured time. */
export function emitS(id: LaneId, i: number): number {
  const span = Math.max(0, laneEndS(id) - TRAVEL_S);
  return BLOCKS > 1 ? (span * i) / (BLOCKS - 1) : 0;
}

/** Real (unscaled) ms elapsed in a lane at scene time t, capped at its measured time. */
export const realMs = (id: LaneId, t: number) => Math.min(lane(id).medianMs, (t / SLOWDOWN) * 1000);

const smooth = (a: number, b: number, v: number) => {
  const k = Math.max(0, Math.min(1, (v - a) / (b - a)));
  return k * k * (3 - 2 * k);
};

/** 0 while raw text (light grey), 1 once parsed (ink). */
export const shadeAt = (x: number) => smooth(X.program - 0.1, X.program + 0.1, x);

export type BlockPose = { center: Vec3; size: number; shade: number };

/** Offsets of a block's pieces in a small square grid on the y–z plane. */
function pieceOffsets(pieces: number): Array<[number, number]> {
  const side = Math.ceil(Math.sqrt(pieces));
  const out: Array<[number, number]> = [];
  for (let i = 0; i < pieces; i++) {
    const row = Math.floor(i / side);
    const col = i % side;
    out.push([(row - (side - 1) / 2) / side, (col - (side - 1) / 2) / side]);
  }
  return out;
}

/** Every visible block or piece in a lane at scene time t. */
export function blocksAt(id: LaneId, t: number): BlockPose[] {
  const { pieces } = lane(id);
  const z0 = LANE_Z[id];
  const offsets = pieceOffsets(pieces);
  const side = Math.ceil(Math.sqrt(pieces));
  const out: BlockPose[] = [];
  for (let i = 0; i < BLOCKS; i++) {
    const p = (t - emitS(id, i)) / TRAVEL_S;
    if (p < 0 || p > 1) continue;
    const x = X.start + p * (X.sink - X.start);
    const shade = shadeAt(x);
    const split = pieces > 1 ? smooth(X.program - 0.15, X.program + 0.35, x) : 0;
    if (split === 0) {
      out.push({ center: [x, BLOCK / 2, z0], size: BLOCK, shade });
      continue;
    }
    // Pieces shrink from the whole block to their share and spread a little apart.
    const size = BLOCK * (1 - split + split * (0.78 / side));
    const spread = BLOCK * (1 + split * 0.9);
    for (const [dy, dz] of offsets) {
      out.push({ center: [x, size / 2 + (dy + (side - 1) / (2 * side)) * spread * split * 1.1, z0 + dz * spread], size, shade });
    }
  }
  return out;
}

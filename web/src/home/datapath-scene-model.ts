/**
 * Geometry and timing for the home page's data-path scene: the same FASTQ
 * summary run by Moonwater, a plain Python script and Biopython (figures and
 * stages in datapath.ts). Pure functions only, so pacing and scale can be
 * unit-tested.
 *
 * Three quantities share one volume scale, so they can be compared by eye:
 *  - the input file: one grey cube that feeds every lane;
 *  - each program's measured peak memory: a solid-edged box that the data
 *    passes through (fixed length, so its cross-section carries the volume);
 *  - what each program needs installed: a dashed cube at the end of its lane.
 *
 * Inside each memory box, four stages from the code: the read buffer, the
 * parse (Moonwater keeps one block, a view into the buffer; Python breaks it
 * into new objects), the compute loop, and what is kept.
 */

import { DATAPATH_PROVENANCE, LANES, rssBytes, type Lane, type LaneId } from './datapath.ts';

export type Vec3 = readonly [number, number, number];

/** How many times slower than measured the scene plays. */
export const SLOWDOWN = 6;
/** Blocks per lane; each stands for an equal share of the input. */
export const BLOCKS = 12;
/** Seconds one block takes from the file to the end of its lane. */
export const TRAVEL_S = 1.8;
export const HOLD_S = 2;

export const LANE_Z: Record<LaneId, number> = { biopython: -1.8, python: 0, moonwater: 1.8 };

/** x positions: the file, then the memory box and its four stages, then the installed cube. */
export const X = {
  file: -1.2,
  ramStart: 0.4,
  stages: [0.8, 1.6, 2.4, 3.2] as const,
  ramEnd: 3.6,
  installed: 4.6,
} as const;

/** The input file is a cube of this edge; everything else shares its bytes-to-volume scale. */
const FILE_EDGE = 1.15;
const UNITS3_PER_BYTE = FILE_EDGE ** 3 / DATAPATH_PROVENANCE.inputBytes;

export const lane = (id: LaneId): Lane => LANES.find((l) => l.id === id)!;

/** Edge of a cube holding `bytes` at the scene's scale. */
export const cubeEdge = (bytes: number) => Math.cbrt(bytes * UNITS3_PER_BYTE);
export const fileEdge = () => FILE_EDGE;

/** Side of the square cross-section of a lane's memory box (its length is fixed). */
export function ramSide(id: LaneId): number {
  return Math.sqrt((rssBytes(lane(id)) * UNITS3_PER_BYTE) / (X.ramEnd - X.ramStart));
}

/** Data block edge: fits inside the narrowest memory box. */
export const blockEdge = () => Math.min(0.14, Math.min(...LANES.map((l) => ramSide(l.id))) * 0.7);

export const laneEndS = (id: LaneId) => (lane(id).medianMs / 1000) * SLOWDOWN;
export const loopS = () => Math.max(...LANES.map((l) => laneEndS(l.id))) + HOLD_S;

/** When block i leaves the file, so that the last one finishes at the lane's measured time. */
export function emitS(id: LaneId, i: number): number {
  const span = Math.max(0, laneEndS(id) - TRAVEL_S);
  return BLOCKS > 1 ? (span * i) / (BLOCKS - 1) : 0;
}

export const realMs = (id: LaneId, t: number) => Math.min(lane(id).medianMs, (t / SLOWDOWN) * 1000);

const smooth = (a: number, b: number, v: number) => {
  const k = Math.max(0, Math.min(1, (v - a) / (b - a)));
  return k * k * (3 - 2 * k);
};

/** 0 while raw bytes (light grey), 1 once parsed (ink). */
export const shadeAt = (x: number) => smooth(X.stages[1] - 0.12, X.stages[1] + 0.12, x);

export type BlockPose = { center: Vec3; size: number; shade: number; opacity: number };

function pieceOffsets(pieces: number): Array<[number, number]> {
  const side = Math.ceil(Math.sqrt(pieces));
  const out: Array<[number, number]> = [];
  for (let i = 0; i < pieces; i++) out.push([Math.floor(i / side) / side, ((i % side) - (side - 1) / 2) / side]);
  return out;
}

/**
 * Every visible block or piece in a lane at scene time t. A block travels
 * from the file to the start of the lane's memory box, then along it. It is
 * parsed at stage 2 and used up at stage 3: past the compute stage only what
 * is kept remains, so blocks fade out there.
 */
export function blocksAt(id: LaneId, t: number): BlockPose[] {
  const { pieces } = lane(id);
  const z0 = LANE_Z[id];
  const b = blockEdge();
  const side = Math.ceil(Math.sqrt(pieces));
  const inner = ramSide(id);
  const offsets = pieceOffsets(pieces);
  const out: BlockPose[] = [];
  const approach = 0.3; // share of the trip spent getting from the file to the memory box
  const end = X.stages[2] + 0.35;
  for (let i = 0; i < BLOCKS; i++) {
    const p = (t - emitS(id, i)) / TRAVEL_S;
    if (p < 0 || p > 1) continue;
    let x: number;
    let z: number;
    if (p < approach) {
      const k = p / approach;
      x = X.file + (X.ramStart - X.file) * k;
      z = z0 * k;
    } else {
      x = X.ramStart + ((p - approach) / (1 - approach)) * (end - X.ramStart);
      z = z0;
    }
    const shade = shadeAt(x);
    const opacity = 1 - smooth(X.stages[2] + 0.05, end, x);
    const split = pieces > 1 ? smooth(X.stages[1] - 0.15, X.stages[1] + 0.25, x) : 0;
    if (split === 0) {
      out.push({ center: [x, b / 2, z], size: b, shade, opacity });
      continue;
    }
    const size = b * (1 - split + split * (0.8 / side));
    const spread = Math.min(inner * 0.9, b * (1 + split * 1.2));
    for (const [dy, dz] of offsets) {
      out.push({ center: [x, size / 2 + dy * spread * split, z + dz * spread], size, shade, opacity });
    }
  }
  return out;
}

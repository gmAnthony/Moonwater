/**
 * Deterministic, frame-by-frame models behind the home page's explanatory
 * animations. They are teaching illustrations of the documented designs
 * (ADR-0005 bounded pipes, ADR-0006 order-preserving parallelism), not
 * telemetry from a real run. Keeping them as pure functions lets unit tests
 * check that the pictures never show something the design forbids, such as
 * an over-full pipe or out-of-order output.
 */

export type ShelfFrame = {
  /** Chunks waiting on the shelf after this tick. */
  fill: number;
  /** Upstream step had a chunk ready but the shelf was full. */
  producerWaiting: boolean;
  /** Number of chunks the downstream step took this tick (recycled upstream). */
  consumed: number;
  phase: 'slow-consumer' | 'fast-consumer';
};

export const SHELF_CAPACITY = 6;
export const SHELF_CYCLE = 26;

/**
 * A producer that offers one chunk per tick feeding a consumer that is slow
 * for the first part of the cycle (one chunk every third tick) and then fast
 * (up to two chunks per tick). The shelf never holds more than `capacity`.
 */
export function shelfFrames(capacity = SHELF_CAPACITY, cycle = SHELF_CYCLE): ShelfFrame[] {
  const frames: ShelfFrame[] = [];
  const slowTicks = Math.round(cycle * 0.62);
  let fill = 0;
  for (let tick = 0; tick < cycle; tick += 1) {
    const phase = tick < slowTicks ? 'slow-consumer' : 'fast-consumer';
    const wants = phase === 'slow-consumer' ? (tick % 3 === 2 ? 1 : 0) : 2;
    const consumed = Math.min(wants, fill);
    fill -= consumed;
    const producerWaiting = fill >= capacity;
    if (!producerWaiting) fill += 1;
    frames.push({ fill, producerWaiting, consumed, phase });
  }
  return frames;
}

export type ParallelBatch = {
  /** 1-based position in the input. */
  id: number;
  worker: number;
  start: number;
  finish: number;
  /** Tick at which the batch leaves the reorder buffer, always in input order. */
  emit: number;
};

/** Uneven work so that batches finish out of order, as real batches do. */
export const PARALLEL_DURATIONS = [4, 2, 3, 1, 2, 4, 1, 3] as const;
export const PARALLEL_WORKERS = 4;

/**
 * Greedy schedule: each batch, in input order, goes to the worker that frees up
 * first (lowest index on ties), starting at tick 1 so that tick 0 shows the
 * queue. A batch is emitted only once it and every earlier batch are finished.
 */
export function parallelSchedule(durations: readonly number[] = PARALLEL_DURATIONS, workers = PARALLEL_WORKERS): ParallelBatch[] {
  if (workers < 1) throw new Error('workers must be at least 1');
  const freeAt = new Array<number>(workers).fill(1);
  const batches: ParallelBatch[] = [];
  let previousEmit = 0;
  durations.forEach((duration, index) => {
    if (!Number.isInteger(duration) || duration < 1) throw new Error('durations must be positive integers');
    let worker = 0;
    for (let w = 1; w < workers; w += 1) if (freeAt[w] < freeAt[worker]) worker = w;
    const start = freeAt[worker];
    const finish = start + duration;
    freeAt[worker] = finish;
    const emit = Math.max(finish, previousEmit);
    previousEmit = emit;
    batches.push({ id: index + 1, worker, start, finish, emit });
  });
  return batches;
}

export type BatchPlace =
  | { where: 'queue'; slot: number }
  | { where: 'worker'; worker: number; progress: number }
  | { where: 'buffer'; slot: number }
  | { where: 'output'; slot: number };

/** Where a batch is drawn at `tick`. Slots are stable so motion stays readable. */
export function batchPlace(batch: ParallelBatch, batches: readonly ParallelBatch[], tick: number): BatchPlace {
  if (tick < batch.start) {
    const waitingAhead = batches.filter((other) => other.id < batch.id && tick < other.start).length;
    return { where: 'queue', slot: waitingAhead };
  }
  if (tick < batch.finish) {
    return { where: 'worker', worker: batch.worker, progress: (tick - batch.start + 1) / (batch.finish - batch.start) };
  }
  if (tick < batch.emit) return { where: 'buffer', slot: batch.id - 1 };
  return { where: 'output', slot: batch.id - 1 };
}

export function parallelCycleLength(batches: readonly ParallelBatch[], holdTicks = 4): number {
  return Math.max(...batches.map((batch) => batch.emit)) + holdTicks;
}

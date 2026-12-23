import { describe, expect, it } from 'vitest';
import {
  PARALLEL_DURATIONS,
  PARALLEL_WORKERS,
  SHELF_CAPACITY,
  SHELF_CYCLE,
  batchPlace,
  parallelCycleLength,
  parallelSchedule,
  shelfFrames,
} from './simulations.ts';

describe('shelfFrames (bounded pipe illustration)', () => {
  const frames = shelfFrames();

  it('covers one full cycle', () => {
    expect(frames).toHaveLength(SHELF_CYCLE);
  });

  it('never shows more chunks than the shelf can hold', () => {
    for (const frame of frames) {
      expect(frame.fill).toBeGreaterThanOrEqual(0);
      expect(frame.fill).toBeLessThanOrEqual(SHELF_CAPACITY);
    }
  });

  it('only makes the producer wait when the shelf is full', () => {
    let previousFill = 0;
    for (const frame of frames) {
      const afterConsume = previousFill - frame.consumed;
      expect(frame.producerWaiting).toBe(afterConsume >= SHELF_CAPACITY);
      expect(frame.fill).toBe(frame.producerWaiting ? afterConsume : afterConsume + 1);
      previousFill = frame.fill;
    }
  });

  it('shows backpressure in the slow phase and draining in the fast phase', () => {
    expect(frames.some((frame) => frame.phase === 'slow-consumer' && frame.producerWaiting)).toBe(true);
    const last = frames.at(-1);
    expect(last?.phase).toBe('fast-consumer');
    expect(last?.fill).toBeLessThan(SHELF_CAPACITY);
  });
});

describe('parallelSchedule (order-preserving parallelism illustration)', () => {
  const batches = parallelSchedule();

  it('schedules every batch with finish = start + duration', () => {
    expect(batches).toHaveLength(PARALLEL_DURATIONS.length);
    batches.forEach((batch, index) => {
      expect(batch.id).toBe(index + 1);
      expect(batch.start).toBeGreaterThanOrEqual(1);
      expect(batch.finish - batch.start).toBe(PARALLEL_DURATIONS[index]);
      expect(batch.worker).toBeGreaterThanOrEqual(0);
      expect(batch.worker).toBeLessThan(PARALLEL_WORKERS);
    });
  });

  it('never gives one worker two batches at once', () => {
    for (const a of batches) {
      for (const b of batches) {
        if (a.id >= b.id || a.worker !== b.worker) continue;
        expect(a.finish <= b.start || b.finish <= a.start).toBe(true);
      }
    }
  });

  it('emits in input order and never before a batch is finished', () => {
    for (let index = 0; index < batches.length; index += 1) {
      expect(batches[index].emit).toBeGreaterThanOrEqual(batches[index].finish);
      if (index > 0) expect(batches[index].emit).toBeGreaterThanOrEqual(batches[index - 1].emit);
    }
  });

  it('actually finishes some batches out of order, so the reorder buffer is visible', () => {
    expect(batches.some((batch) => batch.emit > batch.finish)).toBe(true);
  });

  it('places every batch somewhere sensible on every tick', () => {
    const length = parallelCycleLength(batches);
    for (let tick = 0; tick < length; tick += 1) {
      for (const batch of batches) {
        const place = batchPlace(batch, batches, tick);
        if (place.where === 'worker') {
          expect(place.worker).toBe(batch.worker);
          expect(place.progress).toBeGreaterThan(0);
          expect(place.progress).toBeLessThanOrEqual(1);
        }
        if (place.where === 'queue') expect(place.slot).toBeGreaterThanOrEqual(0);
      }
    }
    expect(batches.every((batch) => batchPlace(batch, batches, length - 1).where === 'output')).toBe(true);
    expect(batches.every((batch) => batchPlace(batch, batches, 0).where === 'queue')).toBe(true);
  });

  it('rejects invalid input', () => {
    expect(() => parallelSchedule([1], 0)).toThrow();
    expect(() => parallelSchedule([0])).toThrow();
  });
});

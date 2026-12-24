import { describe, expect, it } from 'vitest';
import { BLOCKS, SCENE_ROW, SLOWDOWN, TRAVEL_S, X, blocksAt, emitS, laneEndS, realMs, shadeAt } from './fusion-scene-model.ts';

describe('fusion scene', () => {
  it('is paced by the measured fastq-qc-bundle times', () => {
    expect(SCENE_ROW.recipe).toBe('fastq-qc-bundle');
    expect(laneEndS('fused')).toBeCloseTo((244.1 / 1000) * SLOWDOWN, 6);
    expect(laneEndS('unfused')).toBeCloseTo((494.0 / 1000) * SLOWDOWN, 6);
    for (const lane of ['fused', 'unfused'] as const) {
      // The last block lands exactly at the lane's measured end.
      expect(emitS(lane, BLOCKS - 1) + TRAVEL_S).toBeCloseTo(laneEndS(lane), 6);
      expect(blocksAt(lane, laneEndS(lane) + 0.01)).toHaveLength(0);
      expect(realMs(lane, 1e6)).toBe(lane === 'fused' ? 244.1 : 494.0);
    }
  });

  it('parses once when fused and twice, with text in between, when unfused', () => {
    expect(shadeAt('fused', X.start)).toBe(0);
    expect(shadeAt('fused', X.write + 0.5)).toBe(1);
    expect(shadeAt('unfused', (X.parse + X.write) / 2)).toBe(1);
    expect(shadeAt('unfused', (X.write + X.reparse) / 2)).toBe(0);
    expect(shadeAt('unfused', X.sink)).toBe(1);
  });

  it('fans each block out to three consumers', () => {
    const mid = emitS('fused', 0) + TRAVEL_S * 0.9;
    const past = blocksAt('fused', mid).filter((b) => b.center[0] > X.parse + 0.8);
    expect(past.length).toBeGreaterThan(0);
    expect(past.length % 3).toBe(0);
  });
});

import { describe, expect, it } from 'vitest';
import { formatBinaryBytes, formatDecimalBytes, formatSeconds, formatThroughput } from './benchmark-format.ts';

describe('benchmark formatting', () => {
  it('formats median times at a readable precision', () => {
    expect(formatSeconds(0.13028)).toBe('130 ms');
    expect(formatSeconds(0.04059)).toBe('40.6 ms');
    expect(formatSeconds(0.00373)).toBe('3.73 ms');
    expect(formatSeconds(0)).toBe('<0.01 ms');
    expect(formatSeconds(1.2345)).toBe('1.23 s');
  });

  it('uses SI units for inputs and throughput and IEC units for memory', () => {
    expect(formatDecimalBytes(75_524_976)).toBe('75.5 MB');
    expect(formatDecimalBytes(2637)).toBe('2.6 KB');
    expect(formatThroughput(579_710_000)).toBe('580 MB/s');
    expect(formatThroughput(37_140_000)).toBe('37.1 MB/s');
    expect(formatThroughput(undefined)).toBe('n/a');
    expect(formatBinaryBytes(1_540_096)).toBe('1.5 MiB');
  });
});

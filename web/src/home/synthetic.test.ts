import { describe, expect, it } from 'vitest';
import { READ_LENGTH, syntheticFastq } from './synthetic.ts';

describe('syntheticFastq', () => {
  it('is deterministic for a seed', () => {
    expect(syntheticFastq(50)).toEqual(syntheticFastq(50));
    expect(syntheticFastq(50, 1)).not.toEqual(syntheticFastq(50, 2));
  });

  it('writes well-formed four-line FASTQ records', () => {
    const lines = new TextDecoder().decode(syntheticFastq(200)).trimEnd().split('\n');
    expect(lines.length).toBe(800);
    for (let i = 0; i < lines.length; i += 4) {
      expect(lines[i]).toBe(`@synthetic_${i / 4 + 1}`);
      expect(lines[i + 1]).toMatch(/^[ACGTN]+$/);
      expect(lines[i + 1].length).toBeLessThanOrEqual(READ_LENGTH);
      expect(lines[i + 2]).toBe('+');
      expect(lines[i + 3].length).toBe(lines[i + 1].length);
    }
  });
});

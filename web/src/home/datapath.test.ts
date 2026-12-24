import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { DATAPATH_PROVENANCE, DATAPATH_RECORD_JSON, DATAPATH_RECORD_PATH, LANES, SEQKIT, SIZES } from './datapath.ts';

const read = (path: string) => readFileSync(fileURLToPath(new URL(`../../../${path}`, import.meta.url)), 'utf8');
const record = JSON.parse(read(DATAPATH_RECORD_JSON));

describe('home page data-path figures match the committed record', () => {
  it('provenance', () => {
    expect(record.provenance.gitCommit).toBe(DATAPATH_PROVENANCE.gitCommit);
    expect(record.provenance.gitCommit).not.toMatch(/dirty/);
    expect(record.provenance.python).toBe(DATAPATH_PROVENANCE.python);
    expect(record.provenance.biopython).toBe(DATAPATH_PROVENANCE.biopython);
    expect(record.provenance.seqkit).toBe(DATAPATH_PROVENANCE.seqkit);
    expect(record.input.bytes).toBe(DATAPATH_PROVENANCE.inputBytes);
    expect(record.input.summary).toContain(`reads=${DATAPATH_PROVENANCE.reads} `);
    expect(read(DATAPATH_RECORD_PATH)).toContain(`git \`${DATAPATH_PROVENANCE.gitCommit}\``);
  });

  it.each([...LANES, SEQKIT])('$resultName', (lane) => {
    const result = record.results.find((r: { name: string }) => r.name === lane.resultName);
    expect(result, `${lane.resultName} missing`).toBeDefined();
    expect(result.medianMs).toBe(lane.medianMs);
    expect(result.medianPeakRssMiB).toBe(lane.rssMiB);
    if ('emptyRssMiB' in lane) expect(result.emptyInputPeakRssMiB).toBe(lane.emptyRssMiB);
  });

  it('sizes', () => {
    expect(record.sizesBytes).toEqual(SIZES);
    for (const lane of LANES) {
      expect(lane.sizeBytes).toBe(lane.sizeParts.reduce((sum, key) => sum + record.sizesBytes[key], 0));
    }
  });
});

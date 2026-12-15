import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  STANDARDS_TRACEABILITY,
  VERIFICATION_COUNTS,
  allProfiledToolIds,
  verificationProfileForTool,
  verificationTagsForTool,
} from './verificationProfiles.ts';

describe('verificationProfiles', () => {
  it('covers every non-fixture Moonwater tool in the sealed catalog snapshot with truthful counts', () => {
    const snapshotPath = resolve(process.cwd(), 'public/catalog/snapshot.json');
    const snapshot = JSON.parse(readFileSync(snapshotPath, 'utf8')) as {
      tools: Array<{ ref: { id: string } }>;
    };
    const snapshotToolIds = snapshot.tools
      .map((tool) => tool.ref.id)
      .filter((id) => id.startsWith('moonwater.'))
      .sort();

    expect(allProfiledToolIds()).toEqual(snapshotToolIds);
    expect(snapshotToolIds.length).toBe(VERIFICATION_COUNTS.totalTools);

    let streamingCount = 0;
    let fuzzedCount = 0;
    for (const id of snapshotToolIds) {
      const profile = verificationProfileForTool(id);
      expect(profile, `missing profile for ${id}`).toBeDefined();
      expect(profile?.standards.length).toBeGreaterThan(0);
      expect(profile?.oracle.length).toBeGreaterThan(0);
      if (profile?.streamingInvariant) streamingCount += 1;
      if (profile?.differential?.fuzzed) fuzzedCount += 1;
      expect(verificationTagsForTool(id).length).toBeGreaterThan(0);
    }

    expect(streamingCount).toBe(VERIFICATION_COUNTS.streamingTools);
    expect(fuzzedCount).toBe(VERIFICATION_COUNTS.differentialFuzzedTools);
  });

  it('keeps Standards Traceability honest by marking clinical GIAB/SEQC2 validation as lab-owned', () => {
    expect(STANDARDS_TRACEABILITY.length).toBeGreaterThanOrEqual(6);
    const nistFips = STANDARDS_TRACEABILITY.find((row) => row.standard.includes('FIPS 180-4'));
    expect(nistFips).toBeDefined();
    expect(nistFips?.statusKind).toBe('pass');

    const giab = STANDARDS_TRACEABILITY.find((row) => row.standard.includes('GIAB'));
    expect(giab).toBeDefined();
    expect(giab?.statusKind).toBe('warn');
    expect(giab?.statusLabel).toContain('Lab-owned');
  });

  it('returns undefined cleanly for development fixtures', () => {
    expect(verificationProfileForTool('dev.byte-census')).toBeUndefined();
    expect(verificationTagsForTool('dev.byte-census')).toEqual([]);
  });
});

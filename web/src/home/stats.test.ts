import { describe, expect, it } from 'vitest';
import type { Catalog } from '../catalog/types.ts';
import { domainLabel, formatKiB, groupByDomain, homeStats } from './stats.ts';

/** Only the fields homeStats reads; the rest of the catalog shape is irrelevant here. */
function fixture(): Catalog {
  const tool = (id: string, version: string, domain: string) => ({ ref: { id, version }, domain });
  const artifact = (id: string, target: string, bytes: number) => ({ subject: { id, version: '1.0.0' }, target, asset: { bytes } });
  return {
    snapshot: {
      snapshotId: 'dev-2026-12-08',
      tools: [
        tool('moonwater.a', '1.0.0', 'alignments'),
        tool('moonwater.a', '1.1.0', 'alignments'),
        tool('moonwater.b', '1.0.0', 'io'),
        tool('moonwater.c', '1.0.0', 'alignments'),
      ],
      artifacts: [
        artifact('moonwater.a', 'wasm32-browser', 50_000),
        artifact('moonwater.a', 'wasm32-browser', 52_000),
        artifact('moonwater.b', 'wasm32-browser', 300_000),
        artifact('moonwater.c', 'wasm32-wasip1', 1_000_000),
      ],
    },
    documents: {
      recipes: [{ ref: { id: 'r', version: '1.0.0' } }],
      scientificValidation: [{ state: 'not-provided' }, { state: 'not-provided' }, { state: 'provided' }],
    },
  } as unknown as Catalog;
}

describe('homeStats', () => {
  const stats = homeStats(fixture());

  it('counts unique tools, not tool versions', () => {
    expect(stats.toolCount).toBe(3);
    expect(stats.recipeCount).toBe(1);
  });

  it('groups domains by unique tool, largest first, with readable labels', () => {
    expect(stats.domains).toEqual([
      { id: 'alignments', label: 'Alignments', count: 2 },
      { id: 'io', label: 'I/O', count: 1 },
    ]);
  });

  it('summarises only browser modules, one size per tool (its largest version), smallest first', () => {
    expect(stats.browserModules).toEqual({
      count: 2,
      minBytes: 52_000,
      maxBytes: 300_000,
      sizes: [
        { id: 'a', domain: 'alignments', bytes: 52_000 },
        { id: 'b', domain: 'io', bytes: 300_000 },
      ],
    });
  });

  it('reports validation state from the snapshot rather than assuming it', () => {
    expect(stats.validationNotProvided).toBe(2);
    expect(stats.validationSubjects).toBe(3);
  });

  it('flags development snapshots', () => {
    expect(stats.isDevelopmentSnapshot).toBe(true);
    expect(stats.snapshotId).toBe('dev-2026-12-08');
  });

  it('has no browser summary when there are no browser modules', () => {
    const catalog = fixture();
    catalog.snapshot.artifacts = [];
    expect(homeStats(catalog).browserModules).toBeUndefined();
  });
});

describe('formatting helpers', () => {
  it('labels domains', () => {
    expect(domainLabel('io')).toBe('I/O');
    expect(domainLabel('variants')).toBe('Variants');
  });

  it('formats binary kibibytes', () => {
    expect(formatKiB(48_080)).toBe('47 KiB');
    expect(formatKiB(384_379)).toBe('375 KiB');
  });
});

describe('groupByDomain', () => {
  it('groups tools by domain, ordered by median size', () => {
    const groups = groupByDomain([
      { id: 'big', domain: 'alignments', bytes: 300 * 1024 },
      { id: 'small', domain: 'sequence', bytes: 50 * 1024 },
      { id: 'mid', domain: 'alignments', bytes: 100 * 1024 },
    ]);
    expect(groups.map((group) => [group.label, group.tools.length, group.medianKiB])).toEqual([
      ['Sequence', 1, 50],
      ['Alignments', 2, 200],
    ]);
  });
});

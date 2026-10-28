import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { filterTools, selectExpectation } from './model.ts';
import type { Catalog, Example } from './types.ts';
import { validateCatalog } from './validate.ts';

const catalogDir = fileURLToPath(new URL('../../public/catalog/', import.meta.url));

async function catalog(): Promise<Catalog> {
  const snapshot = JSON.parse(readFileSync(join(catalogDir, 'snapshot.json'), 'utf8'));
  const documents = JSON.parse(readFileSync(join(catalogDir, 'documents.json'), 'utf8'));
  const result = await validateCatalog(snapshot, documents);
  if (!result.ok) throw new Error(result.errors.join('\n'));
  return result.catalog;
}

const empty = { query: '', domain: '', kind: '', maturity: '', demo: '', target: '' };

describe('catalog search', () => {
  it('finds a tool by name, tag, and port type, and sorts the rest by name', async () => {
    const loaded = await catalog();
    expect(filterTools(loaded, { ...empty, query: 'census' }).map((tool) => tool.ref.version)).toEqual(['0.0.1', '0.1.0']);
    expect(filterTools(loaded, { ...empty, query: 'fixture.row-batch' }).map((tool) => tool.ref.id)).toEqual([
      'fixture.plan-only',
      'fixture.window-count',
    ]);
    expect(filterTools(loaded, { ...empty, maturity: 'released' })).toEqual([]);
    expect(filterTools(loaded, { ...empty, demo: 'runnable' }).map((tool) => `${tool.ref.id}@${tool.ref.version}`)).toEqual([
      'dev.byte-census@0.1.0',
    ]);
    expect(filterTools(loaded, { ...empty, target: 'x86_64-unknown-linux-gnu' })).toHaveLength(1);
  });
});

describe('expectation selection', () => {
  it('keeps the selected example golden and refuses an ambiguous config', async () => {
    const loaded = await catalog();
    const examples = loaded.snapshot.examples.filter((example) => example.subject.version === '0.1.0' && example.subject.id === 'dev.byte-census');
    const defaults = loaded.snapshot.tools[0].resolvedDefaults;
    const selected = examples.find((example) => example.id === 'ex-census-mismatch') as Example;
    const same = selectExpectation(examples, defaults, selected, { ...defaults, ...selected.config });
    expect(same.kind).toBe('compare');
    if (same.kind === 'compare') expect(same.exampleId).toBe('ex-census-mismatch');
    const changed = selectExpectation(examples, defaults, selected, { ...defaults, ...selected.config, label: 'edited' });
    expect(changed.kind).toBe('not-applicable');
    const trap = examples.find((example) => example.id === 'ex-census-trap') as Example;
    const ambiguous = selectExpectation(examples, defaults, trap, { ...defaults, ...selected.config });
    expect(ambiguous.kind).toBe('unavailable');
  });
});

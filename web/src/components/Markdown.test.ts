import { describe, expect, it } from 'vitest';
import { extractHeadings, resolveMarkdownHref, slugifyHeading } from './markdown-helpers.ts';

describe('Markdown helpers', () => {
  it('slugifies headings deterministically and ignores code-fenced headers', () => {
    expect(slugifyHeading('Article 5: Portability and numerical guarantees')).toBe(
      'article-5-portability-and-numerical-guarantees',
    );
    expect(slugifyHeading('Four Leapfrog Pillars & Next Priorities')).toBe(
      'four-leapfrog-pillars-next-priorities',
    );

    const md = [
      '# Title',
      '## Purpose',
      '```md',
      '## Not a heading',
      '```',
      '### Sub-section',
    ].join('\n');
    expect(extractHeadings(md)).toEqual([
      { level: 2, text: 'Purpose', id: 'purpose' },
      { level: 3, text: 'Sub-section', id: 'sub-section' },
    ]);
  });

  it('resolves internal routes, decisions, tool specs, anchors, and rejects dead repo/unsafe links', () => {
    expect(resolveMarkdownHref('../CONSTITUTION.md', 'docs')).toEqual({
      kind: 'route',
      to: '/about/constitution',
    });
    expect(resolveMarkdownHref('../../CONSTITUTION.md#article-10', 'docs/decisions')).toEqual({
      kind: 'route',
      to: '/about/constitution#article-10',
    });
    expect(resolveMarkdownHref('docs/roadmap.md', '')).toEqual({
      kind: 'route',
      to: '/about/roadmap',
    });
    expect(resolveMarkdownHref('decisions/', 'docs')).toEqual({
      kind: 'route',
      to: '/about/decisions',
    });
    expect(resolveMarkdownHref('decisions/0008-self-certifying-provenance-receipts.md', 'docs')).toEqual({
      kind: 'route',
      to: '/about/decisions/0008-self-certifying-provenance-receipts',
    });
    expect(resolveMarkdownHref('differential-characterization.md', 'docs')).toEqual({
      kind: 'route',
      to: '/about/validation/differential',
    });
    expect(resolveMarkdownHref('formal-verification.md', 'docs')).toEqual({
      kind: 'route',
      to: '/about/validation/formal',
    });
    expect(resolveMarkdownHref('docs/formal-verification.md#scope-and-evidence-boundary', '')).toEqual({
      kind: 'route',
      to: '/about/validation/formal#scope-and-evidence-boundary',
    });
    expect(resolveMarkdownHref('specs/tools/vcf-bed-intersect-v1.md', 'docs')).toEqual({
      kind: 'route',
      to: '/tools/moonwater.vcf-bed-intersect?tab=contract',
    });
    expect(resolveMarkdownHref('docs/agentic-development.md', '')).toEqual({
      kind: 'external',
      href: 'https://github.com/gmAnthony/Moonwater/blob/main/docs/agentic-development.md',
    });
    expect(resolveMarkdownHref('crates/seqio', '')).toEqual({
      kind: 'external',
      href: 'https://github.com/gmAnthony/Moonwater/tree/main/crates/seqio',
    });
    expect(resolveMarkdownHref('validation/tier2b/run_conformance.py', '')).toEqual({
      kind: 'external',
      href: 'https://github.com/gmAnthony/Moonwater/blob/main/validation/tier2b/run_conformance.py',
    });
    expect(resolveMarkdownHref('../../../etc/passwd', 'docs')).toBeNull();
    expect(resolveMarkdownHref('unknown/local-file.txt', '')).toBeNull();
    expect(resolveMarkdownHref('https://github.com/gmAnthony', '')).toEqual({
      kind: 'external',
      href: 'https://github.com/gmAnthony',
    });
    expect(resolveMarkdownHref('https://moonwater.dev', 'docs')).toEqual({
      kind: 'route',
      to: '/tools',
    });
    expect(resolveMarkdownHref('#purpose', '')).toEqual({
      kind: 'anchor',
      href: '#purpose',
    });
    expect(resolveMarkdownHref('docs/for-agents.md', '')).toEqual({
      kind: 'route',
      to: '/about/agents',
    });
    expect(resolveMarkdownHref('/llms.txt', 'docs')).toEqual({
      kind: 'external',
      href: '/llms.txt',
    });
    expect(resolveMarkdownHref('/catalog/snapshot.json', 'docs')).toEqual({
      kind: 'external',
      href: '/catalog/snapshot.json',
    });
    expect(resolveMarkdownHref('javascript:alert(1)', '')).toBeNull();
    expect(resolveMarkdownHref('data:text/html,hi', '')).toBeNull();
  });
});

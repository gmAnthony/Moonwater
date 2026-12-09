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

  it('resolves internal routes, repo links, anchors, and rejects unsafe schemes', () => {
    expect(resolveMarkdownHref('../CONSTITUTION.md', 'docs')).toEqual({
      kind: 'route',
      to: '/about/constitution',
    });
    expect(resolveMarkdownHref('docs/roadmap.md', '')).toEqual({
      kind: 'route',
      to: '/about/roadmap',
    });
    expect(resolveMarkdownHref('decisions/0008-self-certifying-provenance-receipts.md', 'docs')).toEqual({
      kind: 'external',
      href: 'https://github.com/gmAnthony/Moonwater/blob/main/docs/decisions/0008-self-certifying-provenance-receipts.md',
    });
    expect(resolveMarkdownHref('https://moonwater.dev', 'docs')).toEqual({
      kind: 'route',
      to: '/tools',
    });
    expect(resolveMarkdownHref('#purpose', '')).toEqual({
      kind: 'anchor',
      href: '#purpose',
    });
    expect(resolveMarkdownHref('javascript:alert(1)', '')).toBeNull();
    expect(resolveMarkdownHref('data:text/html,hi', '')).toBeNull();
  });
});

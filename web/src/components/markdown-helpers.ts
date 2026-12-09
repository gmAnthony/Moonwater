const GITHUB_BLOB_BASE = 'https://github.com/gmAnthony/Moonwater/blob/main/';

export type MarkdownHeading = {
  level: 2 | 3;
  text: string;
  id: string;
};

export function slugifyHeading(text: string): string {
  return text
    .toLowerCase()
    .replaceAll(/[`*_~]/g, '')
    .replaceAll(/[^a-z0-9\s-]/g, '')
    .trim()
    .replaceAll(/\s+/g, '-');
}

export function extractHeadings(source: string): MarkdownHeading[] {
  const lines = source.replaceAll('\r\n', '\n').split('\n');
  const out: MarkdownHeading[] = [];
  let inFence = false;
  for (const raw of lines) {
    if (raw.startsWith('```')) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    if (raw.startsWith('## ')) {
      const text = raw.slice(3).trim();
      out.push({ level: 2, text, id: slugifyHeading(text) });
    } else if (raw.startsWith('### ')) {
      const text = raw.slice(4).trim();
      out.push({ level: 3, text, id: slugifyHeading(text) });
    }
  }
  return out;
}

export function resolveMarkdownHref(
  rawHref: string,
  docDir: '' | 'docs' = '',
): { kind: 'route'; to: string } | { kind: 'anchor'; href: string } | { kind: 'external'; href: string } | null {
  const href = rawHref.trim();
  if (!href) return null;
  if (href.startsWith('#')) return { kind: 'anchor', href };
  if (/^https?:\/\//i.test(href)) {
    if (href === 'https://moonwater.dev' || href === 'https://moonwater.dev/') {
      return { kind: 'route', to: '/tools' };
    }
    return { kind: 'external', href };
  }
  // Reject javascript:, data:, vbscript:, etc.
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(href)) return null;

  const [pathPart, hashPart] = href.split('#');
  const normalized = normalizeRepoPath(pathPart, docDir);
  const hashSuffix = hashPart ? `#${hashPart}` : '';

  if (normalized === 'CONSTITUTION.md') {
    return { kind: 'route', to: `/about/constitution${hashSuffix}` };
  }
  if (normalized === 'docs/roadmap.md') {
    return { kind: 'route', to: `/about/roadmap${hashSuffix}` };
  }
  return { kind: 'external', href: `${GITHUB_BLOB_BASE}${normalized}${hashSuffix}` };
}

function normalizeRepoPath(relativePath: string, docDir: '' | 'docs'): string {
  const parts = (docDir ? `${docDir}/${relativePath}` : relativePath).split('/');
  const resolved: string[] = [];
  for (const seg of parts) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      resolved.pop();
    } else {
      resolved.push(seg);
    }
  }
  return resolved.join('/');
}

import { githubBlobUrl, githubTreeUrl } from '../lib/links.ts';

export type MarkdownDocDir = '' | 'docs' | 'docs/decisions';

export type MarkdownHeading = {
  level: 2 | 3;
  text: string;
  id: string;
};

const REPO_ROOT_DIRS = new Set([
  '.github',
  'Formula',
  'benchmarks',
  'calibration',
  'crates',
  'docs',
  'examples',
  'formal',
  'packages',
  'python',
  'recipes',
  'scripts',
  'skills',
  'specs',
  'validation',
  'web',
]);

const REPO_ROOT_FILES = new Set([
  'AGENTS.md',
  'CHANGELOG.md',
  'CONSTITUTION.md',
  'CONTRIBUTING.md',
  'Cargo.lock',
  'Cargo.toml',
  'LICENSE-APACHE',
  'LICENSE-MIT',
  'README.md',
  'SECURITY.md',
  'package.json',
]);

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
  docDir: MarkdownDocDir = '',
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

  // Static machine-readable endpoints served directly from web/public (not SPA routes).
  if (
    href === '/llms.txt'
    || href === '/catalog/snapshot.json'
    || href === '/catalog/documents.json'
  ) {
    return { kind: 'external', href };
  }

  const [pathPart, hashPart] = href.split('#');
  const normalized = normalizeRepoPath(pathPart, docDir);
  if (!normalized) return null;
  const hashSuffix = hashPart ? `#${hashPart}` : '';

  if (normalized === 'CONSTITUTION.md') {
    return { kind: 'route', to: `/about/constitution${hashSuffix}` };
  }
  if (normalized === 'docs/roadmap.md') {
    return { kind: 'route', to: `/about/roadmap${hashSuffix}` };
  }
  if (normalized === 'docs/for-agents.md') {
    return { kind: 'route', to: `/about/agents${hashSuffix}` };
  }
  if (normalized === 'docs/decisions') {
    return { kind: 'route', to: `/about/decisions${hashSuffix}` };
  }
  const decisionMatch = /^docs\/decisions\/([a-z0-9-]+)\.md$/i.exec(normalized);
  if (decisionMatch) {
    return { kind: 'route', to: `/about/decisions/${decisionMatch[1]}${hashSuffix}` };
  }
  if (normalized === 'docs/differential-characterization.md') {
    return { kind: 'route', to: `/about/validation/differential${hashSuffix}` };
  }
  if (normalized === 'docs/formal-verification.md') {
    return { kind: 'route', to: `/about/validation/formal${hashSuffix}` };
  }
  const toolSpecMatch = /^(?:docs\/)?specs\/tools\/([a-z0-9-]+)-v\d+\.md$/i.exec(normalized);
  if (toolSpecMatch) {
    return { kind: 'route', to: `/tools/moonwater.${toolSpecMatch[1]}?tab=contract` };
  }

  // Known repository files and directories resolve directly to the public GitHub repository.
  const firstSegment = normalized.split('/')[0] ?? '';
  if (REPO_ROOT_FILES.has(normalized)) {
    return { kind: 'external', href: `${githubBlobUrl(normalized)}${hashSuffix}` };
  }
  if (REPO_ROOT_DIRS.has(firstSegment)) {
    const looksLikeDirectory = pathPart.endsWith('/') || !normalized.split('/').pop()?.includes('.');
    const base = looksLikeDirectory ? githubTreeUrl(normalized) : githubBlobUrl(normalized);
    return { kind: 'external', href: `${base}${hashSuffix}` };
  }

  return null;
}

function normalizeRepoPath(relativePath: string, docDir: MarkdownDocDir): string | null {
  if (relativePath.startsWith('/')) return null;
  const parts = (docDir ? `${docDir}/${relativePath}` : relativePath).split('/');
  const resolved: string[] = [];
  for (const seg of parts) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (resolved.length === 0) return null;
      resolved.pop();
    } else {
      resolved.push(seg);
    }
  }
  return resolved.length > 0 ? resolved.join('/') : null;
}

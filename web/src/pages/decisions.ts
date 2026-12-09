export type DecisionRecord = {
  slug: string;
  id: string;
  title: string;
  date: string;
  status: string;
  statusShort: string;
  scope: string;
  source: string;
};

const rawModules = import.meta.glob<string>('../../../docs/decisions/*.md', {
  query: '?raw',
  import: 'default',
  eager: true,
});

function extractField(source: string, label: string): string {
  const re = new RegExp(`^-\\s+\\*\\*${label}:\\*\\*\\s+(.+)$`, 'm');
  const match = re.exec(source);
  return match?.[1]?.trim() ?? '';
}

function parseDecision(path: string, source: string): DecisionRecord {
  const filename = path.split('/').pop() ?? path;
  const slug = filename.replace(/\.md$/i, '');
  const h1Match = /^#\s+(.+)$/m.exec(source);
  const fullHeading = h1Match?.[1]?.trim() ?? slug;
  const idMatch = /^(ADR-\d+):\s*(.+)$/.exec(fullHeading);
  const id = idMatch?.[1] ?? `ADR-${slug.slice(0, 4)}`;
  const title = idMatch?.[2]?.trim() ?? fullHeading;
  const date = extractField(source, 'Date');
  const status = extractField(source, 'Status') || 'Accepted';
  const statusShort = status.split('(')[0]?.trim() || status;
  const scope = extractField(source, 'Scope');
  return {
    slug,
    id,
    title,
    date,
    status,
    statusShort,
    scope,
    source,
  };
}

export const DECISIONS: readonly DecisionRecord[] = Object.entries(rawModules)
  .map(([path, source]) => parseDecision(path, source))
  .sort((a, b) => a.slug.localeCompare(b.slug));

export function findDecision(slug: string | undefined): DecisionRecord | undefined {
  if (!slug) return undefined;
  return DECISIONS.find((record) => record.slug === slug);
}

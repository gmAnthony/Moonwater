import type { Catalog } from '../catalog/types.ts';

export type HomeStats = {
  snapshotId: string;
  isDevelopmentSnapshot: boolean;
  toolCount: number;
  recipeCount: number;
  domains: { id: string; label: string; count: number }[];
  browserModules: { count: number; minBytes: number; maxBytes: number } | undefined;
  /** Subjects (tools and recipes) whose recorded scientific validation is `not-provided`. */
  validationNotProvided: number;
  validationSubjects: number;
};

const DOMAIN_LABELS: Record<string, string> = {
  io: 'I/O',
};

export function domainLabel(domain: string): string {
  return DOMAIN_LABELS[domain] ?? domain.charAt(0).toUpperCase() + domain.slice(1);
}

/** Everything the home page says about catalog size comes from the sealed snapshot, never a hard-coded count. */
export function homeStats(catalog: Catalog): HomeStats {
  const toolIds = new Set(catalog.snapshot.tools.map((tool) => tool.ref.id));
  const domainTools = new Map<string, Set<string>>();
  for (const tool of catalog.snapshot.tools) {
    const ids = domainTools.get(tool.domain) ?? new Set<string>();
    ids.add(tool.ref.id);
    domainTools.set(tool.domain, ids);
  }
  const domains = [...domainTools.entries()]
    .map(([id, ids]) => ({ id, label: domainLabel(id), count: ids.size }))
    .sort((a, b) => b.count - a.count || a.label.localeCompare(b.label));

  const browser = catalog.snapshot.artifacts.filter((artifact) => artifact.target === 'wasm32-browser');
  const sizes = browser.map((artifact) => artifact.asset.bytes);
  const browserModules = browser.length
    ? { count: new Set(browser.map((artifact) => artifact.subject.id)).size, minBytes: Math.min(...sizes), maxBytes: Math.max(...sizes) }
    : undefined;

  const validation = catalog.documents.scientificValidation;
  return {
    snapshotId: catalog.snapshot.snapshotId,
    isDevelopmentSnapshot: catalog.snapshot.snapshotId.startsWith('dev-'),
    toolCount: toolIds.size,
    recipeCount: catalog.documents.recipes.length,
    domains,
    browserModules,
    validationNotProvided: validation.filter((entry) => entry.state === 'not-provided').length,
    validationSubjects: validation.length,
  };
}

/** Binary kibibytes, rounded to whole KiB, matching how artifact sizes are shown elsewhere. */
export function formatKiB(bytes: number): string {
  return `${Math.round(bytes / 1024).toLocaleString('en-US')} KiB`;
}

import type { Catalog } from '../catalog/types.ts';

/** One browser module per tool: the largest artifact if a tool ships several versions. */
export type ModuleSize = { id: string; bytes: number };

export type HomeStats = {
  snapshotId: string;
  isDevelopmentSnapshot: boolean;
  toolCount: number;
  recipeCount: number;
  domains: { id: string; label: string; count: number }[];
  browserModules: { count: number; minBytes: number; maxBytes: number; sizes: ModuleSize[] } | undefined;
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
  const perTool = new Map<string, number>();
  for (const artifact of browser) {
    const id = artifact.subject.id.replace(/^moonwater\./, '');
    perTool.set(id, Math.max(perTool.get(id) ?? 0, artifact.asset.bytes));
  }
  const moduleSizes = [...perTool.entries()].map(([id, bytes]) => ({ id, bytes })).sort((a, b) => a.bytes - b.bytes || a.id.localeCompare(b.id));
  const browserModules = browser.length
    ? { count: perTool.size, minBytes: moduleSizes[0].bytes, maxBytes: moduleSizes[moduleSizes.length - 1].bytes, sizes: moduleSizes }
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

import type { Catalog } from '../catalog/types.ts';

/** One browser module per tool: the largest artifact if a tool ships several versions. */
export type ModuleSize = { id: string; domain: string; bytes: number };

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
  const toolDomain = new Map(catalog.snapshot.tools.map((tool) => [tool.ref.id, tool.domain]));
  const perTool = new Map<string, ModuleSize>();
  for (const artifact of browser) {
    const id = artifact.subject.id.replace(/^moonwater\./, '');
    const bytes = Math.max(perTool.get(id)?.bytes ?? 0, artifact.asset.bytes);
    perTool.set(id, { id, domain: toolDomain.get(artifact.subject.id) ?? 'other', bytes });
  }
  const moduleSizes = [...perTool.values()].sort((a, b) => a.bytes - b.bytes || a.id.localeCompare(b.id));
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

export type DomainGroup = { domain: string; label: string; tools: ModuleSize[]; medianKiB: number };

export function median(values: number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

/** Tools grouped by domain, domains ordered by their median module size. */
export function groupByDomain(sizes: ModuleSize[]): DomainGroup[] {
  const groups = new Map<string, ModuleSize[]>();
  for (const size of sizes) groups.set(size.domain, [...(groups.get(size.domain) ?? []), size]);
  return [...groups.entries()]
    .map(([domain, tools]) => ({ domain, label: domainLabel(domain), tools, medianKiB: median(tools.map((tool) => tool.bytes / 1024)) }))
    .sort((a, b) => a.medianKiB - b.medianKiB || a.label.localeCompare(b.label));
}

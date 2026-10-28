export const sitePolicy = {
  maxInputBytes: 5 * 1024 * 1024,
  maxModuleAndAssetsBytes: 50 * 1024 * 1024,
  executeTimeoutMs: 30_000,
  previewBudgetBytes: 1024 * 1024,
  moduleArenaBytes: 64 * 1024,
} as const;

export const testedBrowsers = ['Google Chrome 156.0.8078.47 (Playwright Chrome channel, Linux)'] as const;

export function capTimeout(requested: number | undefined): number {
  const value = requested ?? sitePolicy.executeTimeoutMs;
  return Math.min(sitePolicy.executeTimeoutMs, Math.max(100, value));
}

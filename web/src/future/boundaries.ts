export type BuildRequest = {
  recipeId: string;
  recipeVersion: string;
  target: string;
};

export type BuildJobState = 'queued' | 'validating' | 'compiling' | 'checking' | 'ready' | 'failed' | 'canceled';

export type BuildService = {
  submit(request: BuildRequest): Promise<{ jobId: string }>;
};

export function configuredBuildService(): BuildService | null {
  return null;
}

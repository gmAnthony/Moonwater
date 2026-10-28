import { WorkbenchError } from './errors.ts';
import { sitePolicy } from './policy.ts';

export function assertAssetBudget(parts: {
  inputBytes: number;
  moduleBytes: number;
  expectedBytes: number;
  configBytes?: number;
}): void {
  if (parts.inputBytes > sitePolicy.maxInputBytes) {
    throw new WorkbenchError('limit', 'Input exceeds the 5 MiB browser policy limit. Execution was not started.');
  }
  if (parts.inputBytes + parts.moduleBytes + parts.expectedBytes > sitePolicy.maxModuleAndAssetsBytes) {
    throw new WorkbenchError('limit', 'Assets exceed the 50 MiB browser policy limit. Execution was not started.');
  }
  if (parts.configBytes !== undefined && parts.inputBytes + parts.configBytes > sitePolicy.moduleArenaBytes) {
    throw new WorkbenchError('limit', 'Input exceeds the calibration module arena (64 KiB). Execution was not started.');
  }
}

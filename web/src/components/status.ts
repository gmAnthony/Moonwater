import type { ToolVersion } from '../catalog/types.ts';
import type { BadgeKind } from './design.tsx';

export function maturityKind(maturity: ToolVersion['maturity']): BadgeKind {
  if (maturity === 'released') return 'pass';
  if (maturity === 'deprecated') return 'warn';
  if (maturity === 'planned') return 'skip';
  return 'quiet';
}

export function outcomeKind(outcome: string): BadgeKind {
  if (outcome === 'passed') return 'pass';
  if (outcome === 'failed') return 'fail';
  if (outcome === 'passed-with-documented-divergences') return 'warn';
  return 'skip';
}

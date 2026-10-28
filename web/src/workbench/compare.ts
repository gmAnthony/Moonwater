import { canonicalJson } from '../catalog/hash.ts';
import type { ComparisonPolicy } from '../catalog/types.ts';

export type Difference = { path: string; expected: string; observed: string };

export type Comparison =
  | { status: 'passed'; policyId: string; summary: string }
  | { status: 'failed'; policyId: string; summary: string; differences: Difference[]; truncated: boolean }
  | { status: 'unavailable'; summary: string }
  | { status: 'not-applicable'; summary: string };

const DIFF_LIMIT = 20;

export function compareOutput(
  policy: ComparisonPolicy | undefined,
  expected: Uint8Array,
  observed: Uint8Array,
): Comparison {
  if (!policy || policy.schemaVersion !== '1') {
    return {
      status: 'unavailable',
      summary: `Comparison unavailable. Policy ${policy?.id ?? '(missing)'} schema ${policy?.schemaVersion ?? '(missing)'} is not implemented. This is not a pass.`,
    };
  }
  if (policy.kind === 'raw-bytes') return compareRaw(policy, expected, observed);
  if (policy.kind === 'canonical-json') return compareCanonical(policy, expected, observed);
  return {
    status: 'unavailable',
    summary: `Comparison unavailable. Policy kind ${policy.kind} is not implemented. This is not a pass.`,
  };
}

function compareRaw(policy: ComparisonPolicy, expected: Uint8Array, observed: Uint8Array): Comparison {
  const same = expected.byteLength === observed.byteLength && expected.every((byte, index) => byte === observed[index]);
  if (same) return { status: 'passed', policyId: policy.id, summary: `Comparison passed under ${policy.id}.` };
  return {
    status: 'failed',
    policyId: policy.id,
    summary: `Comparison failed under ${policy.id}.`,
    differences: [{ path: '/', expected: `${expected.byteLength} bytes`, observed: `${observed.byteLength} bytes` }],
    truncated: false,
  };
}

function compareCanonical(policy: ComparisonPolicy, expected: Uint8Array, observed: Uint8Array): Comparison {
  const expectedValue = parseJson(expected);
  const observedValue = parseJson(observed);
  if (!expectedValue.ok || !observedValue.ok) {
    return {
      status: 'failed',
      policyId: policy.id,
      summary: `Comparison failed under ${policy.id}.`,
      differences: [{
        path: '/',
        expected: expectedValue.ok ? 'JSON' : 'not JSON',
        observed: observedValue.ok ? 'JSON' : 'not JSON',
      }],
      truncated: false,
    };
  }
  if (canonicalJson(expectedValue.value) === canonicalJson(observedValue.value)) {
    return { status: 'passed', policyId: policy.id, summary: `Comparison passed under ${policy.id}.` };
  }
  const differences: Difference[] = [];
  collectDiff(expectedValue.value, observedValue.value, '', differences);
  return {
    status: 'failed',
    policyId: policy.id,
    summary: `Comparison failed under ${policy.id}.`,
    differences: differences.slice(0, DIFF_LIMIT),
    truncated: differences.length > DIFF_LIMIT,
  };
}

function parseJson(bytes: Uint8Array): { ok: true; value: unknown } | { ok: false } {
  try {
    return { ok: true, value: JSON.parse(new TextDecoder().decode(bytes)) };
  } catch {
    return { ok: false };
  }
}

function collectDiff(expected: unknown, observed: unknown, path: string, out: Difference[]) {
  if (out.length >= DIFF_LIMIT) return;
  if (isRecord(expected) && isRecord(observed)) {
    const keys = [...new Set([...Object.keys(expected), ...Object.keys(observed)])].sort();
    for (const key of keys) {
      if (!(key in expected) || !(key in observed)) {
        pushDiff(out, `${path}/${key}`, key in expected ? expected[key] : '(missing)', key in observed ? observed[key] : '(missing)');
      } else {
        collectDiff(expected[key], observed[key], `${path}/${key}`, out);
      }
    }
    return;
  }
  if (Array.isArray(expected) && Array.isArray(observed)) {
    const length = Math.max(expected.length, observed.length);
    for (let index = 0; index < length; index += 1) {
      if (index >= expected.length || index >= observed.length) {
        pushDiff(out, `${path}/${index}`, index < expected.length ? expected[index] : '(missing)', index < observed.length ? observed[index] : '(missing)');
      } else {
        collectDiff(expected[index], observed[index], `${path}/${index}`, out);
      }
    }
    return;
  }
  if (!samePrimitive(expected, observed)) pushDiff(out, path || '/', expected, observed);
}

function pushDiff(out: Difference[], path: string, expected: unknown, observed: unknown) {
  if (out.length >= DIFF_LIMIT) return;
  out.push({ path, expected: show(expected), observed: show(observed) });
}

function show(value: unknown): string {
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  return text.length > 180 ? `${text.slice(0, 180)}…` : text;
}

function samePrimitive(expected: unknown, observed: unknown): boolean {
  return expected === observed;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function previewOutput(bytes: Uint8Array, budget: number): { text: string; truncated: boolean } {
  const truncated = bytes.byteLength > budget;
  const slice = truncated ? bytes.subarray(0, budget) : bytes;
  const text = new TextDecoder().decode(slice);
  return { text: truncated ? `${text}\n… Preview truncated.` : text, truncated };
}

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { CalibrationAdapter } from './adapter.ts';
import { compareOutput, previewOutput } from './compare.ts';
import { WorkbenchError } from './errors.ts';
import { assertAssetBudget } from './limits.ts';
import { sitePolicy } from './policy.ts';

const catalogDir = fileURLToPath(new URL('../../public/catalog/', import.meta.url));

describe('calibration adapter', () => {
  it('matches the sealed exact output and rejects an empty buffer as an input error', async () => {
    const wasm = readFileSync(join(catalogDir, 'assets/dev.byte-census/0.1.0/module.wasm'));
    const expected = readFileSync(join(catalogDir, 'assets/dev.byte-census/0.1.0/expected-exact.json'));
    const adapter = new CalibrationAdapter();
    await adapter.prepare(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));
    const result = await adapter.execute(new TextEncoder().encode('abc').buffer, {
      headBytes: 2,
      iterations: 0,
      label: 'census',
      op: 'byte_length',
    });
    expect(new Uint8Array(result.outputBytes)).toEqual(new Uint8Array(expected));
    await expect(adapter.execute(new ArrayBuffer(0), {
      headBytes: 0,
      iterations: 0,
      label: 'census',
      op: 'reject_empty',
    })).rejects.toMatchObject({ failure: 'input' });
    await expect(adapter.execute(new TextEncoder().encode('abc').buffer, {
      headBytes: 0,
      iterations: 0,
      label: 'census',
      op: 'trap',
    })).rejects.toBeInstanceOf(WorkbenchError);
    adapter.dispose();
  });
});

describe('comparison', () => {
  const exact = { id: 'policy.exact.canonical-json', version: '1', schemaVersion: '1', kind: 'canonical-json', summary: '' };
  const raw = { id: 'policy.exact.raw-bytes', version: '1', schemaVersion: '1', kind: 'raw-bytes', summary: '' };
  const future = { id: 'policy.numeric.future', version: '9', schemaVersion: '9', kind: 'numerical', summary: '' };

  it('shows a byteLength mismatch and does not treat an unknown policy as a pass', () => {
    const expected = new TextEncoder().encode('{"byteLength":999,"headHex":"6162","iterations":0,"label":"census","op":"byte_length"}');
    const observed = new TextEncoder().encode('{"byteLength":3,"headHex":"6162","iterations":0,"label":"census","op":"byte_length"}');
    const failed = compareOutput(exact, expected, observed);
    expect(failed.status).toBe('failed');
    if (failed.status === 'failed') expect(failed.differences.some((diff) => diff.path === '/byteLength')).toBe(true);
    expect(compareOutput(future, expected, observed).status).toBe('unavailable');
    expect(compareOutput(raw, expected, expected).status).toBe('passed');
    expect(compareOutput(raw, expected, observed).status).toBe('failed');
  });

  it('marks a truncated preview', () => {
    const bytes = new Uint8Array(sitePolicy.previewBudgetBytes + 5);
    const preview = previewOutput(bytes, sitePolicy.previewBudgetBytes);
    expect(preview.truncated).toBe(true);
    expect(preview.text).toContain('Preview truncated');
  });
});

describe('asset budget', () => {
  it('rejects an input over 5 MiB and a payload over the 64 KiB arena before execution', () => {
    expect(() => assertAssetBudget({
      inputBytes: sitePolicy.maxInputBytes + 1,
      moduleBytes: 10,
      expectedBytes: 0,
      configBytes: 0,
    })).toThrow(/5 MiB/);
    expect(() => assertAssetBudget({
      inputBytes: sitePolicy.moduleArenaBytes,
      moduleBytes: 10,
      expectedBytes: 0,
      configBytes: 1,
    })).toThrow(/64 KiB/);
    expect(() => assertAssetBudget({
      inputBytes: 10,
      moduleBytes: sitePolicy.maxModuleAndAssetsBytes,
      expectedBytes: 1,
    })).toThrow(/50 MiB/);
  });
});

describe('run identity', () => {
  it('ignores a result from a replaced run', () => {
    expect(acceptRun(4, 4)).toBe(true);
    expect(acceptRun(5, 4)).toBe(false);
  });
});

export function acceptRun(activeRunId: number, messageRunId: number): boolean {
  return activeRunId === messageRunId;
}

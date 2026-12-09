import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import {
  CalibrationAdapter,
  MoonwaterAbiV1Adapter,
  MoonwaterAbiV2Adapter,
  encodeMoonwaterAbiV2Inputs,
} from './adapter.ts';
import { compareOutput, previewOutput } from './compare.ts';
import { WorkbenchError } from './errors.ts';
import { assertAssetBudget } from './limits.ts';
import { sitePolicy } from './policy.ts';

// The test catalog: real tools plus the labeled development fixtures.
const catalogDir = fileURLToPath(new URL('../../e2e/fixture-public/catalog/', import.meta.url));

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

describe('moonwater-abi-v1 adapter', () => {
  it('executes moonwater.seq-stats WASM on FASTA/FASTQ, handles >64 KiB inputs, and maps malformed input errors', async () => {
    const wasm = readFileSync(join(catalogDir, 'assets/moonwater.seq-stats/0.1.0/moonwater_seq_stats_wasm.wasm'));
    const fastaInput = readFileSync(join(catalogDir, 'assets/moonwater.seq-stats/0.1.0/mixed-contigs.fa'));
    const fastaExpected = readFileSync(join(catalogDir, 'assets/moonwater.seq-stats/0.1.0/expected-mixed-contigs.json'));
    const adapter = new MoonwaterAbiV1Adapter();
    await adapter.prepare(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));

    const result = await adapter.execute(
      fastaInput.buffer.slice(fastaInput.byteOffset, fastaInput.byteOffset + fastaInput.byteLength),
      { format: 'fasta' },
    );
    expect(new Uint8Array(result.outputBytes)).toEqual(new Uint8Array(fastaExpected));

    // Confirm inputs larger than the 64 KiB calibration arena work under moonwater-abi-v1.
    const bigFasta = new TextEncoder().encode(`>big\n${'ACGT'.repeat(25_000)}\n`);
    expect(bigFasta.byteLength).toBeGreaterThan(sitePolicy.moduleArenaBytes);
    expect(() => assertAssetBudget({
      inputBytes: bigFasta.byteLength,
      moduleBytes: wasm.byteLength,
      expectedBytes: 0,
      configBytes: 18,
      adapterId: 'moonwater-abi-v1',
    })).not.toThrow();
    const bigResult = await adapter.execute(bigFasta.buffer, { format: 'fasta' });
    expect((bigResult.preview as { totalBases: number }).totalBases).toBe(100_000);

    await expect(
      adapter.execute(new TextEncoder().encode('@r1\nACGT\n+\n!!\n').buffer, { format: 'fastq' }),
    ).rejects.toMatchObject({ failure: 'input' });

    await expect(
      adapter.execute(new TextEncoder().encode('>a\nA\n').buffer, { format: 'bam' }),
    ).rejects.toMatchObject({ failure: 'config' });

    adapter.dispose();
  });
});

describe('moonwater-abi-v2 adapter', () => {
  it('encodes ports in canonical ascending UTF-8 order and executes moonwater.bed-intersect across all 3 modes', async () => {
    // Verify canonical encoding sorts unsorted keys ("b" before "a" -> "a" then "b").
    const env = encodeMoonwaterAbiV2Inputs({
      b: new TextEncoder().encode('beta'),
      a: new TextEncoder().encode('al'),
    });
    const view = new DataView(env.buffer, env.byteOffset, env.byteLength);
    expect(view.getUint32(0, true)).toBe(2);
    expect(view.getUint32(4, true)).toBe(1);
    expect(new TextDecoder().decode(env.slice(8, 9))).toBe('a');
    expect(view.getUint32(9, true)).toBe(2);

    const wasm = readFileSync(join(catalogDir, 'assets/moonwater.bed-intersect/0.1.0/moonwater_bed_intersect_wasm.wasm'));
    const aBytes = readFileSync(join(catalogDir, 'assets/moonwater.bed-intersect/0.1.0/a-intersect.bed'));
    const bBytes = readFileSync(join(catalogDir, 'assets/moonwater.bed-intersect/0.1.0/b-intersect.bed'));
    const expIntersect = readFileSync(join(catalogDir, 'assets/moonwater.bed-intersect/0.1.0/expected-intersect.bed'));
    const expKeepA = readFileSync(join(catalogDir, 'assets/moonwater.bed-intersect/0.1.0/expected-keep-a.bed'));
    const expExcludeA = readFileSync(join(catalogDir, 'assets/moonwater.bed-intersect/0.1.0/expected-exclude-a.bed'));

    const adapter = new MoonwaterAbiV2Adapter();
    await adapter.prepare(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));

    const toBuf = (buf: Buffer): ArrayBuffer => {
      const copy = new Uint8Array(buf.byteLength);
      copy.set(buf);
      return copy.buffer;
    };
    const rIntersect = await adapter.executeMulti({ b: toBuf(bBytes), a: toBuf(aBytes) }, { mode: 'intersect' });
    expect(new Uint8Array(rIntersect.outputBytes)).toEqual(new Uint8Array(expIntersect));

    const rKeep = await adapter.executeMulti({ a: toBuf(aBytes), b: toBuf(bBytes) }, { mode: 'keep-a' });
    expect(new Uint8Array(rKeep.outputBytes)).toEqual(new Uint8Array(expKeepA));

    const rExclude = await adapter.executeMulti({ a: toBuf(aBytes), b: toBuf(bBytes) }, { mode: 'exclude-a' });
    expect(new Uint8Array(rExclude.outputBytes)).toEqual(new Uint8Array(expExcludeA));

    // Malformed BED interval maps to scientific input error.
    await expect(
      adapter.executeMulti(
        { a: new TextEncoder().encode('chr1\t50\t30\n').buffer, b: toBuf(bBytes) },
        { mode: 'intersect' },
      ),
    ).rejects.toMatchObject({ failure: 'input' });

    // Missing port or invalid mode maps to config error.
    await expect(
      adapter.executeMulti({ a: toBuf(aBytes) }, { mode: 'intersect' }),
    ).rejects.toMatchObject({ failure: 'config' });

    await expect(
      adapter.executeMulti({ a: toBuf(aBytes), b: toBuf(bBytes) }, { mode: 'bogus' }),
    ).rejects.toMatchObject({ failure: 'config' });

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

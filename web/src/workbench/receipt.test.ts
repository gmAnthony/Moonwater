import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { sha256Hex } from '../catalog/hash.ts';
import { MoonwaterAbiV2Adapter } from './adapter.ts';
import {
  MOONWATER_VERSION,
  RECEIPT_SCHEMA_VERSION,
  buildRecipeReceipt,
  buildToolReceipt,
  compareReceiptVerification,
  parseReceiptJson,
} from './receipt.ts';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const catalogDir = fileURLToPath(new URL('../../e2e/fixture-public/catalog/', import.meta.url));

const HEX_A = 'a'.repeat(64);
const HEX_B = 'b'.repeat(64);
const HEX_C = 'c'.repeat(64);

describe('ADR-0008 tool provenance receipts', () => {
  it('builds canonical ADR-0008 JSON with sorted keys, trailing newline, and zero timestamps/paths', () => {
    const json = buildToolReceipt({
      tool: { id: 'moonwater.seq-stats', version: '1.0.0' },
      config: { format: 'fasta' },
      decompress: 'gzip',
      inputs: {
        sequences: { bytes: 102, sha256: HEX_A },
      },
      output: { bytes: 176, sha256: HEX_B },
    });

    const expected = `{"config":{"format":"fasta"},"decompress":"gzip","inputs":{"sequences":{"bytes":102,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"${MOONWATER_VERSION}","output":{"bytes":176,"sha256":"${HEX_B}"},"schemaVersion":"${RECEIPT_SCHEMA_VERSION}","tool":{"id":"moonwater.seq-stats","version":"1.0.0"}}\n`;
    expect(json).toBe(expected);
    expect(json.endsWith('\n')).toBe(true);
    expect(json).not.toMatch(/timestamp|hostname|filename|path/i);

    const parsed = parseReceiptJson(json);
    expect(parsed.ok).toBe(true);
    if (parsed.ok) {
      expect(parsed.receipt.schemaVersion).toBe('1');
      expect(parsed.receipt.kind).toBe('tool');
      expect(parsed.receipt.decompress).toBe('gzip');
      expect(parsed.receipt.inputs.sequences).toEqual({ bytes: 102, sha256: HEX_A });
      expect(parsed.receipt.output).toEqual({ bytes: 176, sha256: HEX_B });
    }
  });

  it('sorts multi-input ports and nested config keys canonically', () => {
    const json = buildToolReceipt({
      tool: { id: 'moonwater.vcf-bed-intersect', version: '1.0.0' },
      config: { mode: 'keep', chromMismatchPolicy: 'reject' },
      decompress: null,
      inputs: {
        variants: { bytes: 819, sha256: HEX_B },
        regions: { bytes: 298, sha256: HEX_A },
      },
      output: { bytes: 584, sha256: HEX_C },
    });

    const expected = `{"config":{"chromMismatchPolicy":"reject","mode":"keep"},"decompress":null,"inputs":{"regions":{"bytes":298,"sha256":"${HEX_A}"},"variants":{"bytes":819,"sha256":"${HEX_B}"}},"kind":"tool","moonwaterVersion":"${MOONWATER_VERSION}","output":{"bytes":584,"sha256":"${HEX_C}"},"schemaVersion":"1","tool":{"id":"moonwater.vcf-bed-intersect","version":"1.0.0"}}\n`;
    expect(json).toBe(expected);
  });

  it('strictly rejects malformed, non-tool, tampered, and extra-key receipts', () => {
    const badCases = [
      '{not json',
      '[]',
      // Wrong schemaVersion
      `{"config":{},"decompress":null,"inputs":{"sequences":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"2","tool":{"id":"t","version":"0.1.0"}}`,
      // Recipe kind (not tool)
      `{"decompress":null,"inputs":{"input":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"recipe","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"recipe":{"id":"r","sha256":"${HEX_C}","version":"0.1.0"},"schemaVersion":"1"}`,
      // Uppercase SHA-256
      `{"config":{},"decompress":null,"inputs":{"sequences":{"bytes":1,"sha256":"${HEX_A.toUpperCase()}"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"0.1.0"}}`,
      // Short SHA-256
      `{"config":{},"decompress":null,"inputs":{"sequences":{"bytes":1,"sha256":"abcd"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"0.1.0"}}`,
      // Negative bytes
      `{"config":{},"decompress":null,"inputs":{"sequences":{"bytes":-1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"0.1.0"}}`,
      // Fractional bytes
      `{"config":{},"decompress":null,"inputs":{"sequences":{"bytes":1.5,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"0.1.0"}}`,
      // Unexpected timestamp key
      `{"config":{},"decompress":null,"inputs":{"sequences":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","timestamp":"2026-01-01","tool":{"id":"t","version":"0.1.0"}}`,
      // Unsupported decompress codec
      `{"config":{},"decompress":"zstd","inputs":{"sequences":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"0.1.0"}}`,
      // Empty inputs
      `{"config":{},"decompress":null,"inputs":{},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"0.1.0"}}`,
      // Non-object config
      `{"config":[],"decompress":null,"inputs":{"sequences":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"0.1.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"0.1.0"}}`,
    ];

    for (const raw of badCases) {
      const parsed = parseReceiptJson(raw);
      expect(parsed.ok, `expected rejection for: ${raw}`).toBe(false);
    }
  });

  it('compares receipt digests and reports structured pass/mismatch diagnostics', () => {
    const raw = buildToolReceipt({
      tool: { id: 'moonwater.bed-intersect', version: '1.0.0' },
      config: { mode: 'intersect' },
      decompress: null,
      inputs: {
        a: { bytes: 270, sha256: HEX_A },
        b: { bytes: 273, sha256: HEX_B },
      },
      output: { bytes: 59, sha256: HEX_C },
    });
    const parsed = parseReceiptJson(raw);
    expect(parsed.ok).toBe(true);
    if (!parsed.ok) return;

    const okNoSupplied = compareReceiptVerification(
      parsed.receipt,
      { a: { bytes: 270, sha256: HEX_A }, b: { bytes: 273, sha256: HEX_B } },
      { bytes: 59, sha256: HEX_C },
    );
    expect(okNoSupplied).toEqual({
      verified: true,
      inputMatch: true,
      recomputedMatch: true,
      outputMatch: null,
      mismatches: [],
    });

    const okWithSupplied = compareReceiptVerification(
      parsed.receipt,
      { a: { bytes: 270, sha256: HEX_A }, b: { bytes: 273, sha256: HEX_B } },
      { bytes: 59, sha256: HEX_C },
      { bytes: 59, sha256: HEX_C },
      {
        tool: { id: 'moonwater.bed-intersect', version: '1.0.0' },
        config: { mode: 'intersect' },
        decompress: null,
      },
    );
    expect(okWithSupplied).toEqual({
      verified: true,
      inputMatch: true,
      recomputedMatch: true,
      outputMatch: true,
      mismatches: [],
    });

    const tampered = compareReceiptVerification(
      parsed.receipt,
      { a: { bytes: 270, sha256: HEX_C }, b: { bytes: 273, sha256: HEX_B } },
      { bytes: 58, sha256: HEX_A },
      { bytes: 59, sha256: HEX_B },
      {
        tool: { id: 'moonwater.bed-merge', version: '1.0.0' },
        config: { mode: 'keep-a' },
        decompress: 'gzip',
      },
    );
    expect(tampered.verified).toBe(false);
    expect(tampered.inputMatch).toBe(false);
    expect(tampered.recomputedMatch).toBe(false);
    expect(tampered.outputMatch).toBe(false);
    expect(tampered.mismatches.some((m) => m.includes('tool mismatch'))).toBe(true);
    expect(tampered.mismatches.some((m) => m.includes('config mismatch'))).toBe(true);
    expect(tampered.mismatches.some((m) => m.includes('decompress mismatch'))).toBe(true);
    expect(tampered.mismatches.some((m) => m.includes('input port `a` mismatch'))).toBe(true);
    expect(tampered.mismatches.some((m) => m.includes('output mismatch (recomputed)'))).toBe(true);
    expect(tampered.mismatches.some((m) => m.includes('output mismatch (supplied)'))).toBe(true);
  });

  it('matches real CLI `moonwater run ... --receipt` output byte-for-byte (cross-compatibility)', async () => {
    // 1. Execute moonwater.bed-intersect WASM (moonwater-abi-v2) on canonical fixtures.
    const wasm = readFileSync(join(catalogDir, 'assets/moonwater.bed-intersect/1.0.0/moonwater_bed_intersect_wasm.wasm'));
    const aPath = join(repoRoot, 'crates/bed-intersect/fixtures/a.bed');
    const bPath = join(repoRoot, 'crates/bed-intersect/fixtures/b.bed');
    const aBytes = readFileSync(aPath);
    const bBytes = readFileSync(bPath);

    const adapter = new MoonwaterAbiV2Adapter();
    await adapter.prepare(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));
    const toBuf = (buf: Buffer): ArrayBuffer => {
      const copy = new Uint8Array(buf.byteLength);
      copy.set(buf);
      return copy.buffer;
    };
    const wasmRes = await adapter.executeMulti({ a: toBuf(aBytes), b: toBuf(bBytes) }, { mode: 'intersect' });
    adapter.dispose();
    const wasmOut = new Uint8Array(wasmRes.outputBytes);

    const browserReceipt = buildToolReceipt({
      tool: { id: 'moonwater.bed-intersect', version: '1.0.0' },
      config: { mode: 'intersect' },
      decompress: null,
      inputs: {
        a: { bytes: aBytes.byteLength, sha256: await sha256Hex(aBytes) },
        b: { bytes: bBytes.byteLength, sha256: await sha256Hex(bBytes) },
      },
      output: { bytes: wasmOut.byteLength, sha256: await sha256Hex(wasmOut) },
    });

    // Exact canonical ADR-0008 receipt emitted by `moonwater run moonwater.bed-intersect --config '{"mode":"intersect"}' --input-port a=a.bed --input-port b=b.bed --receipt ...`
    const goldenCliBedReceipt = '{"config":{"mode":"intersect"},"decompress":null,"inputs":{"a":{"bytes":270,"sha256":"dd244da86bf8459f203260b46df7568db517281aa8a1addb12e8ee3bde97e1ef"},"b":{"bytes":273,"sha256":"73d2226f5cc71dd48c9454d701a95c0a65c121b734adef2e7ff3998573036a11"}},"kind":"tool","moonwaterVersion":"1.2.0","output":{"bytes":59,"sha256":"524cc9d242df83ab69ee197a25d3a3f6c1665cd757b9eae2617d0f7d54b226b6"},"schemaVersion":"1","tool":{"id":"moonwater.bed-intersect","version":"1.0.0"}}\n';
    expect(browserReceipt).toBe(goldenCliBedReceipt);

    // 2. If the compiled `moonwater` CLI binary is available locally, run it live and compare byte-for-byte!
    const candidates = [
      process.env.MOONWATER_BIN,
      join(repoRoot, 'target/debug/moonwater'),
      join(repoRoot, 'target/release/moonwater'),
    ].filter((p): p is string => Boolean(p));
    const cliBin = candidates.find((p) => existsSync(p));
    if (cliBin) {
      const work = mkdtempSync(join(tmpdir(), 'mw-receipt-cross-'));
      try {
        const cliBedReceiptPath = join(work, 'bed-intersect.receipt.json');
        execFileSync(
          cliBin,
          [
            'run',
            'moonwater.bed-intersect',
            '--config',
            '{"mode":"intersect"}',
            '--input-port',
            `a=${aPath}`,
            '--input-port',
            `b=${bPath}`,
            '--receipt',
            cliBedReceiptPath,
          ],
          { stdio: ['ignore', 'ignore', 'pipe'] },
        );
        const cliBedReceipt = readFileSync(cliBedReceiptPath, 'utf8');
        expect(browserReceipt).toBe(cliBedReceipt);

        // Also cross-check single-input gzip receipt byte-for-byte against CLI!
        const gzPath = join(repoRoot, 'crates/gzip-decompress/fixtures/sample.fa.gz');
        const gzBytes = readFileSync(gzPath);
        const cliGzReceiptPath = join(work, 'seq-stats-gz.receipt.json');
        const cliGzOut = execFileSync(
          cliBin,
          [
            'run',
            'moonwater.seq-stats',
            '--config',
            '{"format":"fasta"}',
            '--decompress',
            'gzip',
            '--input',
            gzPath,
            '--receipt',
            cliGzReceiptPath,
          ],
          { stdio: ['ignore', 'pipe', 'pipe'] },
        );
        const cliGzReceipt = readFileSync(cliGzReceiptPath, 'utf8');
        const builtGzReceipt = buildToolReceipt({
          tool: { id: 'moonwater.seq-stats', version: '1.0.0' },
          config: { format: 'fasta' },
          decompress: 'gzip',
          inputs: {
            sequences: { bytes: gzBytes.byteLength, sha256: await sha256Hex(gzBytes) },
          },
          output: { bytes: cliGzOut.byteLength, sha256: await sha256Hex(cliGzOut) },
        });
        expect(builtGzReceipt).toBe(cliGzReceipt);
      } finally {
        rmSync(work, { recursive: true, force: true });
      }
    }
  });

  it('builds canonical ADR-0008 / ADR-0011 multi-input recipe receipts with sorted port keys', () => {
    const json = buildRecipeReceipt({
      recipe: {
        id: 'moonwater.clinical-panel-vcf-qc',
        version: '1.0.0',
        sha256: HEX_C,
      },
      decompress: null,
      inputs: {
        variants: { bytes: 256, sha256: HEX_A },
        panel: { bytes: 64, sha256: HEX_B },
      },
      output: { bytes: 128, sha256: HEX_A },
    });
    expect(json).toBe(
      `{"decompress":null,"inputs":{"panel":{"bytes":64,"sha256":"${HEX_B}"},"variants":{"bytes":256,"sha256":"${HEX_A}"}},"kind":"recipe","moonwaterVersion":"${MOONWATER_VERSION}","output":{"bytes":128,"sha256":"${HEX_A}"},"recipe":{"id":"moonwater.clinical-panel-vcf-qc","sha256":"${HEX_C}","version":"1.0.0"},"schemaVersion":"${RECEIPT_SCHEMA_VERSION}"}\n`,
    );
  });

  it('builds, parses, and verifies per-port decompress maps in multi-input tool receipts', () => {
    const json = buildToolReceipt({
      tool: { id: 'moonwater.fastq-pair-check', version: '1.0.0' },
      config: { idMatching: 'illumina', mismatchPolicy: 'report' },
      decompress: { r2: 'gzip', r1: 'gzip' },
      inputs: {
        r2: { bytes: 120, sha256: HEX_B },
        r1: { bytes: 118, sha256: HEX_A },
      },
      output: { bytes: 180, sha256: HEX_C },
    });
    expect(json).toBe(
      `{"config":{"idMatching":"illumina","mismatchPolicy":"report"},"decompress":{"r1":"gzip","r2":"gzip"},"inputs":{"r1":{"bytes":118,"sha256":"${HEX_A}"},"r2":{"bytes":120,"sha256":"${HEX_B}"}},"kind":"tool","moonwaterVersion":"${MOONWATER_VERSION}","output":{"bytes":180,"sha256":"${HEX_C}"},"schemaVersion":"${RECEIPT_SCHEMA_VERSION}","tool":{"id":"moonwater.fastq-pair-check","version":"1.0.0"}}\n`,
    );

    const parsed = parseReceiptJson(json);
    expect(parsed.ok).toBe(true);
    if (parsed.ok) {
      expect(parsed.receipt.decompress).toEqual({ r1: 'gzip', r2: 'gzip' });
      const ok = compareReceiptVerification(
        parsed.receipt,
        {
          r1: { bytes: 118, sha256: HEX_A },
          r2: { bytes: 120, sha256: HEX_B },
        },
        { bytes: 180, sha256: HEX_C },
        null,
        { decompress: { r1: 'gzip', r2: 'gzip' } },
      );
      expect(ok.verified).toBe(true);

      const bad = compareReceiptVerification(
        parsed.receipt,
        {
          r1: { bytes: 118, sha256: HEX_A },
          r2: { bytes: 120, sha256: HEX_B },
        },
        { bytes: 180, sha256: HEX_C },
        null,
        { decompress: { r1: 'gzip' } },
      );
      expect(bad.verified).toBe(false);
      expect(bad.mismatches.some((m) => m.includes('decompress mismatch'))).toBe(true);
    }

    // Reject empty map, unknown port in map, or unsupported codec in map.
    expect(
      parseReceiptJson(
        `{"config":{},"decompress":{},"inputs":{"r1":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"1.2.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"1.0.0"}}`,
      ).ok,
    ).toBe(false);
    expect(
      parseReceiptJson(
        `{"config":{},"decompress":{"missing":"gzip"},"inputs":{"r1":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"1.2.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"1.0.0"}}`,
      ).ok,
    ).toBe(false);
    expect(
      parseReceiptJson(
        `{"config":{},"decompress":{"r1":"zstd"},"inputs":{"r1":{"bytes":1,"sha256":"${HEX_A}"}},"kind":"tool","moonwaterVersion":"1.2.0","output":{"bytes":1,"sha256":"${HEX_B}"},"schemaVersion":"1","tool":{"id":"t","version":"1.0.0"}}`,
      ).ok,
    ).toBe(false);
  });
});

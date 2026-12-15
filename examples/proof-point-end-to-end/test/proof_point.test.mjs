/**
 * Node 22+ zero-dependency test suite for `examples/proof-point-end-to-end/`.
 *
 * License: MIT OR Apache-2.0
 * Notice: Verifies component conformance & Native CLI === @moonwater/wasm parity
 * only (`scientificValidation: "not-provided"`).
 */

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  copyFileSync,
  mkdtempSync,
  readFileSync,
  rmSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

const TEST_DIR = dirname(fileURLToPath(import.meta.url));
const EXAMPLE_DIR = resolve(TEST_DIR, '..');
const RUN_PROOF_POINT_PY = join(EXAMPLE_DIR, 'run_proof_point.py');
const VERIFY_WASM_MJS = join(EXAMPLE_DIR, 'verify_browser_wasm_parity.mjs');

describe('examples/proof-point-end-to-end', () => {
  it('runs Proof Points A & B in Python, verifies exact parity vs Unix/Python oracles, and verifies CLI == @moonwater/wasm byte-for-byte parity', () => {
    const workDir = mkdtempSync(join(tmpdir(), 'mw-pp-test-'));
    try {
      const pyReportPath = join(workDir, 'py_report.json');
      const pyProc = spawnSync(
        'python3',
        [RUN_PROOF_POINT_PY, '--out-dir', workDir, '--json', pyReportPath],
        { encoding: 'utf8' },
      );
      assert.equal(
        pyProc.status,
        0,
        `run_proof_point.py failed:\nSTDOUT:\n${pyProc.stdout}\nSTDERR:\n${pyProc.stderr}`,
      );

      const pyReport = JSON.parse(readFileSync(pyReportPath, 'utf8'));
      assert.equal(pyReport.scientificValidation, 'not-provided');

      // Proof Point A assertions
      const pa = pyReport.proofPointA;
      assert.equal(pa.exactNumericalParity, true);
      assert.equal(pa.receiptVerified, true);
      assert.equal(pa.moonwater.subprocesses, 1);
      assert.equal(pa.moonwater.tempFileCount, 0);
      assert.ok(pa.legacy.subprocesses >= 7);
      assert.ok(pa.legacy.tempFileCount >= 9);
      assert.equal(pa.legacy.traps.defaultBcftoolsT_droppedExonBoundaryDel, true);
      assert.equal(pa.legacy.traps.ensemblMismatchBcftoolsR_exitCode, 0);
      assert.equal(pa.legacy.traps.ensemblMismatchBcftoolsR_records, 0);
      assert.equal(pa.moonwater.contigMismatchGuardrail.exitCode, 2);
      assert.equal(pa.moonwater.contigMismatchGuardrail.errorKind, 'chrom_naming_mismatch');
      assert.equal(pa.moonwater.contigMismatchGuardrail.leakedStdoutBytes, 0);

      // Proof Point B assertions
      const pb = pyReport.proofPointB;
      assert.equal(pb.classPredictionMatch, true);
      assert.equal(pb.receiptVerified, true);
      assert.equal(pb.probeStats.totalProbes, 1024);
      assert.equal(pb.moonwater.predictedLabel, 'Subtype_B');
      assert.ok(pb.maxProbabilityDelta <= 1e-6);

      // Native CLI == @moonwater/wasm parity (default chunk size)
      const wasmReportPath = join(workDir, 'wasm_report.json');
      const wasmProc = spawnSync(
        process.execPath,
        [VERIFY_WASM_MJS, '--inputs-dir', workDir, '--json', wasmReportPath],
        { encoding: 'utf8' },
      );
      assert.equal(
        wasmProc.status,
        0,
        `verify_browser_wasm_parity.mjs failed:\nSTDOUT:\n${wasmProc.stdout}\nSTDERR:\n${wasmProc.stderr}`,
      );

      const wasmReport = JSON.parse(readFileSync(wasmReportPath, 'utf8'));
      assert.equal(wasmReport.scientificValidation, 'not-provided');
      assert.equal(wasmReport.allModulesZeroHostImports, true);
      assert.equal(wasmReport.sealedModulesInspected, 11);

      for (const item of [wasmReport.proofPointA, wasmReport.proofPointB]) {
        assert.equal(item.byteForByteOutputParity, true);
        assert.equal(item.byteForByteReceiptParity, true);
        assert.equal(item.nativeOfflineReceiptVerified, true);
        assert.equal(item.streamedStepCount, 4);
      }

      // Constitution Article 5: small chunk size (256 B) produces identical output & receipts
      const wasmSmallChunkPath = join(workDir, 'wasm_report_256.json');
      const wasmSmallProc = spawnSync(
        process.execPath,
        [
          VERIFY_WASM_MJS,
          '--inputs-dir',
          workDir,
          '--chunk-bytes',
          '256',
          '--json',
          wasmSmallChunkPath,
        ],
        { encoding: 'utf8' },
      );
      assert.equal(
        wasmSmallProc.status,
        0,
        `verify_browser_wasm_parity.mjs (--chunk-bytes 256) failed:\n${wasmSmallProc.stderr}`,
      );
      const wasmSmall = JSON.parse(readFileSync(wasmSmallChunkPath, 'utf8'));
      assert.equal(wasmSmall.proofPointA.outputSha256, wasmReport.proofPointA.outputSha256);
      assert.equal(wasmSmall.proofPointB.outputSha256, wasmReport.proofPointB.outputSha256);

      // Exercise `--giab-dir` mode using GIAB-named VCF + BED files
      const giabWork = mkdtempSync(join(tmpdir(), 'mw-pp-giab-test-'));
      try {
        copyFileSync(pa.inputs.variants, join(giabWork, 'giab_hg002_cmrg.vcf'));
        copyFileSync(pa.inputs.panel, join(giabWork, 'giab_hg002_cmrg.bed'));
        const giabReportPath = join(workDir, 'giab_report.json');
        const giabProc = spawnSync(
          'python3',
          [RUN_PROOF_POINT_PY, '--giab-dir', giabWork, '--json', giabReportPath],
          { encoding: 'utf8' },
        );
        assert.equal(
          giabProc.status,
          0,
          `run_proof_point.py --giab-dir failed:\nSTDOUT:\n${giabProc.stdout}\nSTDERR:\n${giabProc.stderr}`,
        );
        const giabReport = JSON.parse(readFileSync(giabReportPath, 'utf8'));
        assert.equal(giabReport.proofPointAGiab.exactNumericalParity, true);
        assert.equal(giabReport.proofPointAGiab.receiptVerified, true);
        assert.equal(giabReport.proofPointAGiab.contigMismatchCaught, true);
      } finally {
        rmSync(giabWork, { recursive: true, force: true });
      }
    } finally {
      rmSync(workDir, { recursive: true, force: true });
    }
  });
});

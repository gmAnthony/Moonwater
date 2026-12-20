import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { MoonwaterWasmError, runMoonwaterTool } from '../dist/abi.js';
import { buildFaiFromText, parseFaiIndex } from '../dist/indexing.js';
import {
  normalizeChrom,
  runIndexedBedNuc,
  runIndexedVcfNormalize,
} from '../dist/indexed-ref.js';

const ROOT = resolve(fileURLToPath(new URL('../../..', import.meta.url)));
const VCF_NORM_WASM_PATH = resolve(
  ROOT,
  'web/public/catalog/assets/moonwater.vcf-normalize/1.0.0/moonwater_vcf_normalize_wasm.wasm',
);
const BED_NUC_WASM_PATH = resolve(
  ROOT,
  'web/public/catalog/assets/moonwater.bed-nuc/1.0.0/moonwater_bed_nuc_wasm.wasm',
);

const VCF_NORM_WASM = readFileSync(VCF_NORM_WASM_PATH);
const BED_NUC_WASM = readFileSync(BED_NUC_WASM_PATH);

const ENCODER = new TextEncoder();
const DECODER = new TextDecoder();

function createTestSink() {
  const written = [];
  let finished = 0;
  let aborted = 0;
  let abortReason = null;
  return {
    sink: {
      async write(chunk) {
        // Yield a microtask to verify async backpressure & no stale WASM memory views.
        await Promise.resolve();
        written.push(new Uint8Array(chunk));
      },
      async finish() {
        await Promise.resolve();
        finished += 1;
      },
      async abort(reason) {
        await Promise.resolve();
        aborted += 1;
        abortReason = reason;
      },
    },
    getBytes() {
      const total = written.reduce((acc, c) => acc + c.byteLength, 0);
      const out = new Uint8Array(total);
      let off = 0;
      for (const c of written) {
        out.set(c, off);
        off += c.byteLength;
      }
      return out;
    },
    get totalBytes() {
      return written.reduce((acc, c) => acc + c.byteLength, 0);
    },
    get writeCalls() {
      return written.length;
    },
    get finished() {
      return finished;
    },
    get aborted() {
      return aborted;
    },
    get abortReason() {
      return abortReason;
    },
  };
}

function makeSyntheticGenome() {
  // Include a large unused decoy contig (120 KB) so we can prove Blob.slice()
  // never reads untouched contigs.
  const decoyLine = 'ACGTACGTAC'.repeat(6); // 60 bp
  const decoySeq = Array.from({ length: 2000 }, () => decoyLine).join('\n'); // 120,000 bp
  const fastaText = [
    '>chrDecoy large untouched chromosome',
    decoySeq,
    '>chr1 synthetic',
    'AAAAACGTAC',
    'GTAAAACCCC',
    '>chr2 mixed case',
    'GGGTTTuuuAAA',
    'acgtNNNNACGT',
    '>chr3 repeat',
    'CACACACACATG',
    '',
  ].join('\n');
  const faiText = buildFaiFromText(fastaText);
  return {
    fastaText,
    fastaBytes: ENCODER.encode(fastaText),
    fastaBlob: new Blob([fastaText]),
    faiText,
    fai: parseFaiIndex(faiText),
  };
}

test('normalizeChrom matches Moonwater canonical contig rules', () => {
  assert.equal(normalizeChrom('chr1'), '1');
  assert.equal(normalizeChrom('CHR1'), '1');
  assert.equal(normalizeChrom('chrX'), 'x');
  assert.equal(normalizeChrom('MT'), 'm');
  assert.equal(normalizeChrom('chrMT'), 'm');
  assert.equal(normalizeChrom('chrM'), 'm');
  assert.equal(normalizeChrom('chr'), 'chr');
});

test('runIndexedVcfNormalize matches whole-reference runMoonwaterTool byte-for-byte on sorted and interleaved contigs', async () => {
  const { fastaBytes, fastaBlob, faiText } = makeSyntheticGenome();

  const sortedVcfText = [
    '##fileformat=VCFv4.2',
    '##INFO=<ID=DP,Number=1,Type=Integer,Description="Depth">',
    '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
    'chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\tDP=20',
    'chr1\t6\tsnv1\tC\tT\t95\tPASS\tDP=35',
    'chr2\t4\tsnv2\tT\tC\t90\tPASS\tDP=30',
    'chr2\t10\tins1\tAAA\tAAAAA\t70\tPASS\tDP=15',
    'chr3\t7\tdel2\tCACA\tCA\t60\tPASS\tDP=10',
    '',
  ].join('\r\n');

  const interleavedVcfText = [
    '##fileformat=VCFv4.2',
    '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
    'chr3\t7\tdel2\tCACA\tCA\t60\tPASS\t.',
    'chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\t.',
    'chr2\t4\tsnv2\tT\tC\t90\tPASS\t.',
    'chr1\t6\tsnv1\tC\tT\t95\tPASS\t.',
    'chr3\t1\tsnv3\tC\tG\t50\tPASS\t.',
  ].join('\n');

  const config = { refMismatchPolicy: 'reject', chromMismatchPolicy: 'reject' };

  for (const [label, vcfText] of [
    ['sorted_crlf', sortedVcfText],
    ['interleaved_no_trailing_nl', interleavedVcfText],
  ]) {
    const vcfBytes = ENCODER.encode(vcfText);
    const baseline = await runMoonwaterTool({
      module: VCF_NORM_WASM,
      inputs: { reference: fastaBytes, variants: vcfBytes },
      config,
    });
    assert.equal(baseline.streamed, true);

    for (const chunkBytes of [13, 64, 65536]) {
      const indexed = await runIndexedVcfNormalize({
        module: VCF_NORM_WASM,
        referenceFasta: fastaBlob,
        referenceFai: faiText,
        variants: new Blob([vcfBytes]),
        config,
        chunkBytes,
      });

      assert.equal(indexed.streamedToSink, false);
      assert.deepEqual(
        indexed.outputBytes,
        baseline.outputBytes,
        `${label} (chunkBytes=${chunkBytes}): output bytes must match whole-reference`,
      );
      assert.deepEqual(indexed.outputDigest, baseline.outputDigest);
      assert.deepEqual(indexed.variantsDigest, baseline.inputDigests.variants);
      // Proves chrDecoy (120 KB) was NEVER read from referenceFasta!
      assert.ok(
        indexed.bytesReadFromReference < 500,
        `${label}: expected tiny contig reads, got ${indexed.bytesReadFromReference}`,
      );
      assert.ok(indexed.bytesReadFromReference < fastaBlob.size / 100);
    }
  }
});

test('runIndexedVcfNormalize handles refMismatchPolicy reject/skip, header-only VCF, and chromMismatchPolicy reject with 0 output bytes', async () => {
  const { fastaBytes, fastaBlob, fai } = makeSyntheticGenome();

  const vcfWithMismatch = [
    '##fileformat=VCFv4.2',
    '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
    'chr1\t6\tbad1\tG\tT\t50\tPASS\t.',
    'chr2\t4\tok1\tT\tC\t90\tPASS\t.',
    'chr3\t2\tbad2\tG\tC\t40\tPASS\t.',
    '',
  ].join('\n');
  const vcfMismatchBytes = ENCODER.encode(vcfWithMismatch);

  // 1. refMismatchPolicy: "skip" matches whole-reference byte-for-byte
  const skipConfig = { refMismatchPolicy: 'skip', chromMismatchPolicy: 'reject' };
  const baselineSkip = await runMoonwaterTool({
    module: VCF_NORM_WASM,
    inputs: { reference: fastaBytes, variants: vcfMismatchBytes },
    config: skipConfig,
  });
  const indexedSkip = await runIndexedVcfNormalize({
    module: VCF_NORM_WASM,
    referenceFasta: fastaBlob,
    referenceFai: fai,
    variants: vcfMismatchBytes,
    config: skipConfig,
    chunkBytes: 17,
  });
  assert.deepEqual(indexedSkip.outputBytes, baselineSkip.outputBytes);
  assert.deepEqual(indexedSkip.outputDigest, baselineSkip.outputDigest);

  // 2. refMismatchPolicy: "reject" fails closed with exact line & record
  const rejectConfig = { refMismatchPolicy: 'reject', chromMismatchPolicy: 'reject' };
  const rejectSink = createTestSink();
  await assert.rejects(
    runIndexedVcfNormalize({
      module: VCF_NORM_WASM,
      referenceFasta: fastaBlob,
      referenceFai: fai,
      variants: vcfMismatchBytes,
      config: rejectConfig,
      outputSink: rejectSink.sink,
    }),
    (err) => {
      assert.ok(err instanceof MoonwaterWasmError);
      assert.equal(err.kind, 'ref_mismatch');
      assert.equal(err.status, 2);
      assert.equal(err.line, 3);
      assert.equal(err.record, 0);
      return true;
    },
  );
  assert.equal(rejectSink.totalBytes, 0);
  assert.equal(rejectSink.aborted, 1);

  // 3. chromMismatchPolicy: "reject" fails closed with 0 bytes written to outputSink
  const chromMismatchVcf = ENCODER.encode(
    '##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n1\t6\t.\tC\tT\t50\tPASS\t.\n',
  );
  const mmSink = createTestSink();
  await assert.rejects(
    runIndexedVcfNormalize({
      module: VCF_NORM_WASM,
      referenceFasta: fastaBlob,
      referenceFai: fai,
      variants: chromMismatchVcf,
      config: rejectConfig,
      outputSink: mmSink.sink,
    }),
    (err) => {
      assert.ok(err instanceof MoonwaterWasmError);
      assert.equal(err.kind, 'chrom_naming_mismatch');
      assert.equal(err.status, 2);
      return true;
    },
  );
  assert.equal(mmSink.totalBytes, 0);
  assert.equal(mmSink.aborted, 1);

  // 4. Header-only VCF (no trailing newline) matches whole-reference
  const headerOnly = ENCODER.encode(
    '##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
  );
  const baselineHdr = await runMoonwaterTool({
    module: VCF_NORM_WASM,
    inputs: { reference: fastaBytes, variants: headerOnly },
    config: rejectConfig,
  });
  const indexedHdr = await runIndexedVcfNormalize({
    module: VCF_NORM_WASM,
    referenceFasta: fastaBlob,
    referenceFai: fai,
    variants: headerOnly,
    config: rejectConfig,
  });
  assert.deepEqual(indexedHdr.outputBytes, baselineHdr.outputBytes);
  assert.equal(indexedHdr.bytesReadFromReference, 0);
});

test('runIndexedVcfNormalize streams directly to outputSink without accumulating outputBlob/outputBytes', async () => {
  const { fastaBytes, fastaBlob, faiText } = makeSyntheticGenome();
  const vcfBytes = ENCODER.encode(
    [
      '##fileformat=VCFv4.2',
      '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
      'chr1\t14\tdel1\tAAAC\tAC\t80\tPASS\t.',
      'chr2\t4\tsnv2\tT\tC\t90\tPASS\t.',
      '',
    ].join('\n'),
  );
  const config = { refMismatchPolicy: 'reject', chromMismatchPolicy: 'reject' };
  const baseline = await runMoonwaterTool({
    module: VCF_NORM_WASM,
    inputs: { reference: fastaBytes, variants: vcfBytes },
    config,
  });

  const collector = createTestSink();
  const res = await runIndexedVcfNormalize({
    module: VCF_NORM_WASM,
    referenceFasta: fastaBlob,
    referenceFai: faiText,
    variants: new Blob([vcfBytes]),
    config,
    chunkBytes: 19,
    outputSink: collector.sink,
  });

  assert.equal(res.streamedToSink, true);
  assert.equal(res.outputBlob, undefined);
  assert.equal(res.outputBytes, undefined);
  assert.equal(collector.finished, 1);
  assert.equal(collector.aborted, 0);
  assert.ok(collector.writeCalls >= 2);
  assert.deepEqual(collector.getBytes(), baseline.outputBytes);
  assert.deepEqual(res.outputDigest, baseline.outputDigest);
});

test('runIndexedBedNuc matches whole-reference runMoonwaterTool across total/acgt, sorted/interleaved contigs, and outputSink', async () => {
  const { fastaBytes, fastaBlob, faiText } = makeSyntheticGenome();

  const sortedBed = [
    '# header comment',
    'track name="panel"',
    '',
    'chr1\t0\t10\treg1\t100\t+',
    'chr1\t10\t20\treg2\t200\t-',
    'chr2\t0\t12\twith_u',
    'chr2\t12\t24\tsoft_and_n',
    'chr2\t16\t20\tall_n',
    'chr3\t0\t12\trep',
    '',
  ].join('\r\n');

  const interleavedBed = [
    'chr2\t16\t20\tall_n',
    'chr1\t0\t10\treg1',
    'chr3\t2\t10\trep_sub',
    'chr2\t0\t12\twith_u',
    'chr1\t12\t20\treg2',
  ].join('\n');

  for (const gcDenominator of ['total', 'acgt']) {
    const config = { gcDenominator, chromMismatchPolicy: 'reject' };
    for (const [label, bedText] of [
      ['sorted_crlf', sortedBed],
      ['interleaved', interleavedBed],
    ]) {
      const bedBytes = ENCODER.encode(bedText);
      const baseline = await runMoonwaterTool({
        module: BED_NUC_WASM,
        inputs: { reference: fastaBytes, intervals: bedBytes },
        config,
      });
      assert.equal(baseline.streamed, true);

      // In-memory Blob mode across small chunk sizes
      const indexed = await runIndexedBedNuc({
        module: BED_NUC_WASM,
        referenceFasta: fastaBlob,
        referenceFai: faiText,
        intervals: new Blob([bedBytes]),
        config,
        chunkBytes: 13,
      });
      assert.equal(indexed.streamedToSink, false);
      assert.deepEqual(
        indexed.outputBytes,
        baseline.outputBytes,
        `${label}/${gcDenominator}: output mismatch`,
      );
      assert.deepEqual(indexed.outputDigest, baseline.outputDigest);
      assert.deepEqual(indexed.intervalsDigest, baseline.inputDigests.intervals);
      assert.ok(
        indexed.bytesReadFromReference < 500,
        `expected tiny contig reads, got ${indexed.bytesReadFromReference}`,
      );

      // Direct outputSink mode
      const collector = createTestSink();
      const streamed = await runIndexedBedNuc({
        module: BED_NUC_WASM,
        referenceFasta: fastaBlob,
        referenceFai: faiText,
        intervals: new Blob([bedBytes]),
        config,
        chunkBytes: 17,
        outputSink: collector.sink,
      });
      assert.equal(streamed.streamedToSink, true);
      assert.equal(streamed.outputBlob, undefined);
      assert.equal(streamed.outputBytes, undefined);
      assert.equal(collector.finished, 1);
      assert.equal(collector.aborted, 0);
      assert.deepEqual(collector.getBytes(), baseline.outputBytes);
      assert.deepEqual(streamed.outputDigest, baseline.outputDigest);
    }
  }
});

test('runIndexedBedNuc enforces chromMismatchPolicy reject (0 output bytes), unknown_chrom, out_of_bounds, and maxContigBytes', async () => {
  const { fastaBlob, fai } = makeSyntheticGenome();

  // 1. chromMismatchPolicy: "reject" -> 0 bytes written to sink
  const mmSink = createTestSink();
  await assert.rejects(
    runIndexedBedNuc({
      module: BED_NUC_WASM,
      referenceFasta: fastaBlob,
      referenceFai: fai,
      intervals: ENCODER.encode('1\t0\t5\n2\t0\t5\n'),
      config: { gcDenominator: 'total', chromMismatchPolicy: 'reject' },
      outputSink: mmSink.sink,
    }),
    (err) => {
      assert.ok(err instanceof MoonwaterWasmError);
      assert.equal(err.kind, 'chrom_naming_mismatch');
      assert.equal(err.status, 2);
      return true;
    },
  );
  assert.equal(mmSink.totalBytes, 0);
  assert.equal(mmSink.aborted, 1);

  // 2. Mixed unknown + valid -> unknown_chrom (line 1, record 0) with 0 output bytes
  const mixedSink = createTestSink();
  await assert.rejects(
    runIndexedBedNuc({
      module: BED_NUC_WASM,
      referenceFasta: fastaBlob,
      referenceFai: fai,
      intervals: ENCODER.encode('1\t0\t5\nchr1\t0\t5\n'),
      config: { gcDenominator: 'total', chromMismatchPolicy: 'reject' },
      outputSink: mixedSink.sink,
    }),
    (err) => {
      assert.ok(err instanceof MoonwaterWasmError);
      assert.equal(err.kind, 'unknown_chrom');
      assert.equal(err.status, 2);
      assert.equal(err.line, 1);
      assert.equal(err.record, 0);
      return true;
    },
  );
  assert.equal(mixedSink.totalBytes, 0);
  assert.equal(mixedSink.aborted, 1);

  // 3. out_of_bounds
  await assert.rejects(
    runIndexedBedNuc({
      module: BED_NUC_WASM,
      referenceFasta: fastaBlob,
      referenceFai: fai,
      intervals: ENCODER.encode('chr1\t0\t999\n'),
    }),
    (err) => {
      assert.ok(err instanceof MoonwaterWasmError);
      assert.equal(err.kind, 'out_of_bounds');
      assert.equal(err.status, 2);
      assert.equal(err.line, 1);
      assert.equal(err.record, 0);
      return true;
    },
  );

  // 4. maxContigBytes ceiling
  await assert.rejects(
    runIndexedBedNuc({
      module: BED_NUC_WASM,
      referenceFasta: fastaBlob,
      referenceFai: fai,
      intervals: ENCODER.encode('chrDecoy\t0\t1000\n'),
      maxContigBytes: 500,
    }),
    (err) => {
      assert.ok(err instanceof MoonwaterWasmError);
      assert.equal(err.kind, 'limit_exceeded');
      assert.equal(err.status, 4);
      return true;
    },
  );

  // 5. Empty/comment-only BED produces 0 bytes and reads 0 bytes from FASTA
  const emptyRes = await runIndexedBedNuc({
    module: BED_NUC_WASM,
    referenceFasta: fastaBlob,
    referenceFai: fai,
    intervals: ENCODER.encode('# only comments\n\n'),
  });
  assert.equal(DECODER.decode(emptyRes.outputBytes), '');
  assert.equal(emptyRes.outputDigest.bytes, 0);
  assert.equal(emptyRes.bytesReadFromReference, 0);
});

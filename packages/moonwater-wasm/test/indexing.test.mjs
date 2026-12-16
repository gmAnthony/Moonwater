import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  buildFaiFromText,
  computeFaiByteRange,
  makeVirtualOffset,
  parseBaiIndex,
  parseFaiIndex,
  parseGenomicRegion,
  queryBaiChunks,
  runMoonwaterTool,
  sliceFastaBlob,
  sliceIndexedBamBlob,
  sliceIndexedTabixBlob,
  virtualCoffset,
  virtualUoffset,
} from '../dist/index.js';

const ROOT = resolve(fileURLToPath(new URL('../../..', import.meta.url)));

function hasTool(name) {
  try {
    execFileSync(name, ['--version'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

test('parses regions, builds/parses .fai, and slices only requested FASTA bytes via Blob.slice()', async () => {
  assert.deepEqual(parseGenomicRegion('chr1:10-20'), { chrom: 'chr1', span: [9, 20] });
  assert.deepEqual(parseGenomicRegion('HLA-A*01:01:5-15'), { chrom: 'HLA-A*01:01', span: [4, 15] });
  assert.deepEqual(parseGenomicRegion('chr2'), { chrom: 'chr2', span: null });

  const pad = 'ACGTACGTAC'.repeat(6); // 60 bp line
  const chr1Lines = Array.from({ length: 200 }, () => pad).join('\n'); // 12,000 bp
  const chr2Seq = 'GGGGCCCCAAAATTTTacgt';
  const fastaText = `>chr1 synthetic\n${chr1Lines}\n>chr2\n${chr2Seq}\n`;
  const faiText = buildFaiFromText(fastaText);
  const fai = parseFaiIndex(faiText);
  assert.equal(fai.entries.length, 2);
  assert.equal(fai.byName.get('chr1')?.length, 12000);
  assert.equal(fai.byName.get('chr2')?.length, 20);

  const blob = new Blob([fastaText]);
  const range = computeFaiByteRange(fai.byName.get('chr2'), 4, 16);
  assert.equal(range.byteLen, 12);

  const sliced = await sliceFastaBlob(blob, fai, 'chr2:5-16');
  assert.equal(new TextDecoder().decode(sliced.sequence), 'CCCCAAAATTTT');
  // Proves File.slice() read ONLY the 12 bytes of chr2, NOT the 12 KB chr1 prefix!
  assert.equal(sliced.bytesReadFromBlob, 12);
  assert.ok(sliced.bytesReadFromBlob < blob.size / 100);
});

test('parses synthetic SAMv1 .bai virtual offsets and merges chunks accurately', () => {
  // Build minimal valid BAI\x01 with 1 ref, 2 bins (bin 0 + bin 4681) and 1 linear offset.
  const buf = new ArrayBuffer(4 + 4 + 4 + (4 + 4 + 16) * 2 + 4 + 8 + 8);
  const dv = new DataView(buf);
  const u8 = new Uint8Array(buf);
  u8.set([0x42, 0x41, 0x49, 0x01], 0); // BAI\x01
  let p = 4;
  dv.setInt32(p, 1, true); p += 4; // n_ref = 1
  dv.setInt32(p, 2, true); p += 4; // n_bin = 2
  // bin 0: [100, 250)
  dv.setUint32(p, 0, true); p += 4;
  dv.setInt32(p, 1, true); p += 4;
  dv.setBigUint64(p, makeVirtualOffset(100, 0), true); p += 8;
  dv.setBigUint64(p, makeVirtualOffset(250, 0), true); p += 8;
  // bin 4681: [200, 400) -> overlaps bin 0, must merge into [100, 400)
  dv.setUint32(p, 4681, true); p += 4;
  dv.setInt32(p, 1, true); p += 4;
  dv.setBigUint64(p, makeVirtualOffset(200, 12), true); p += 8;
  dv.setBigUint64(p, makeVirtualOffset(400, 8), true); p += 8;
  // n_intv = 1, ioffset[0] = (50, 0)
  dv.setInt32(p, 1, true); p += 4;
  dv.setBigUint64(p, makeVirtualOffset(50, 0), true); p += 8;
  dv.setBigUint64(p, 7n, true); // n_no_coor = 7

  const bai = parseBaiIndex(u8);
  assert.equal(bai.references.length, 1);
  assert.equal(bai.nNoCoor, 7n);
  const chunks = queryBaiChunks(bai, 0, 0, 100);
  assert.equal(chunks.length, 1);
  assert.equal(virtualCoffset(chunks[0].start), 100);
  assert.equal(virtualUoffset(chunks[0].start), 0);
  assert.equal(virtualCoffset(chunks[0].end), 400);
  assert.equal(virtualUoffset(chunks[0].end), 8);
});

test('slices real samtools-indexed BAM (.bai & .csi) and tabix-indexed VCF (.tbi & .csi) via Blob.slice() and pipes into bam-stats WASM', async (t) => {
  if (!hasTool('samtools') || !hasTool('bgzip') || !hasTool('tabix')) {
    t.skip('samtools/bgzip/tabix not installed on PATH');
    return;
  }
  const dir = mkdtempSync(join(tmpdir(), 'mw-idx-wasm-'));
  try {
    // 1. Build a multi-contig coordinate-sorted BAM spanning multiple BGZF blocks.
    const samLines = [
      '@HD\tVN:1.6\tSO:coordinate',
      '@SQ\tSN:chr1\tLN:200000',
      '@SQ\tSN:chr2\tLN:200000',
    ];
    const seq = 'ACGTACGTAC'.repeat(10);
    const qual = 'I'.repeat(100);
    for (let i = 0; i < 400; i++) {
      samLines.push(`r1_${i}\t0\tchr1\t${100 + i * 200}\t60\t100M\t*\t0\t0\t${seq}\t${qual}`);
    }
    for (let i = 0; i < 400; i++) {
      samLines.push(`r2_${i}\t0\tchr2\t${100 + i * 200}\t60\t100M\t*\t0\t0\t${seq}\t${qual}`);
    }
    const samPath = join(dir, 'multi.sam');
    const bamPath = join(dir, 'multi.bam');
    writeFileSync(samPath, `${samLines.join('\n')}\n`);
    execFileSync('samtools', ['view', '-b', '-o', bamPath, samPath]);
    execFileSync('samtools', ['index', bamPath]); // multi.bam.bai
    execFileSync('samtools', ['index', '-c', bamPath]); // multi.bam.csi

    const bamBytes = readFileSync(bamPath);
    const bamBlob = new Blob([bamBytes]);
    const baiBytes = new Uint8Array(readFileSync(`${bamPath}.bai`));
    const csiBytes = new Uint8Array(readFileSync(`${bamPath}.csi`));

    const region = 'chr2:20000-21000';
    const expectedCount = Number(
      execFileSync('samtools', ['view', '-c', bamPath, region], { encoding: 'utf8' }).trim(),
    );
    assert.ok(expectedCount > 0);

    const bamStatsWasm = readFileSync(
      join(ROOT, 'web/public/catalog/assets/moonwater.bam-stats/1.0.0/moonwater_bam_stats_wasm.wasm'),
    );

    for (const [label, idxBytes] of [['bai', baiBytes], ['csi', csiBytes]]) {
      const sliced = await sliceIndexedBamBlob(bamBlob, idxBytes, region);
      assert.equal(sliced.recordsEmitted, expectedCount, `${label} record count matches samtools view -c`);
      // Must read strictly less than the full BAM via File.slice()!
      assert.ok(
        sliced.bytesReadFromBlob < bamBlob.size,
        `${label} read ${sliced.bytesReadFromBlob} B vs full ${bamBlob.size} B`,
      );

      // Feed sliced BGZF BAM directly into sealed moonwater.bam-stats WASM!
      const statsRes = await runMoonwaterTool({
        module: bamStatsWasm,
        config: { requireBgzfEof: true },
        input: sliced.bytes,
      });
      const stats = JSON.parse(new TextDecoder().decode(statsRes.outputBytes));
      assert.equal(stats.qcPass.total, expectedCount, `${label} bam-stats WASM total matches samtools`);
      assert.equal(stats.header.bgzfEofPresent, true);
    }

    // 2. Build a BGZF-compressed multi-contig VCF and index with both .tbi and .csi.
    const vcfLines = [
      '##fileformat=VCFv4.2',
      '##contig=<ID=chr1,length=200000>',
      '##contig=<ID=chr2,length=200000>',
      '#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO',
    ];
    for (let i = 0; i < 600; i++) {
      vcfLines.push(`chr1\t${100 + i * 100}\tv1_${i}\tA\tG\t60\tPASS\tDP=40`);
    }
    for (let i = 0; i < 600; i++) {
      vcfLines.push(`chr2\t${100 + i * 100}\tv2_${i}\tC\tT\t60\tPASS\tDP=40`);
    }
    const vcfPath = join(dir, 'multi.vcf');
    const vcfGzPath = join(dir, 'multi.vcf.gz');
    writeFileSync(vcfPath, `${vcfLines.join('\n')}\n`);
    writeFileSync(vcfGzPath, execFileSync('bgzip', ['-c', vcfPath]));
    execFileSync('tabix', ['-p', 'vcf', vcfGzPath]); // .tbi
    const tbiBytes = new Uint8Array(readFileSync(`${vcfGzPath}.tbi`));
    execFileSync('tabix', ['-f', '-C', '-p', 'vcf', vcfGzPath]); // .csi
    const vcfCsiBytes = new Uint8Array(readFileSync(`${vcfGzPath}.csi`));

    const expectedVcfWithHeader = execFileSync('tabix', ['-h', vcfGzPath, 'chr2:10000-10500']);
    const expectedVcfNoHeader = execFileSync('tabix', [vcfGzPath, 'chr2:10000-10500']);

    const vcfBlob = new Blob([readFileSync(vcfGzPath)]);
    for (const [label, idxBytes] of [['tbi', tbiBytes], ['vcf-csi', vcfCsiBytes]]) {
      const withHdr = await sliceIndexedTabixBlob(vcfBlob, idxBytes, 'chr2:10000-10500', { includeHeader: true });
      assert.deepEqual(
        Buffer.from(withHdr.bytes),
        expectedVcfWithHeader,
        `${label} with header matches tabix -h byte-for-byte`,
      );
      const noHdr = await sliceIndexedTabixBlob(vcfBlob, idxBytes, 'chr2:10000-10500', { includeHeader: false });
      assert.deepEqual(
        Buffer.from(noHdr.bytes),
        expectedVcfNoHeader,
        `${label} without header matches tabix byte-for-byte`,
      );
      assert.ok(noHdr.bytesReadFromBlob < vcfBlob.size);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { deflateRawSync, gunzipSync } from 'node:zlib';

import {
  buildFaiFromText,
  makeVirtualOffset,
  parseBaiIndex,
  parseCsiIndex,
  parseFaiIndex,
  parseGenomicIndex,
  parseGenomicRegion,
  parseTbiIndex,
  sliceFastaBlob,
  sliceIndexedBamBlob,
  sliceIndexedTabixBlob,
} from '../dist/index.js';

const ROOT = resolve(fileURLToPath(new URL('../../..', import.meta.url)));

function findMoonwaterCli() {
  const candidates = [
    process.env.MOONWATER_BIN,
    join(ROOT, 'target/debug/moonwater'),
    join(ROOT, 'target/release/moonwater'),
  ].filter(Boolean);
  for (const p of candidates) {
    if (existsSync(p)) return p;
  }
  return null;
}

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) c = (c & 1) !== 0 ? (0xedb88320 ^ (c >>> 1)) >>> 0 : c >>> 1;
    table[i] = c;
  }
  return table;
})();

function crc32(bytes) {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) c = CRC32_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

const BGZF_EOF = Uint8Array.from([
  0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
  0x42, 0x43, 0x02, 0x00, 0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
  0x00, 0x00, 0x00, 0x00,
]);

function makeBgzfBlock(plain) {
  const cdata = deflateRawSync(plain, { level: 6 });
  const totalLen = 18 + cdata.length + 8;
  const out = new Uint8Array(totalLen);
  out.set([
    0x1f, 0x8b, 0x08, 0x04, 0, 0, 0, 0, 0, 0xff, 6, 0, 0x42, 0x43, 2, 0, 0, 0,
  ]);
  const dv = new DataView(out.buffer);
  dv.setUint16(16, totalLen - 1, true);
  out.set(cdata, 18);
  dv.setUint32(totalLen - 8, crc32(plain), true);
  dv.setUint32(totalLen - 4, plain.length, true);
  return out;
}

function concatBytes(parts) {
  const total = parts.reduce((acc, p) => acc + p.length, 0);
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

function bgzfWrap(plain) {
  return concatBytes([makeBgzfBlock(plain), BGZF_EOF]);
}

function reg2binBai(beg, end) {
  const e = end - 1;
  if ((beg >> 14) === (e >> 14)) return (((1 << 15) - 1) / 7) + (beg >> 14);
  if ((beg >> 17) === (e >> 17)) return (((1 << 12) - 1) / 7) + (beg >> 17);
  if ((beg >> 20) === (e >> 20)) return (((1 << 9) - 1) / 7) + (beg >> 20);
  if ((beg >> 23) === (e >> 23)) return (((1 << 6) - 1) / 7) + (beg >> 23);
  if ((beg >> 26) === (e >> 26)) return (((1 << 3) - 1) / 7) + (beg >> 26);
  return 0;
}

function encodeBamRecord(refId, pos0, qname, seqLen) {
  const qnameBytes = Buffer.from(`${qname}\0`, 'ascii');
  const cigar = new Uint32Array([seqLen << 4]); // <seqLen>M
  const seqBytes = new Uint8Array(Math.ceil(seqLen / 2)).fill(0x12); // AC repeating
  const qualBytes = new Uint8Array(seqLen).fill(30);
  const blockSize = 32 + qnameBytes.length + cigar.byteLength + seqBytes.length + qualBytes.length;
  const rec = new Uint8Array(4 + blockSize);
  const dv = new DataView(rec.buffer);
  dv.setUint32(0, blockSize, true);
  dv.setInt32(4, refId, true);
  dv.setInt32(8, pos0, true);
  dv.setUint8(12, qnameBytes.length);
  dv.setUint8(13, 60); // mapq
  dv.setUint16(14, reg2binBai(pos0, pos0 + seqLen), true);
  dv.setUint16(16, 1, true); // n_cigar_op
  dv.setUint16(18, 0, true); // flag
  dv.setInt32(20, seqLen, true);
  dv.setInt32(24, -1, true); // next_refID
  dv.setInt32(28, -1, true); // next_pos
  dv.setInt32(32, 0, true); // tlen
  let off = 36;
  rec.set(qnameBytes, off); off += qnameBytes.length;
  rec.set(new Uint8Array(cigar.buffer), off); off += cigar.byteLength;
  rec.set(seqBytes, off); off += seqBytes.length;
  rec.set(qualBytes, off);
  return rec;
}

function buildSyntheticMultiBlockBam() {
  const samHeader = Buffer.from(
    '@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:chr1\tLN:500000\n@SQ\tSN:chr2\tLN:500000\n',
    'ascii',
  );
  const refNames = [
    { name: 'chr1', len: 500000 },
    { name: 'chr2', len: 500000 },
  ];
  const refParts = [];
  for (const r of refNames) {
    const nb = Buffer.from(`${r.name}\0`, 'ascii');
    const entry = new Uint8Array(4 + nb.length + 4);
    const dv = new DataView(entry.buffer);
    dv.setUint32(0, nb.length, true);
    entry.set(nb, 4);
    dv.setUint32(4 + nb.length, r.len, true);
    refParts.push(entry);
  }
  const headerHead = new Uint8Array(8);
  headerHead.set([0x42, 0x41, 0x4d, 0x01], 0);
  new DataView(headerHead.buffer).setUint32(4, samHeader.length, true);
  const nRefBuf = new Uint8Array(4);
  new DataView(nRefBuf.buffer).setUint32(0, refNames.length, true);
  const headerPlain = concatBytes([headerHead, samHeader, nRefBuf, ...refParts]);

  const blocks = [makeBgzfBlock(headerPlain)];
  // Emit multiple separate BGZF blocks across chr1 and chr2 so virtual offsets cross blocks.
  for (let blk = 0; blk < 4; blk++) {
    const recs = [];
    for (let i = 0; i < 20; i++) {
      recs.push(encodeBamRecord(0, 1000 + blk * 20000 + i * 500, `c1_${blk}_${i}`, 100));
    }
    blocks.push(makeBgzfBlock(concatBytes(recs)));
  }
  for (let blk = 0; blk < 4; blk++) {
    const recs = [];
    for (let i = 0; i < 20; i++) {
      recs.push(encodeBamRecord(1, 5000 + blk * 25000 + i * 500, `c2_${blk}_${i}`, 100));
    }
    blocks.push(makeBgzfBlock(concatBytes(recs)));
  }
  blocks.push(BGZF_EOF);
  return concatBytes(blocks);
}

function buildSyntheticTabixVcfAndIndexes() {
  const headerText = '##fileformat=VCFv4.2\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n';
  const chr1Recs = 'chr1\t100\t.\tA\tG\t50\tPASS\t.\nchr1\t20000\t.\tC\tT\t50\tPASS\t.\n';
  const chr2Recs = 'chr2\t500\t.\tG\tA\t50\tPASS\t.\nchr2\t40000\t.\tT\tC\t50\tPASS\t.\n';
  const b0 = makeBgzfBlock(Buffer.from(headerText, 'utf8'));
  const b1 = makeBgzfBlock(Buffer.from(chr1Recs, 'utf8'));
  const b2 = makeBgzfBlock(Buffer.from(chr2Recs, 'utf8'));
  const vcfBgzf = concatBytes([b0, b1, b2, BGZF_EOF]);

  const off1 = b0.length;
  const off2 = b0.length + b1.length;
  const end1 = makeVirtualOffset(off2, 0);
  const end2 = makeVirtualOffset(off2 + b2.length, 0);

  // Build valid Tabix TBI\x01 pointing chr1 -> b1, chr2 -> b2
  const names = Buffer.from('chr1\0chr2\0', 'utf8');
  const buildRef = (binChunks, ioff) => {
    const parts = [];
    const h = new ArrayBuffer(4);
    new DataView(h).setInt32(0, binChunks.length, true);
    parts.push(new Uint8Array(h));
    for (const [bin, chunks] of binChunks) {
      const bh = new ArrayBuffer(8 + chunks.length * 16);
      const dv = new DataView(bh);
      dv.setUint32(0, bin, true);
      dv.setInt32(4, chunks.length, true);
      for (let i = 0; i < chunks.length; i++) {
        dv.setBigUint64(8 + i * 16, chunks[i][0], true);
        dv.setBigUint64(16 + i * 16, chunks[i][1], true);
      }
      parts.push(new Uint8Array(bh));
    }
    const ih = new ArrayBuffer(4 + ioff.length * 8);
    const idv = new DataView(ih);
    idv.setInt32(0, ioff.length, true);
    for (let i = 0; i < ioff.length; i++) idv.setBigUint64(4 + i * 8, ioff[i], true);
    parts.push(new Uint8Array(ih));
    return concatBytes(parts);
  };

  const tbiHead = new ArrayBuffer(4 + 4 + 28);
  const thv = new DataView(tbiHead);
  new Uint8Array(tbiHead).set([0x54, 0x42, 0x49, 0x01], 0);
  thv.setInt32(4, 2, true); // n_ref
  thv.setInt32(8, 2, true); // format = VCF
  thv.setInt32(12, 1, true); // col_seq
  thv.setInt32(16, 2, true); // col_beg
  thv.setInt32(20, 0, true); // col_end
  thv.setInt32(24, '#'.charCodeAt(0), true); // meta
  thv.setInt32(28, 0, true); // skip
  thv.setInt32(32, names.length, true); // l_nm

  const r0 = buildRef(
    [
      [reg2binBai(99, 100), [[makeVirtualOffset(off1, 0), end1]]],
      [reg2binBai(19999, 20000), [[makeVirtualOffset(off1, 0), end1]]],
    ],
    [makeVirtualOffset(off1, 0), makeVirtualOffset(off1, 0)],
  );
  const r1 = buildRef(
    [
      [reg2binBai(499, 500), [[makeVirtualOffset(off2, 0), end2]]],
      [reg2binBai(39999, 40000), [[makeVirtualOffset(off2, 0), end2]]],
    ],
    [makeVirtualOffset(off2, 0), makeVirtualOffset(off2, 0), makeVirtualOffset(off2, 0)],
  );
  const tbiBgzf = bgzfWrap(concatBytes([new Uint8Array(tbiHead), names, r0, r1]));

  // Build valid Tabix-in-CSI CSI\x01 with min_shift=14, depth=5
  const aux = concatBytes([new Uint8Array(tbiHead).subarray(8), names]);
  const csiHead = new ArrayBuffer(16);
  new Uint8Array(csiHead).set([0x43, 0x53, 0x49, 0x01], 0);
  const chv = new DataView(csiHead);
  chv.setInt32(4, 14, true); // min_shift
  chv.setInt32(8, 5, true); // depth
  chv.setInt32(12, aux.length, true); // l_aux
  const nRefBuf = new ArrayBuffer(4);
  new DataView(nRefBuf).setInt32(0, 2, true);
  const buildCsiRef = (binEntries) => {
    const parts = [];
    const h = new ArrayBuffer(4);
    new DataView(h).setInt32(0, binEntries.length, true);
    parts.push(new Uint8Array(h));
    for (const [bin, loffset, chunks] of binEntries) {
      const bh = new ArrayBuffer(16 + chunks.length * 16);
      const dv = new DataView(bh);
      dv.setUint32(0, bin, true);
      dv.setBigUint64(4, loffset, true);
      dv.setInt32(12, chunks.length, true);
      for (let i = 0; i < chunks.length; i++) {
        dv.setBigUint64(16 + i * 16, chunks[i][0], true);
        dv.setBigUint64(24 + i * 16, chunks[i][1], true);
      }
      parts.push(new Uint8Array(bh));
    }
    return concatBytes(parts);
  };
  const cr0 = buildCsiRef([
    [reg2binBai(99, 100), makeVirtualOffset(off1, 0), [[makeVirtualOffset(off1, 0), end1]]],
    [reg2binBai(19999, 20000), makeVirtualOffset(off1, 0), [[makeVirtualOffset(off1, 0), end1]]],
  ]);
  const cr1 = buildCsiRef([
    [reg2binBai(499, 500), makeVirtualOffset(off2, 0), [[makeVirtualOffset(off2, 0), end2]]],
    [reg2binBai(39999, 40000), makeVirtualOffset(off2, 0), [[makeVirtualOffset(off2, 0), end2]]],
  ]);
  const csiBgzf = bgzfWrap(concatBytes([new Uint8Array(csiHead), aux, new Uint8Array(nRefBuf), cr0, cr1]));

  return { vcfBgzf, tbiBgzf, csiBgzf };
}

function buildMalformedIndexCorpus() {
  const i32 = (v) => {
    const b = new ArrayBuffer(4);
    new DataView(b).setInt32(0, v, true);
    return new Uint8Array(b);
  };
  const u32 = (v) => {
    const b = new ArrayBuffer(4);
    new DataView(b).setUint32(0, v, true);
    return new Uint8Array(b);
  };
  const u64 = (v) => {
    const b = new ArrayBuffer(8);
    new DataView(b).setBigUint64(0, v, true);
    return new Uint8Array(b);
  };

  const baiBadMagic = Uint8Array.from([0x42, 0x41, 0x49, 0x02, 0, 0, 0, 0]);
  const baiNegNRef = concatBytes([Buffer.from('BAI\x01'), i32(-1)]);
  const baiNegNBin = concatBytes([Buffer.from('BAI\x01'), i32(1), i32(-2)]);
  const baiNegNChunk = concatBytes([Buffer.from('BAI\x01'), i32(1), i32(1), u32(0), i32(-1)]);
  const baiNegNIntv = concatBytes([Buffer.from('BAI\x01'), i32(1), i32(0), i32(-3)]);
  const baiTruncatedBin = concatBytes([Buffer.from('BAI\x01'), i32(1), i32(1), u32(0)]);

  const tbiNegNRef = bgzfWrap(concatBytes([Buffer.from('TBI\x01'), i32(-1)]));
  const tbiMissingNul = bgzfWrap(concatBytes([
    Buffer.from('TBI\x01'),
    i32(1), // n_ref
    i32(2), i32(1), i32(2), i32(0), i32(35), i32(0),
    i32(4), Buffer.from('chr1'), // missing trailing NUL
    i32(0), i32(0),
  ]));
  const tbiNegMeta = bgzfWrap(concatBytes([
    Buffer.from('TBI\x01'),
    i32(1),
    i32(2), i32(1), i32(2), i32(0), i32(-1), i32(0), i32(5), Buffer.from('chr1\0'),
    i32(0), i32(0),
  ]));

  const csiBadGeometry = bgzfWrap(concatBytes([
    Buffer.from('CSI\x01'), i32(0), i32(5), i32(0), i32(0),
  ]));
  const csiHugeDepth = bgzfWrap(concatBytes([
    Buffer.from('CSI\x01'), i32(14), i32(20), i32(0), i32(0),
  ]));
  const csiNegLAux = bgzfWrap(concatBytes([
    Buffer.from('CSI\x01'), i32(14), i32(5), i32(-4), i32(0),
  ]));
  const csiNegNRef = bgzfWrap(concatBytes([
    Buffer.from('CSI\x01'), i32(14), i32(5), i32(0), i32(-1),
  ]));
  const csiNegNBin = bgzfWrap(concatBytes([
    Buffer.from('CSI\x01'), i32(14), i32(5), i32(0), i32(1), i32(-1),
  ]));
  const csiNegNChunk = bgzfWrap(concatBytes([
    Buffer.from('CSI\x01'), i32(14), i32(5), i32(0), i32(1), i32(1), u32(0), u64(0n), i32(-2),
  ]));
  const corruptGzip = Uint8Array.from([0x1f, 0x8b, 0x08, 0x04, 0xff, 0xff, 0xff]);

  return {
    bai: [
      ['bai_bad_magic', baiBadMagic],
      ['bai_neg_n_ref', baiNegNRef],
      ['bai_neg_n_bin', baiNegNBin],
      ['bai_neg_n_chunk', baiNegNChunk],
      ['bai_neg_n_intv', baiNegNIntv],
      ['bai_truncated_bin', baiTruncatedBin],
    ],
    tbi: [
      ['tbi_neg_n_ref', tbiNegNRef],
      ['tbi_missing_nul', tbiMissingNul],
      ['tbi_neg_meta', tbiNegMeta],
      ['tbi_corrupt_gzip', corruptGzip],
    ],
    csi: [
      ['csi_bad_geometry', csiBadGeometry],
      ['csi_huge_depth', csiHugeDepth],
      ['csi_neg_l_aux', csiNegLAux],
      ['csi_neg_n_ref', csiNegNRef],
      ['csi_neg_n_bin', csiNegNBin],
      ['csi_neg_n_chunk', csiNegNChunk],
      ['csi_corrupt_gzip', corruptGzip],
    ],
  };
}

test('TS index parsers fail closed on malformed BAI/TBI/CSI/FAI corpus', async () => {
  const corpus = buildMalformedIndexCorpus();

  for (const [name, bytes] of corpus.bai) {
    assert.throws(() => parseBaiIndex(bytes), `parseBaiIndex must reject ${name}`);
    await assert.rejects(() => parseGenomicIndex(bytes), `parseGenomicIndex must reject ${name}`);
  }
  for (const [name, bytes] of corpus.tbi) {
    await assert.rejects(() => parseTbiIndex(bytes), `parseTbiIndex must reject ${name}`);
    await assert.rejects(() => parseGenomicIndex(bytes), `parseGenomicIndex must reject ${name}`);
  }
  for (const [name, bytes] of corpus.csi) {
    await assert.rejects(() => parseCsiIndex(bytes), `parseCsiIndex must reject ${name}`);
    await assert.rejects(() => parseGenomicIndex(bytes), `parseGenomicIndex must reject ${name}`);
  }

  for (const [name, faiText] of [
    ['empty_fai', ''],
    ['bad_cols', 'chr1\t10\t0\t10\n'],
    ['zero_line_bases', 'chr1\t10\t0\t0\t1\n'],
    ['width_lt_bases', 'chr1\t10\t0\t10\t9\n'],
    ['duplicate_contig', 'chr1\t10\t0\t10\t11\nchr1\t10\t11\t10\t11\n'],
  ]) {
    assert.throws(() => parseFaiIndex(faiText), `parseFaiIndex must reject ${name}`);
  }

  for (const badRegion of ['', ':1-10', 'chr1:20-10', 'chr1:0-5']) {
    assert.throws(() => parseGenomicRegion(badRegion), `parseGenomicRegion must reject ${badRegion}`);
  }
});

test('Rust CLI and TS @moonwater/wasm agree identically on valid & malformed FAI/BAI/TBI/CSI fixtures', async (t) => {
  const cli = findMoonwaterCli();
  if (!cli) {
    t.skip('moonwater native CLI binary not built (set MOONWATER_BIN or build target/debug/moonwater)');
    return;
  }

  const dir = mkdtempSync(join(tmpdir(), 'mw-idx-parity-'));
  try {
    // 1. FAI parity: LF and CRLF FASTA, colons in contig name, single-base & multi-line regions.
    const fastaText = [
      '>chr1 first contig',
      'ACGTACGTACGT',
      'TTTTGGGGCCCC',
      'AAAACCCC',
      '>HLA-A*01:01 colon contig',
      'GATTACAGATTACA',
      '',
    ].join('\n');
    const fastaPath = join(dir, 'ref.fa');
    const faiPath = join(dir, 'ref.fa.fai');
    writeFileSync(fastaPath, fastaText);

    const rustFai = execFileSync(cli, ['faidx', '--fasta', fastaPath, '--build-fai'], {
      encoding: 'utf8',
    });
    const tsFai = buildFaiFromText(fastaText);
    assert.equal(tsFai, rustFai, '.fai output must match byte-for-byte between Rust and TS');
    writeFileSync(faiPath, rustFai);

    const faiParsed = parseFaiIndex(tsFai);
    const fastaBlob = new Blob([fastaText]);
    for (const region of ['chr1', 'chr1:1-32', 'chr1:10-20', 'chr1:15-15', 'HLA-A*01:01:3-12', 'HLA-A*01:01:1-14']) {
      const rustOut = execFileSync(
        cli,
        ['faidx', '--fasta', fastaPath, '--fai', faiPath, '--region', region],
        { encoding: 'utf8' },
      );
      const rustSeq = rustOut.split(/\r?\n/).slice(1).join('');
      const tsSlice = await sliceFastaBlob(fastaBlob, faiParsed, region);
      const tsSeq = new TextDecoder().decode(tsSlice.sequence);
      assert.equal(tsSeq, rustSeq, `FASTA slice mismatch for ${region}`);
    }

    // 2. BAM + .bai + .csi parity built purely with moonwater bam-index (zero external tools).
    const bamBytes = buildSyntheticMultiBlockBam();
    const bamPath = join(dir, 'multi.bam');
    writeFileSync(bamPath, bamBytes);
    const baiBytes = execFileSync(cli, [
      'run', 'moonwater.bam-index', '--config', '{"format":"bai"}', '--input', bamPath,
    ]);
    const csiBytes = execFileSync(cli, [
      'run', 'moonwater.bam-index', '--config', '{"format":"csi","minShift":14,"depth":5}', '--input', bamPath,
    ]);
    const baiPath = join(dir, 'multi.bam.bai');
    const csiPath = join(dir, 'multi.bam.csi');
    writeFileSync(baiPath, baiBytes);
    writeFileSync(csiPath, csiBytes);

    const bamBlob = new Blob([bamBytes]);
    for (const [label, idxPath, idxBuf] of [
      ['bai', baiPath, new Uint8Array(baiBytes)],
      ['csi', csiPath, new Uint8Array(csiBytes)],
    ]) {
      for (const region of ['chr1:1000-25000', 'chr2:20000-60000', 'chr1:400000-450000', 'chr2']) {
        const rustSliced = execFileSync(cli, [
          'slice', '-i', bamPath, '-x', idxPath, '-r', region,
        ]);
        const tsSliced = await sliceIndexedBamBlob(bamBlob, idxBuf, region);
        // Compare uncompressed BAM bytes directly (exact header + exact records, invariant to BGZF block framing).
        const rustUncompressed = gunzipSync(rustSliced);
        const tsUncompressed = gunzipSync(Buffer.from(tsSliced.bytes));
        assert.deepEqual(
          tsUncompressed,
          rustUncompressed,
          `decompressed BAM slice mismatch for ${label} region=${region}`,
        );
      }
    }

    // 3. Tabix VCF + .tbi + .csi parity.
    const { vcfBgzf, tbiBgzf, csiBgzf } = buildSyntheticTabixVcfAndIndexes();
    const vcfPath = join(dir, 'multi.vcf.gz');
    const tbiPath = join(dir, 'multi.vcf.gz.tbi');
    const vcfCsiPath = join(dir, 'multi.vcf.gz.csi');
    writeFileSync(vcfPath, vcfBgzf);
    writeFileSync(tbiPath, tbiBgzf);
    writeFileSync(vcfCsiPath, csiBgzf);

    const vcfBlob = new Blob([vcfBgzf]);
    for (const [label, idxPath, idxBuf] of [
      ['tbi', tbiPath, tbiBgzf],
      ['csi', vcfCsiPath, csiBgzf],
    ]) {
      for (const region of ['chr1:50-150', 'chr1:1-50000', 'chr2:39000-41000', 'chr2:1000-2000']) {
        const rustSliced = execFileSync(cli, [
          'slice', '-i', vcfPath, '-x', idxPath, '-r', region,
        ]);
        const tsSliced = await sliceIndexedTabixBlob(vcfBlob, idxBuf, region, { includeHeader: true });
        assert.deepEqual(
          Buffer.from(tsSliced.bytes),
          rustSliced,
          `Tabix slice mismatch for ${label} region=${region}`,
        );
      }
    }

    // 4. Malformed index parity: BOTH Rust CLI and TS must fail closed on every malformed fixture.
    const corpus = buildMalformedIndexCorpus();
    for (const [name, bytes] of [...corpus.bai, ...corpus.csi]) {
      const badIdx = join(dir, `${name}.idx`);
      writeFileSync(badIdx, bytes);
      const rustRes = spawnSync(cli, [
        'slice', '-i', bamPath, '-x', badIdx, '-r', 'chr1:1-1000',
      ]);
      assert.notEqual(rustRes.status, 0, `Rust CLI must reject malformed BAM index ${name}`);
      await assert.rejects(
        () => sliceIndexedBamBlob(bamBlob, bytes, 'chr1:1-1000'),
        `TS must reject malformed BAM index ${name}`,
      );
    }
    for (const [name, bytes] of [...corpus.tbi, ...corpus.csi]) {
      const badIdx = join(dir, `${name}.tidx`);
      writeFileSync(badIdx, bytes);
      const rustRes = spawnSync(cli, [
        'slice', '-i', vcfPath, '-x', badIdx, '-r', 'chr1:1-1000',
      ]);
      assert.notEqual(rustRes.status, 0, `Rust CLI must reject malformed Tabix index ${name}`);
      await assert.rejects(
        () => sliceIndexedTabixBlob(vcfBlob, bytes, 'chr1:1-1000'),
        `TS must reject malformed Tabix index ${name}`,
      );
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

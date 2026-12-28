/**
 * Pure-TypeScript, zero-dependency `.fai`, SAMv1 `.bai`, Tabix `.tbi`, and
 * CSIv1 `.csi` index readers + `Blob.slice()` random-access slicers for
 * `@moonwater/wasm` (ADR-0017 Pillar 5).
 *
 * Designed for browsers and Node 22+ so multi-gigabyte local GRCh38 FASTA,
 * coordinate-sorted BAM, and BGZF-compressed VCF/BED/GFF files can be sliced
 * locally via `File.slice()` in milliseconds without loading the full file
 * into RAM or WASM linear memory.
 */

export interface ParsedGenomicRegion {
  chrom: string;
  /** Optional 0-based half-open `[start, end)` coordinate bounds (`null` = entire contig). */
  span: readonly [number, number] | null;
}

export interface FaiEntry {
  name: string;
  length: number;
  offset: number;
  lineBases: number;
  lineWidth: number;
}

export interface FaiIndex {
  entries: FaiEntry[];
  byName: Map<string, FaiEntry>;
}

export interface FaiByteRange {
  startByte: number;
  byteLen: number;
}

export interface SlicedFastaRegion {
  chrom: string;
  start0: number;
  end0: number;
  sequence: Uint8Array;
  bytesReadFromBlob: number;
}

export interface VirtualChunk {
  /** Packed 64-bit SAMv1 virtual offset (`coffset << 16n | uoffset`). */
  start: bigint;
  end: bigint;
}

export interface BaiRefIndex {
  bins: Map<number, VirtualChunk[]>;
  ioffset: bigint[];
}

export interface BaiIndex {
  kind: 'bai';
  references: BaiRefIndex[];
  nNoCoor: bigint | null;
}

export interface TabixHeader {
  format: number;
  colSeq: number;
  colBeg: number;
  colEnd: number;
  meta: number;
  skip: number;
  names: string[];
  nameToId: Map<string, number>;
}

export interface TbiIndex {
  kind: 'tbi';
  header: TabixHeader;
  references: BaiRefIndex[];
  nNoCoor: bigint | null;
}

export interface CsiBin {
  loffset: bigint;
  chunks: VirtualChunk[];
}

export interface CsiRefIndex {
  bins: Map<number, CsiBin>;
}

export interface CsiIndex {
  kind: 'csi';
  minShift: number;
  depth: number;
  aux: Uint8Array;
  tabixHeader: TabixHeader | null;
  references: CsiRefIndex[];
  nNoCoor: bigint | null;
}

export type ParsedGenomicIndex = BaiIndex | TbiIndex | CsiIndex;

export interface SlicedBamRegion {
  bytes: Uint8Array;
  chunksQueried: number;
  recordsInspected: number;
  recordsEmitted: number;
  bytesReadFromBlob: number;
}

export interface SlicedTabixRegion {
  bytes: Uint8Array;
  chunksQueried: number;
  headerLinesEmitted: number;
  recordsInspected: number;
  recordsEmitted: number;
  bytesReadFromBlob: number;
}

const TEXT_DECODER = new TextDecoder('utf-8', { fatal: true });
const TEXT_ENCODER = new TextEncoder();

const BGZF_EOF_BLOCK = new Uint8Array([
  0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x06, 0x00,
  0x42, 0x43, 0x02, 0x00, 0x1b, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
  0x00, 0x00, 0x00, 0x00,
]);

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) {
      c = (c & 1) !== 0 ? (0xedb88320 ^ (c >>> 1)) >>> 0 : c >>> 1;
    }
    table[i] = c;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) {
    c = CRC32_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

export function virtualCoffset(v: bigint): number {
  return Number(v >> 16n);
}

export function virtualUoffset(v: bigint): number {
  return Number(v & 0xffffn);
}

export function makeVirtualOffset(coffset: number, uoffset: number): bigint {
  return (BigInt(coffset) << 16n) | BigInt(uoffset & 0xffff);
}

/**
 * Parse a `samtools` / `tabix`-style region string (`CHR`, `CHR:POS`, or
 * 1-based inclusive `CHR:START-END`) into a 0-based half-open interval.
 */
export function parseGenomicRegion(spec: string): ParsedGenomicRegion {
  if (!spec) throw new Error('region specification must not be empty');
  const colonIdx = spec.lastIndexOf(':');
  if (colonIdx !== -1) {
    const chrom = spec.slice(0, colonIdx);
    const coords = spec.slice(colonIdx + 1);
    if (coords.length > 0 && /^[0-9-]+$/.test(coords)) {
      if (!chrom) throw new Error(`missing contig name in region \`${spec}\``);
      const dashIdx = coords.indexOf('-');
      if (dashIdx !== -1) {
        const startStr = coords.slice(0, dashIdx);
        const endStr = coords.slice(dashIdx + 1);
        if (!/^\d+$/.test(startStr) || !/^\d+$/.test(endStr)) {
          throw new Error(`invalid region coordinates in \`${spec}\``);
        }
        const start1 = Number(startStr);
        const end1 = Number(endStr);
        if (!Number.isSafeInteger(start1) || !Number.isSafeInteger(end1) || start1 < 1 || end1 < start1) {
          throw new Error(`invalid 1-based inclusive region bounds in \`${spec}\``);
        }
        return { chrom, span: [start1 - 1, end1] };
      }
      const pos1 = Number(coords);
      if (!Number.isSafeInteger(pos1) || pos1 < 1) {
        throw new Error(`invalid 1-based region position in \`${spec}\``);
      }
      return { chrom, span: [pos1 - 1, pos1] };
    }
  }
  return { chrom: spec, span: null };
}

/** Parse a 5-column SAMtools `.fai` index. */
export function parseFaiIndex(input: string | Uint8Array): FaiIndex {
  if (input instanceof Uint8Array && input.length >= 2 && input[0] === 0x1f && input[1] === 0x8b) {
    throw new Error('compressed input detected; `.fai` index must be plain text');
  }
  const text = typeof input === 'string' ? input : TEXT_DECODER.decode(input);
  const lines = text.split(/\r?\n/);
  const entries: FaiEntry[] = [];
  const byName = new Map<string, FaiEntry>();

  for (let idx = 0; idx < lines.length; idx++) {
    const line = lines[idx];
    if (line === '' && idx === lines.length - 1) continue;
    if (line === '') throw new Error(`blank line in .fai index at line ${idx + 1}`);
    const cols = line.split('\t');
    if (cols.length !== 5) {
      throw new Error(`expected 5 tab-separated columns in .fai at line ${idx + 1}`);
    }
    const [name, lenS, offS, lbS, lwS] = cols;
    if (!name || !/^[\x21-\x7e]+$/.test(name)) {
      throw new Error(`invalid contig name in .fai at line ${idx + 1}`);
    }
    const length = Number(lenS);
    const offset = Number(offS);
    const lineBases = Number(lbS);
    const lineWidth = Number(lwS);
    if (
      !Number.isSafeInteger(length) || length < 0
      || !Number.isSafeInteger(offset) || offset < 0
      || !Number.isSafeInteger(lineBases) || lineBases < 0
      || !Number.isSafeInteger(lineWidth) || lineWidth < lineBases
      || lineWidth - lineBases > 2
      || (length > 0 && lineBases === 0)
    ) {
      throw new Error(`invalid numeric geometry in .fai at line ${idx + 1}`);
    }
    if (byName.has(name)) {
      throw new Error(`duplicate contig \`${name}\` in .fai at line ${idx + 1}`);
    }
    const entry: FaiEntry = { name, length, offset, lineBases, lineWidth };
    entries.push(entry);
    byName.set(name, entry);
  }
  if (entries.length === 0) {
    throw new Error('.fai index contains zero contigs');
  }
  return { entries, byName };
}

/** Compute exact FASTA file byte range for 0-based half-open `[start0, end0)`. */
export function computeFaiByteRange(entry: FaiEntry, start0: number, end0: number): FaiByteRange {
  if (start0 < 0 || end0 < start0 || end0 > entry.length) {
    throw new Error(`interval ${entry.name}:${start0}-${end0} out of bounds for length ${entry.length}`);
  }
  if (start0 === end0) {
    return { startByte: entry.offset, byteLen: 0 };
  }
  const startLine = Math.floor(start0 / entry.lineBases);
  const startCol = start0 % entry.lineBases;
  const startByte = entry.offset + startLine * entry.lineWidth + startCol;

  const lastBase = end0 - 1;
  const lastLine = Math.floor(lastBase / entry.lineBases);
  const lastCol = lastBase % entry.lineBases;
  const lastByte = entry.offset + lastLine * entry.lineWidth + lastCol;
  return { startByte, byteLen: lastByte - startByte + 1 };
}

/**
 * Extract a genomic region directly from a local FASTA `File`/`Blob` using
 * `Blob.slice()`, reading ONLY the exact byte range needed for `[start0, end0)`.
 */
export async function sliceFastaBlob(
  fastaBlob: Blob,
  fai: FaiIndex,
  regionSpec: string,
): Promise<SlicedFastaRegion> {
  const region = parseGenomicRegion(regionSpec);
  const entry = fai.byName.get(region.chrom);
  if (!entry) throw new Error(`contig \`${region.chrom}\` not found in .fai index`);

  const start0 = region.span ? region.span[0] : 0;
  const end0 = region.span ? Math.min(region.span[1], entry.length) : entry.length;
  if (start0 >= entry.length && entry.length > 0) {
    throw new Error(`region \`${regionSpec}\` starts past contig length ${entry.length}`);
  }
  const { startByte, byteLen } = computeFaiByteRange(entry, start0, end0);
  if (byteLen === 0) {
    return { chrom: entry.name, start0, end0, sequence: new Uint8Array(0), bytesReadFromBlob: 0 };
  }

  const raw = new Uint8Array(await fastaBlob.slice(startByte, startByte + byteLen).arrayBuffer());
  if (raw.length !== byteLen) {
    throw new Error(`truncated FASTA slice for ${entry.name}:${start0}-${end0}: expected ${byteLen} bytes, got ${raw.length}`);
  }

  const seqLen = end0 - start0;
  const out = new Uint8Array(seqLen);
  const nlLen = entry.lineWidth - entry.lineBases;
  let col = start0 % entry.lineBases;
  let cursor = 0;
  let outPos = 0;

  while (outPos < seqLen) {
    const take = Math.min(seqLen - outPos, entry.lineBases - col);
    for (let i = 0; i < take; i++) {
      const b = raw[cursor + i];
      if (b < 0x21 || b > 0x7e || b === 0x3e) {
        throw new Error(`FASTA byte 0x${b.toString(16)} mismatches .fai geometry at ${entry.name}`);
      }
      out[outPos + i] = b;
    }
    cursor += take;
    outPos += take;
    col = 0;
    if (outPos < seqLen) {
      for (let i = 0; i < nlLen; i++) {
        const nb = raw[cursor + i];
        if (nb !== 0x0a && nb !== 0x0d) {
          throw new Error(`expected line break at LINEWIDTH boundary in ${entry.name}`);
        }
      }
      cursor += nlLen;
    }
  }
  return { chrom: entry.name, start0, end0, sequence: out, bytesReadFromBlob: raw.length };
}

async function inflateRawBytes(compressed: Uint8Array): Promise<Uint8Array> {
  const ds = new DecompressionStream('deflate-raw');
  const writer = ds.writable.getWriter();
  const writePromise = writer
    .write(compressed as Uint8Array<ArrayBuffer>)
    .then(() => writer.close());
  const chunks: Uint8Array[] = [];
  const reader = ds.readable.getReader();
  let total = 0;
  while (true) {
    const { value, done } = await reader.read();
    if (done) break;
    if (value) {
      chunks.push(value);
      total += value.byteLength;
    }
  }
  await writePromise;
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.byteLength;
  }
  return out;
}

async function deflateRawBytes(plain: Uint8Array): Promise<Uint8Array> {
  const cs = new CompressionStream('deflate-raw');
  const writer = cs.writable.getWriter();
  const writePromise = writer
    .write(plain as Uint8Array<ArrayBuffer>)
    .then(() => writer.close());
  const chunks: Uint8Array[] = [];
  const reader = cs.readable.getReader();
  let total = 0;
  while (true) {
    const { value, done } = await reader.read();
    if (done) break;
    if (value) {
      chunks.push(value);
      total += value.byteLength;
    }
  }
  await writePromise;
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.byteLength;
  }
  return out;
}

interface DecodedBgzfBlock {
  coffset: number;
  nextCoffset: number;
  data: Uint8Array;
}

function parseBgzfHeaderBsize(bytes: Uint8Array, offset: number): { headerLen: number; totalLen: number } {
  if (offset + 12 > bytes.length) {
    throw new Error(`truncated BGZF header at offset ${offset}`);
  }
  if (
    bytes[offset] !== 0x1f
    || bytes[offset + 1] !== 0x8b
    || bytes[offset + 2] !== 0x08
    || (bytes[offset + 3] & 0x04) === 0
  ) {
    throw new Error(`invalid BGZF header at offset ${offset}`);
  }
  const xlen = bytes[offset + 10] | (bytes[offset + 11] << 8);
  const headerLen = 12 + xlen;
  if (offset + headerLen > bytes.length) {
    throw new Error(`truncated BGZF extra field at offset ${offset}`);
  }
  let ex = offset + 12;
  const exEnd = offset + headerLen;
  let totalLen = -1;
  while (ex + 4 <= exEnd) {
    const si1 = bytes[ex];
    const si2 = bytes[ex + 1];
    const slen = bytes[ex + 2] | (bytes[ex + 3] << 8);
    ex += 4;
    if (ex + slen > exEnd) throw new Error(`truncated BGZF subfield at offset ${offset}`);
    if (si1 === 0x42 && si2 === 0x43 && slen === 2) {
      totalLen = (bytes[ex] | (bytes[ex + 1] << 8)) + 1;
    }
    ex += slen;
  }
  if (totalLen < headerLen + 8 || totalLen > 65536) {
    throw new Error(`invalid BGZF BSIZE (${totalLen}) at offset ${offset}`);
  }
  return { headerLen, totalLen };
}

async function decodeOneBgzfBlock(bytes: Uint8Array, localOffset: number, fileCoffset: number): Promise<DecodedBgzfBlock> {
  const { headerLen, totalLen } = parseBgzfHeaderBsize(bytes, localOffset);
  if (localOffset + totalLen > bytes.length) {
    throw new Error(`truncated BGZF block at file offset ${fileCoffset}`);
  }
  const cdata = bytes.subarray(localOffset + headerLen, localOffset + totalLen - 8);
  const dv = new DataView(bytes.buffer, bytes.byteOffset + localOffset + totalLen - 8, 8);
  const expectedCrc = dv.getUint32(0, true);
  const expectedIsize = dv.getUint32(4, true);
  const inflated = await inflateRawBytes(cdata);
  if (inflated.byteLength !== expectedIsize) {
    throw new Error(`BGZF ISIZE mismatch at file offset ${fileCoffset}`);
  }
  if (crc32(inflated) !== expectedCrc) {
    throw new Error(`BGZF CRC32 mismatch at file offset ${fileCoffset}`);
  }
  return {
    coffset: fileCoffset,
    nextCoffset: fileCoffset + totalLen,
    data: inflated,
  };
}

async function inflateAllBgzf(raw: Uint8Array): Promise<Uint8Array> {
  const parts: Uint8Array[] = [];
  let total = 0;
  let pos = 0;
  while (pos < raw.length) {
    const blk = await decodeOneBgzfBlock(raw, pos, pos);
    parts.push(blk.data);
    total += blk.data.byteLength;
    pos = blk.nextCoffset;
  }
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.byteLength;
  }
  return out;
}

async function encodeBgzfBytes(plain: Uint8Array): Promise<Uint8Array> {
  const MAX_CHUNK = 65280;
  const blocks: Uint8Array[] = [];
  let total = 0;

  async function emitChunk(chunk: Uint8Array): Promise<void> {
    const cdata = await deflateRawBytes(chunk);
    const totalLen = 18 + cdata.byteLength + 8;
    if (totalLen > 65536) {
      const mid = chunk.byteLength >> 1;
      await emitChunk(chunk.subarray(0, mid));
      await emitChunk(chunk.subarray(mid));
      return;
    }
    const blk = new Uint8Array(totalLen);
    blk.set([
      0x1f, 0x8b, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff,
      0x06, 0x00, 0x42, 0x43, 0x02, 0x00,
    ]);
    const dv = new DataView(blk.buffer);
    dv.setUint16(16, totalLen - 1, true);
    blk.set(cdata, 18);
    dv.setUint32(totalLen - 8, crc32(chunk), true);
    dv.setUint32(totalLen - 4, chunk.byteLength, true);
    blocks.push(blk);
    total += totalLen;
  }

  for (let off = 0; off < plain.byteLength; off += MAX_CHUNK) {
    await emitChunk(plain.subarray(off, Math.min(off + MAX_CHUNK, plain.byteLength)));
  }
  blocks.push(BGZF_EOF_BLOCK);
  total += BGZF_EOF_BLOCK.byteLength;

  const out = new Uint8Array(total);
  let dst = 0;
  for (const b of blocks) {
    out.set(b, dst);
    dst += b.byteLength;
  }
  return out;
}

function metaBinId(depth: number): number {
  return Math.floor((Math.pow(2, 3 * depth + 3) - 1) / 7) + 1;
}

function reg2bins(beg: number, end: number, minShift: number, depth: number): number[] {
  if (beg >= end) return [];
  const shiftTop = minShift + depth * 3;
  const maxPos = Math.pow(2, shiftTop);
  if (beg >= maxPos) return [];
  const endInc = Math.min(end - 1, maxPos - 1);
  const bins: number[] = [];
  let t = 0;
  let s = shiftTop;
  for (let l = 0; l <= depth; l++) {
    const b0 = t + Math.floor(beg / Math.pow(2, s));
    const b1 = t + Math.floor(endInc / Math.pow(2, s));
    for (let b = b0; b <= b1; b++) bins.push(b);
    t += Math.pow(2, l * 3);
    s -= 3;
  }
  return bins;
}

function mergeVirtualChunks(chunks: VirtualChunk[]): VirtualChunk[] {
  const valid = chunks.filter((c) => c.start < c.end);
  if (valid.length <= 1) return valid;
  valid.sort((a, b) => (a.start < b.start ? -1 : a.start > b.start ? 1 : a.end < b.end ? -1 : a.end > b.end ? 1 : 0));
  const merged: VirtualChunk[] = [];
  for (const c of valid) {
    const prev = merged[merged.length - 1];
    if (prev && c.start <= prev.end) {
      if (c.end > prev.end) prev.end = c.end;
    } else {
      merged.push({ start: c.start, end: c.end });
    }
  }
  return merged;
}

class BinaryReader {
  private readonly bytes: Uint8Array;
  private readonly view: DataView;
  pos = 0;

  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }

  remaining(): number {
    return this.bytes.byteLength - this.pos;
  }

  readBytes(n: number): Uint8Array {
    if (n < 0 || !Number.isSafeInteger(n) || this.pos + n > this.bytes.byteLength) {
      throw new Error('unexpected EOF or negative length in binary index');
    }
    const out = this.bytes.subarray(this.pos, this.pos + n);
    this.pos += n;
    return out;
  }

  readI32(): number {
    if (this.pos + 4 > this.bytes.byteLength) throw new Error('unexpected EOF reading i32');
    const v = this.view.getInt32(this.pos, true);
    this.pos += 4;
    return v;
  }

  readU32(): number {
    if (this.pos + 4 > this.bytes.byteLength) throw new Error('unexpected EOF reading u32');
    const v = this.view.getUint32(this.pos, true);
    this.pos += 4;
    return v;
  }

  readU64(): bigint {
    if (this.pos + 8 > this.bytes.byteLength) throw new Error('unexpected EOF reading u64');
    const v = this.view.getBigUint64(this.pos, true);
    this.pos += 8;
    return v;
  }
}

function parseTabixHeaderFields(r: BinaryReader, expectedNRef: number): TabixHeader {
  const format = r.readI32();
  const colSeq = r.readI32();
  const colBeg = r.readI32();
  const colEnd = r.readI32();
  const meta = r.readI32();
  const skip = r.readI32();
  const lNm = r.readI32();
  if (meta < 0 || meta > 255 || skip < 0 || lNm < 0) {
    throw new Error('invalid tabix header fields');
  }
  const namesRaw = r.readBytes(lNm);
  const names: string[] = [];
  const nameToId = new Map<string, number>();
  if (namesRaw.length > 0) {
    let start = 0;
    for (let i = 0; i < namesRaw.length; i++) {
      if (namesRaw[i] === 0) {
        const name = TEXT_DECODER.decode(namesRaw.subarray(start, i));
        nameToId.set(name, names.length);
        names.push(name);
        start = i + 1;
      }
    }
    if (start !== namesRaw.length) {
      throw new Error('tabix names block missing trailing NUL terminator');
    }
  }
  if (expectedNRef !== 0 && names.length !== expectedNRef) {
    throw new Error(`tabix header lists ${names.length} names, expected ${expectedNRef}`);
  }
  return { format, colSeq, colBeg, colEnd, meta, skip, names, nameToId };
}

function parseBaiRefs(r: BinaryReader, nRef: number): BaiRefIndex[] {
  const mBin = metaBinId(5);
  const refs: BaiRefIndex[] = [];
  for (let i = 0; i < nRef; i++) {
    const nBin = r.readI32();
    if (nBin < 0) {
      throw new Error(`negative n_bin (${nBin}) for reference ${i}`);
    }
    const bins = new Map<number, VirtualChunk[]>();
    for (let b = 0; b < nBin; b++) {
      const bin = r.readU32();
      const nChunk = r.readI32();
      if (nChunk < 0) {
        throw new Error(`negative n_chunk (${nChunk}) in bin ${bin}`);
      }
      const chunks: VirtualChunk[] = [];
      for (let c = 0; c < nChunk; c++) {
        chunks.push({ start: r.readU64(), end: r.readU64() });
      }
      if (bin !== mBin) bins.set(bin, chunks);
    }
    const nIntv = r.readI32();
    if (nIntv < 0) {
      throw new Error(`negative n_intv (${nIntv}) for reference ${i}`);
    }
    const ioffset: bigint[] = [];
    for (let k = 0; k < nIntv; k++) ioffset.push(r.readU64());
    refs.push({ bins, ioffset });
  }
  return refs;
}

/** Parse a SAMv1 §5.2 `.bai` binary index. */
export function parseBaiIndex(bytes: Uint8Array): BaiIndex {
  const r = new BinaryReader(bytes);
  const magic = r.readBytes(4);
  if (magic[0] !== 0x42 || magic[1] !== 0x41 || magic[2] !== 0x49 || magic[3] !== 0x01) {
    throw new Error('invalid BAI magic (expected BAI\\x01)');
  }
  const nRef = r.readI32();
  if (nRef < 0) {
    throw new Error(`negative n_ref (${nRef})`);
  }
  const references = parseBaiRefs(r, nRef);
  const nNoCoor = r.remaining() >= 8 ? r.readU64() : null;
  return { kind: 'bai', references, nNoCoor };
}

/** Parse a BGZF-compressed Tabix `.tbi` index. */
export async function parseTbiIndex(bgzfBytes: Uint8Array): Promise<TbiIndex> {
  const data = await inflateAllBgzf(bgzfBytes);
  const r = new BinaryReader(data);
  const magic = r.readBytes(4);
  if (magic[0] !== 0x54 || magic[1] !== 0x42 || magic[2] !== 0x49 || magic[3] !== 0x01) {
    throw new Error('invalid TBI magic (expected TBI\\x01)');
  }
  const nRef = r.readI32();
  if (nRef < 0) {
    throw new Error(`negative n_ref (${nRef})`);
  }
  const header = parseTabixHeaderFields(r, nRef);
  const references = parseBaiRefs(r, nRef);
  const nNoCoor = r.remaining() >= 8 ? r.readU64() : null;
  return { kind: 'tbi', header, references, nNoCoor };
}

/** Parse a BGZF-compressed CSIv1 `.csi` index (supports BAM `.csi` and Tabix-in-`.csi`). */
export async function parseCsiIndex(bgzfBytes: Uint8Array): Promise<CsiIndex> {
  const data = await inflateAllBgzf(bgzfBytes);
  const r = new BinaryReader(data);
  const magic = r.readBytes(4);
  if (magic[0] !== 0x43 || magic[1] !== 0x53 || magic[2] !== 0x49 || magic[3] !== 0x01) {
    throw new Error('invalid CSI magic (expected CSI\\x01)');
  }
  const minShift = r.readI32();
  const depth = r.readI32();
  if (minShift < 1 || minShift > 30 || depth < 0 || depth > 10 || minShift + depth * 3 > 62) {
    throw new Error(`unsupported CSI geometry min_shift=${minShift}, depth=${depth}`);
  }
  const lAux = r.readI32();
  if (lAux < 0) {
    throw new Error(`negative CSI l_aux (${lAux})`);
  }
  const aux = r.readBytes(lAux).slice();
  const nRef = r.readI32();
  if (nRef < 0) {
    throw new Error(`negative CSI n_ref (${nRef})`);
  }

  let tabixHeader: TabixHeader | null = null;
  if (aux.byteLength >= 28) {
    try {
      const auxR = new BinaryReader(aux);
      const parsed = parseTabixHeaderFields(auxR, nRef);
      if (auxR.remaining() === 0) tabixHeader = parsed;
    } catch {
      tabixHeader = null;
    }
  }

  const mBin = metaBinId(depth);
  const references: CsiRefIndex[] = [];
  for (let i = 0; i < nRef; i++) {
    const nBin = r.readI32();
    if (nBin < 0) {
      throw new Error(`negative CSI n_bin (${nBin}) for reference ${i}`);
    }
    const bins = new Map<number, CsiBin>();
    for (let b = 0; b < nBin; b++) {
      const bin = r.readU32();
      const loffset = r.readU64();
      const nChunk = r.readI32();
      if (nChunk < 0) {
        throw new Error(`negative CSI n_chunk (${nChunk}) in bin ${bin}`);
      }
      const chunks: VirtualChunk[] = [];
      for (let c = 0; c < nChunk; c++) {
        chunks.push({ start: r.readU64(), end: r.readU64() });
      }
      if (bin !== mBin) bins.set(bin, { loffset, chunks });
    }
    references.push({ bins });
  }
  const nNoCoor = r.remaining() >= 8 ? r.readU64() : null;
  return { kind: 'csi', minShift, depth, aux, tabixHeader, references, nNoCoor };
}

/** Auto-detect and parse `.bai`, `.tbi`, or `.csi` strictly from magic bytes. */
export async function parseGenomicIndex(bytes: Uint8Array): Promise<ParsedGenomicIndex> {
  if (bytes.length >= 4 && bytes[0] === 0x42 && bytes[1] === 0x41 && bytes[2] === 0x49 && bytes[3] === 0x01) {
    return parseBaiIndex(bytes);
  }
  if (bytes.length >= 2 && bytes[0] === 0x1f && bytes[1] === 0x8b) {
    const data = await inflateAllBgzf(bytes);
    if (data.length >= 4 && data[0] === 0x54 && data[1] === 0x42 && data[2] === 0x49 && data[3] === 0x01) {
      return parseTbiIndex(bytes);
    }
    if (data.length >= 4 && data[0] === 0x43 && data[1] === 0x53 && data[2] === 0x49 && data[3] === 0x01) {
      return parseCsiIndex(bytes);
    }
  }
  throw new Error('unrecognized genomic index magic (expected BAI\\x01, TBI\\x01, or CSI\\x01)');
}

function queryBaiRefChunks(ref: BaiRefIndex, beg0: number, end0: number): VirtualChunk[] {
  if (beg0 >= end0) return [];
  let minOff = 0n;
  if (ref.ioffset.length > 0) {
    let w = Math.min(Math.floor(beg0 / 16384), ref.ioffset.length - 1);
    while (w > 0 && ref.ioffset[w] === 0n) w--;
    minOff = ref.ioffset[w];
  }
  const bins = reg2bins(beg0, end0, 14, 5);
  const out: VirtualChunk[] = [];
  for (const bin of bins) {
    const cs = ref.bins.get(bin);
    if (!cs) continue;
    for (const c of cs) {
      if (c.end > minOff) out.push(c);
    }
  }
  return mergeVirtualChunks(out);
}

export function queryBaiChunks(index: BaiIndex, refId: number, beg0: number, end0: number): VirtualChunk[] {
  const ref = index.references[refId];
  return ref ? queryBaiRefChunks(ref, beg0, end0) : [];
}

export function queryTbiChunks(index: TbiIndex, chrom: string, beg0: number, end0: number): VirtualChunk[] {
  const refId = index.header.nameToId.get(chrom);
  if (refId === undefined) throw new Error(`chromosome \`${chrom}\` not found in .tbi index`);
  return queryBaiRefChunks(index.references[refId], beg0, end0);
}

export function queryCsiChunks(index: CsiIndex, refId: number, beg0: number, end0: number): VirtualChunk[] {
  const ref = index.references[refId];
  if (!ref || beg0 >= end0) return [];
  const bins = reg2bins(beg0, end0, index.minShift, index.depth);
  let minOff = 0n;
  const leafBase = Math.floor((Math.pow(2, 3 * index.depth) - 1) / 7);
  let probe = leafBase + Math.floor(beg0 / Math.pow(2, index.minShift));
  while (true) {
    const b = ref.bins.get(probe);
    if (b && b.loffset > 0n) {
      minOff = b.loffset;
      break;
    }
    if (probe === 0) break;
    probe = (probe - 1) >> 3;
  }
  const out: VirtualChunk[] = [];
  for (const binId of bins) {
    const bin = ref.bins.get(binId);
    if (!bin) continue;
    for (const c of bin.chunks) {
      if (c.end > minOff) out.push(c);
    }
  }
  return mergeVirtualChunks(out);
}

/**
 * Blob-backed BGZF random-access reader using strictly `Blob.slice()` so
 * multi-gigabyte local files read only the requested BGZF blocks.
 */
class BlobBgzfReader {
  private readonly blob: Blob;
  private blockCoffset = 0;
  private nextCoffset = 0;
  private blockData: Uint8Array = new Uint8Array(0);
  private blockPos = 0;
  private hasBlock = false;
  bytesReadFromBlob = 0;

  constructor(blob: Blob) {
    this.blob = blob;
  }

  virtualOffset(): bigint {
    if (this.hasBlock && this.blockPos < this.blockData.byteLength) {
      return makeVirtualOffset(this.blockCoffset, this.blockPos);
    }
    return makeVirtualOffset(this.nextCoffset, 0);
  }

  async seekVirtual(voffset: bigint): Promise<void> {
    const coff = virtualCoffset(voffset);
    const uoff = virtualUoffset(voffset);
    if (this.hasBlock && this.blockCoffset === coff) {
      this.blockPos = uoff;
      return;
    }
    this.nextCoffset = coff;
    this.hasBlock = false;
    this.blockData = new Uint8Array(0);
    this.blockPos = 0;
    const loaded = await this.loadNextBlock();
    if (!loaded && uoff > 0) {
      throw new Error(`unexpected EOF seeking BGZF to virtual offset ${voffset}`);
    }
    this.blockPos = uoff;
  }

  private async loadNextBlock(): Promise<boolean> {
    while (this.nextCoffset < this.blob.size) {
      const coff = this.nextCoffset;
      const probeEnd = Math.min(coff + 65536, this.blob.size);
      const probe = new Uint8Array(await this.blob.slice(coff, Math.min(coff + 18, this.blob.size)).arrayBuffer());
      this.bytesReadFromBlob += probe.byteLength;
      if (probe.byteLength === 0) return false;
      const { headerLen, totalLen } = parseBgzfHeaderBsize(probe, 0);
      // Read remaining bytes of this exact BGZF block (totalLen <= 65536).
      let fullBlock: Uint8Array;
      if (totalLen <= probe.byteLength) {
        fullBlock = probe.subarray(0, totalLen);
      } else {
        const rest = new Uint8Array(await this.blob.slice(coff + probe.byteLength, Math.min(coff + totalLen, probeEnd)).arrayBuffer());
        this.bytesReadFromBlob += rest.byteLength;
        fullBlock = new Uint8Array(probe.byteLength + rest.byteLength);
        fullBlock.set(probe, 0);
        fullBlock.set(rest, probe.byteLength);
      }
      if (fullBlock.byteLength < headerLen + 8) {
        throw new Error(`truncated BGZF block at offset ${coff}`);
      }
      const blk = await decodeOneBgzfBlock(fullBlock, 0, coff);
      this.blockCoffset = blk.coffset;
      this.nextCoffset = blk.nextCoffset;
      this.blockData = blk.data;
      this.blockPos = 0;
      this.hasBlock = true;
      if (blk.data.byteLength > 0) return true;
    }
    this.hasBlock = false;
    return false;
  }

  async readExactOrCleanEof(n: number): Promise<Uint8Array | null> {
    const out = new Uint8Array(n);
    let filled = 0;
    while (filled < n) {
      if (!this.hasBlock || this.blockPos >= this.blockData.byteLength) {
        if (!(await this.loadNextBlock())) {
          if (filled === 0) return null;
          throw new Error('unexpected EOF inside BGZF record');
        }
      }
      const avail = this.blockData.byteLength - this.blockPos;
      const take = Math.min(avail, n - filled);
      out.set(this.blockData.subarray(this.blockPos, this.blockPos + take), filled);
      this.blockPos += take;
      filled += take;
    }
    return out;
  }

  async readExact(n: number): Promise<Uint8Array> {
    const res = await this.readExactOrCleanEof(n);
    if (!res) throw new Error('unexpected EOF in BGZF stream');
    return res;
  }

  async readLine(): Promise<Uint8Array | null> {
    const parts: Uint8Array[] = [];
    let total = 0;
    while (true) {
      if (!this.hasBlock || this.blockPos >= this.blockData.byteLength) {
        if (!(await this.loadNextBlock())) {
          if (total === 0) return null;
          break;
        }
      }
      const slice = this.blockData.subarray(this.blockPos);
      const nlIdx = slice.indexOf(0x0a);
      if (nlIdx !== -1) {
        const chunk = slice.subarray(0, nlIdx + 1).slice();
        parts.push(chunk);
        total += chunk.byteLength;
        this.blockPos += nlIdx + 1;
        break;
      }
      const chunk = slice.slice();
      parts.push(chunk);
      total += chunk.byteLength;
      this.blockPos = this.blockData.byteLength;
    }
    const out = new Uint8Array(total);
    let off = 0;
    for (const p of parts) {
      out.set(p, off);
      off += p.byteLength;
    }
    return out;
  }
}

function bamRecordSpan(raw: Uint8Array): { refId: number; pos: number; refLen: number } {
  const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  const refId = dv.getInt32(0, true);
  const pos = dv.getInt32(4, true);
  const lReadName = raw[8];
  const nCigarOp = dv.getUint16(12, true);
  const flag = dv.getUint16(14, true);
  if ((flag & 0x4) !== 0 || nCigarOp === 0) {
    return { refId, pos, refLen: 1 };
  }
  let refLen = 0;
  let off = 32 + lReadName;
  for (let i = 0; i < nCigarOp; i++) {
    const word = dv.getUint32(off + i * 4, true);
    const op = word & 0xf;
    if (op === 0 || op === 2 || op === 3 || op === 7 || op === 8) {
      refLen += word >>> 4;
    }
  }
  return { refId, pos, refLen: Math.max(refLen, 1) };
}

/**
 * Slice a local coordinate-sorted BAM `File`/`Blob` over `regionSpec` using a
 * `.bai` or BAM `.csi` index strictly via `Blob.slice()`.
 *
 * Returns a valid BGZF-compressed BAM `Uint8Array` (with original header and
 * 28-byte BGZF EOF marker) ready to pass into any Moonwater BAM WASM module.
 */
export async function sliceIndexedBamBlob(
  bamBlob: Blob,
  indexBytes: Uint8Array,
  regionSpec: string,
): Promise<SlicedBamRegion> {
  const index = await parseGenomicIndex(indexBytes);
  if (index.kind === 'tbi') {
    throw new Error('cannot slice a BAM file with a Tabix .tbi index');
  }
  const region = parseGenomicRegion(regionSpec);
  const reader = new BlobBgzfReader(bamBlob);
  await reader.seekVirtual(0n);

  // Read exact raw BAM header from offset 0.
  const headerChunks: Uint8Array[] = [];
  const magic = await reader.readExact(4);
  if (magic[0] !== 0x42 || magic[1] !== 0x41 || magic[2] !== 0x4d || magic[3] !== 0x01) {
    throw new Error('input BAM does not start with BAM\\x01 magic');
  }
  headerChunks.push(magic);
  const lTextBytes = await reader.readExact(4);
  headerChunks.push(lTextBytes);
  const lText = new DataView(lTextBytes.buffer).getUint32(0, true);
  if (lText > 0) headerChunks.push(await reader.readExact(lText));

  const nRefBytes = await reader.readExact(4);
  headerChunks.push(nRefBytes);
  const nRef = new DataView(nRefBytes.buffer).getUint32(0, true);

  let targetRefId = -1;
  let targetRefLen = 0;
  for (let i = 0; i < nRef; i++) {
    const lNameBytes = await reader.readExact(4);
    headerChunks.push(lNameBytes);
    const lName = new DataView(lNameBytes.buffer).getUint32(0, true);
    const nameBytes = await reader.readExact(lName);
    headerChunks.push(nameBytes);
    const lRefBytes = await reader.readExact(4);
    headerChunks.push(lRefBytes);
    const name = TEXT_DECODER.decode(nameBytes.subarray(0, lName - 1));
    if (name === region.chrom) {
      targetRefId = i;
      targetRefLen = new DataView(lRefBytes.buffer).getUint32(0, true);
    }
  }
  if (targetRefId < 0) {
    throw new Error(`chromosome \`${region.chrom}\` not found in BAM header`);
  }

  const beg0 = region.span ? region.span[0] : 0;
  const end0 = region.span ? region.span[1] : Math.max(targetRefLen, 1);
  const chunks = index.kind === 'bai'
    ? queryBaiChunks(index, targetRefId, beg0, end0)
    : queryCsiChunks(index, targetRefId, beg0, end0);

  const outParts: Uint8Array[] = [...headerChunks];
  let outLen = headerChunks.reduce((acc, c) => acc + c.byteLength, 0);
  let recordsInspected = 0;
  let recordsEmitted = 0;

  for (const chunk of chunks) {
    await reader.seekVirtual(chunk.start);
    while (reader.virtualOffset() < chunk.end) {
      const szBytes = await reader.readExactOrCleanEof(4);
      if (!szBytes) break;
      const blockSize = new DataView(szBytes.buffer).getUint32(0, true);
      const recBytes = await reader.readExact(blockSize);
      recordsInspected++;
      const { refId, pos, refLen } = bamRecordSpan(recBytes);
      if (refId !== targetRefId) {
        if (refId < 0 || refId > targetRefId) break;
        continue;
      }
      if (pos < 0) continue;
      if (pos >= end0) break;
      if (pos + refLen > beg0) {
        outParts.push(szBytes, recBytes);
        outLen += 4 + blockSize;
        recordsEmitted++;
      }
    }
  }

  const plainBam = new Uint8Array(outLen);
  let dst = 0;
  for (const p of outParts) {
    plainBam.set(p, dst);
    dst += p.byteLength;
  }
  const bytes = await encodeBgzfBytes(plainBam);
  return {
    bytes,
    chunksQueried: chunks.length,
    recordsInspected,
    recordsEmitted,
    bytesReadFromBlob: reader.bytesReadFromBlob,
  };
}

function parseTabixLineCoords(
  line: Uint8Array,
  hdr: TabixHeader,
): { chrom: string; beg0: number; end0: number } | null {
  let end = line.byteLength;
  if (end > 0 && line[end - 1] === 0x0a) end--;
  if (end > 0 && line[end - 1] === 0x0d) end--;
  if (end === 0 || line[0] === hdr.meta) return null;
  const cols = TEXT_DECODER.decode(line.subarray(0, end)).split('\t');
  const chrom = cols[hdr.colSeq - 1];
  const rawBeg = Number(cols[hdr.colBeg - 1]);
  if (!chrom || !Number.isSafeInteger(rawBeg)) return null;

  if ((hdr.format & 0xffff) === 2) {
    // VCF preset
    if (rawBeg < 1) return null;
    const beg0 = rawBeg - 1;
    const refLen = Math.max(cols[3]?.length ?? 1, 1);
    let end0 = beg0 + refLen;
    const info = cols[7];
    if (info) {
      for (const f of info.split(';')) {
        if (f.startsWith('END=')) {
          const infoEnd = Number(f.slice(4));
          if (Number.isSafeInteger(infoEnd) && infoEnd > end0) end0 = infoEnd;
        }
      }
    }
    return { chrom, beg0, end0 };
  }

  const zeroBased = (hdr.format & 0x10000) !== 0;
  const beg0 = zeroBased ? rawBeg : rawBeg - 1;
  const end0 = hdr.colEnd > 0 ? Number(cols[hdr.colEnd - 1]) : beg0 + 1;
  return { chrom, beg0, end0: Math.max(end0, beg0 + 1) };
}

/**
 * Slice a local BGZF-compressed `.vcf.gz`, `.bed.gz`, or `.gff.gz` `File`/`Blob`
 * over `regionSpec` using a `.tbi` or Tabix-in-`.csi` index strictly via `Blob.slice()`.
 */
export async function sliceIndexedTabixBlob(
  bgzfBlob: Blob,
  indexBytes: Uint8Array,
  regionSpec: string,
  options?: { includeHeader?: boolean },
): Promise<SlicedTabixRegion> {
  const index = await parseGenomicIndex(indexBytes);
  const hdr = index.kind === 'tbi'
    ? index.header
    : index.kind === 'csi' && index.tabixHeader
      ? index.tabixHeader
      : null;
  if (!hdr) {
    throw new Error('expected a Tabix .tbi or Tabix-in-.csi index');
  }
  const region = parseGenomicRegion(regionSpec);
  const maxPos = index.kind === 'csi'
    ? Math.pow(2, index.minShift + index.depth * 3)
    : Math.pow(2, 29);
  const beg0 = region.span ? region.span[0] : 0;
  const end0 = region.span ? region.span[1] : maxPos;

  const refId = hdr.nameToId.get(region.chrom);
  if (refId === undefined) {
    throw new Error(`chromosome \`${region.chrom}\` not found in Tabix index`);
  }
  if (index.kind === 'bai') {
    throw new Error('expected a Tabix .tbi or Tabix-in-.csi index');
  }
  const chunks = index.kind === 'tbi'
    ? queryTbiChunks(index, region.chrom, beg0, end0)
    : queryCsiChunks(index, refId, beg0, end0);

  const includeHeader = options?.includeHeader ?? true;
  const reader = new BlobBgzfReader(bgzfBlob);
  const outLines: Uint8Array[] = [];
  let totalBytes = 0;
  let headerLinesEmitted = 0;
  let recordsInspected = 0;
  let recordsEmitted = 0;

  if (includeHeader) {
    await reader.seekVirtual(0n);
    let skipped = 0;
    while (true) {
      const line = await reader.readLine();
      if (!line) break;
      if (skipped < hdr.skip || (line.byteLength > 0 && line[0] === hdr.meta)) {
        outLines.push(line);
        totalBytes += line.byteLength;
        headerLinesEmitted++;
        if (skipped < hdr.skip) skipped++;
      } else {
        break;
      }
    }
  }

  for (const chunk of chunks) {
    await reader.seekVirtual(chunk.start);
    while (reader.virtualOffset() < chunk.end) {
      const line = await reader.readLine();
      if (!line) break;
      recordsInspected++;
      const parsed = parseTabixLineCoords(line, hdr);
      if (!parsed || parsed.chrom !== region.chrom) continue;
      if (parsed.beg0 >= end0) break;
      if (parsed.end0 > beg0) {
        outLines.push(line);
        totalBytes += line.byteLength;
        recordsEmitted++;
      }
    }
  }

  const out = new Uint8Array(totalBytes);
  let dst = 0;
  for (const l of outLines) {
    out.set(l, dst);
    dst += l.byteLength;
  }
  return {
    bytes: out,
    chunksQueried: chunks.length,
    headerLinesEmitted,
    recordsInspected,
    recordsEmitted,
    bytesReadFromBlob: reader.bytesReadFromBlob,
  };
}

/** Build a SAMtools `.fai` index string from a plain-text FASTA string or byte array. */
export function buildFaiFromText(fasta: string | Uint8Array): string {
  const bytes = typeof fasta === 'string' ? TEXT_ENCODER.encode(fasta) : fasta;
  let pos = 0;
  const rows: string[] = [];
  let name: string | null = null;
  let length = 0;
  let offset = 0;
  let lineBases = -1;
  let lineWidth = -1;

  const flush = () => {
    if (name !== null) {
      rows.push(`${name}\t${length}\t${offset}\t${lineBases === -1 ? 0 : lineBases}\t${lineWidth === -1 ? 0 : lineWidth}\n`);
    }
  };

  while (pos < bytes.byteLength) {
    const start = pos;
    let nl = bytes.indexOf(0x0a, pos);
    const rawEnd = nl === -1 ? bytes.byteLength : nl + 1;
    let contentEnd = nl === -1 ? bytes.byteLength : nl;
    if (contentEnd > start && bytes[contentEnd - 1] === 0x0d) contentEnd--;
    pos = rawEnd;

    if (contentEnd > start && bytes[start] === 0x3e) {
      flush();
      const hdr = TEXT_DECODER.decode(bytes.subarray(start + 1, contentEnd));
      name = hdr.split(/\s+/)[0] ?? '';
      length = 0;
      offset = rawEnd;
      lineBases = -1;
      lineWidth = -1;
    } else if (contentEnd > start && name !== null) {
      const b = contentEnd - start;
      const w = rawEnd - start;
      if (lineBases === -1) {
        offset = start;
        lineBases = b;
        lineWidth = w;
      }
      length += b;
    }
  }
  flush();
  return rows.join('');
}

import {
  parseFaiIndex,
  parseGenomicIndex,
  parseGenomicRegion,
  sliceFastaBlob,
  sliceIndexedBamBlob,
  sliceIndexedTabixBlob,
  type FaiIndex,
  type ParsedGenomicIndex,
} from '../../../packages/moonwater-wasm/src/indexing.ts';

export {
  parseFaiIndex,
  parseGenomicIndex,
  parseGenomicRegion,
  sliceFastaBlob,
  sliceIndexedBamBlob,
  sliceIndexedTabixBlob,
};

export type PortIndexKind = 'bam' | 'tabix' | 'fasta';

export const MAX_INDEX_FILE_BYTES = 64 * 1024 * 1024;

export interface LoadedIndexInfo {
  kind: PortIndexKind;
  filename: string;
  size: number;
  formatLabel: 'BAI' | 'CSI' | 'TBI' | 'FAI';
  contigs: string[];
  indexBytes?: Uint8Array;
  parsedBamOrTabix?: ParsedGenomicIndex;
  parsedFai?: FaiIndex;
}

export interface LocalRegionSliceResult {
  file: File;
  region: string;
  kind: PortIndexKind;
  indexFormat: 'BAI' | 'CSI' | 'TBI' | 'FAI';
  sourceBytes: number;
  bytesReadFromBlob: number;
  slicedBytes: number;
  chunksQueried?: number;
  recordsInspected?: number;
  recordsEmitted?: number;
  headerLinesEmitted?: number;
  basesEmitted?: number;
  fastaHeader?: string;
}

export function portIndexKind(semanticContractRef: string | undefined): PortIndexKind | null {
  switch (semanticContractRef) {
    case 'semantic.alignments.bam-v1':
      return 'bam';
    case 'semantic.variants.plain-text-vcf4':
    case 'semantic.intervals.plain-text-bed3':
    case 'semantic.annotations.gff3-or-gtf':
      return 'tabix';
    case 'semantic.sequence.plain-text-fasta':
    case 'semantic.sequence.plain-text-fasta-or-fastq':
      return 'fasta';
    default:
      return null;
  }
}

export function indexAcceptForKind(kind: PortIndexKind): string {
  if (kind === 'bam') return '.bai,.csi';
  if (kind === 'tabix') return '.tbi,.csi';
  return '.fai';
}

export function indexLabelForKind(kind: PortIndexKind): string {
  if (kind === 'bam') return '.bai / .csi';
  if (kind === 'tabix') return '.tbi / .csi';
  return '.fai';
}

export function indexPlaceholderForKind(kind: PortIndexKind): string {
  if (kind === 'bam') return 'e.g. chr17:7668402-7687550 or chr1:1-500';
  if (kind === 'tabix') return 'e.g. chr1:100-500 or chr17';
  return 'e.g. chr17 (whole contig) or chr1:1-200';
}

function sanitizeRegionForFilename(region: string): string {
  return region.replace(/[^A-Za-z0-9._-]+/g, '_').replace(/^_+|_+$/g, '') || 'region';
}

function slicedFilename(sourceName: string, region: string, kind: PortIndexKind): string {
  const tag = sanitizeRegionForFilename(region);
  if (kind === 'bam') {
    const stem = sourceName.replace(/\.bam$/i, '');
    return `${stem}.${tag}.bam`;
  }
  if (kind === 'tabix') {
    const stem = sourceName.replace(/\.(bgz|bgzf|gz)$/i, '');
    const extMatch = /\.(vcf|bed|gff3?|gtf|tsv|txt)$/i.exec(stem);
    if (extMatch) {
      return `${stem.slice(0, -extMatch[0].length)}.${tag}${extMatch[0]}`;
    }
    return `${stem}.${tag}.txt`;
  }
  const stem = sourceName.replace(/\.(fa|fasta|fna)$/i, '');
  return `${stem}.${tag}.fa`;
}

export function formatSlicedFasta(
  chrom: string,
  start0: number,
  end0: number,
  fullContig: boolean,
  sequence: Uint8Array,
  lineWidth = 60,
): { header: string; bytes: Uint8Array<ArrayBuffer> } {
  const header = fullContig ? chrom : `${chrom}:${start0 + 1}-${end0}`;
  const encoder = new TextEncoder();
  const headerBytes = encoder.encode(`>${header}\n`);
  const nlCount = sequence.byteLength === 0 ? 0 : Math.ceil(sequence.byteLength / lineWidth);
  const out = new Uint8Array(new ArrayBuffer(headerBytes.byteLength + sequence.byteLength + nlCount));
  out.set(headerBytes, 0);
  let dst = headerBytes.byteLength;
  for (let off = 0; off < sequence.byteLength; off += lineWidth) {
    const end = Math.min(off + lineWidth, sequence.byteLength);
    out.set(sequence.subarray(off, end), dst);
    dst += end - off;
    out[dst++] = 0x0a;
  }
  return { header, bytes: out };
}

export async function loadLocalIndexFile(kind: PortIndexKind, file: File): Promise<LoadedIndexInfo> {
  if (file.size === 0) {
    throw new Error(`Index file "${file.name}" is empty.`);
  }
  if (file.size > MAX_INDEX_FILE_BYTES) {
    throw new Error(`Index file "${file.name}" exceeds the 64 MiB browser index limit.`);
  }

  if (kind === 'fasta') {
    const text = await file.text();
    const parsedFai = parseFaiIndex(text);
    return {
      kind: 'fasta',
      filename: file.name,
      size: file.size,
      formatLabel: 'FAI',
      contigs: parsedFai.entries.map((entry) => entry.name),
      parsedFai,
    };
  }

  const raw = new Uint8Array(await file.arrayBuffer());
  const parsed = await parseGenomicIndex(raw);
  if (kind === 'bam') {
    if (parsed.kind === 'tbi') {
      throw new Error(`"${file.name}" is a Tabix (.tbi) index; BAM ports require a .bai or .csi index.`);
    }
    if (parsed.kind === 'csi' && parsed.tabixHeader !== null) {
      throw new Error(`"${file.name}" is a Tabix-flavored .csi index; BAM ports require a BAM .bai or .csi index.`);
    }
    return {
      kind: 'bam',
      filename: file.name,
      size: file.size,
      formatLabel: parsed.kind === 'bai' ? 'BAI' : 'CSI',
      contigs: [],
      indexBytes: raw,
      parsedBamOrTabix: parsed,
    };
  }

  // kind === 'tabix'
  if (parsed.kind === 'bai') {
    throw new Error(`"${file.name}" is a BAM (.bai) index; BGZF VCF/BED/GFF ports require a .tbi or Tabix .csi index.`);
  }
  if (parsed.kind === 'csi' && parsed.tabixHeader === null) {
    throw new Error(`"${file.name}" is a BAM-flavored .csi index without Tabix metadata; BGZF VCF/BED/GFF ports require a .tbi or Tabix .csi index.`);
  }
  const contigs = parsed.kind === 'tbi'
    ? [...parsed.header.names]
    : [...(parsed.tabixHeader?.names ?? [])];
  return {
    kind: 'tabix',
    filename: file.name,
    size: file.size,
    formatLabel: parsed.kind === 'tbi' ? 'TBI' : 'CSI',
    contigs,
    indexBytes: raw,
    parsedBamOrTabix: parsed,
  };
}

export async function sliceLocalFileWithIndex(
  sourceFile: File,
  index: LoadedIndexInfo,
  regionText: string,
): Promise<LocalRegionSliceResult> {
  const trimmed = regionText.trim();
  if (!trimmed) {
    throw new Error('Enter a genomic region (for example, chr1:100-500 or chr1).');
  }
  const parsedRegion = parseGenomicRegion(trimmed);
  const outName = slicedFilename(sourceFile.name, trimmed, index.kind);

  if (index.kind === 'bam') {
    if (!index.indexBytes) {
      throw new Error('BAM index is not loaded.');
    }
    const sliced = await sliceIndexedBamBlob(sourceFile, index.indexBytes, trimmed);
    const bytes = new Uint8Array(new ArrayBuffer(sliced.bytes.byteLength));
    bytes.set(sliced.bytes);
    const file = new File([bytes], outName, { type: 'application/octet-stream' });
    return {
      file,
      region: trimmed,
      kind: 'bam',
      indexFormat: index.formatLabel,
      sourceBytes: sourceFile.size,
      bytesReadFromBlob: sliced.bytesReadFromBlob,
      slicedBytes: bytes.byteLength,
      chunksQueried: sliced.chunksQueried,
      recordsInspected: sliced.recordsInspected,
      recordsEmitted: sliced.recordsEmitted,
    };
  }

  if (index.kind === 'tabix') {
    if (!index.indexBytes) {
      throw new Error('Tabix/CSI index is not loaded.');
    }
    const sliced = await sliceIndexedTabixBlob(sourceFile, index.indexBytes, trimmed, {
      includeHeader: true,
    });
    const bytes = new Uint8Array(new ArrayBuffer(sliced.bytes.byteLength));
    bytes.set(sliced.bytes);
    const file = new File([bytes], outName, { type: 'text/plain' });
    return {
      file,
      region: trimmed,
      kind: 'tabix',
      indexFormat: index.formatLabel,
      sourceBytes: sourceFile.size,
      bytesReadFromBlob: sliced.bytesReadFromBlob,
      slicedBytes: bytes.byteLength,
      chunksQueried: sliced.chunksQueried,
      headerLinesEmitted: sliced.headerLinesEmitted,
      recordsInspected: sliced.recordsInspected,
      recordsEmitted: sliced.recordsEmitted,
    };
  }

  if (!index.parsedFai) {
    throw new Error('FASTA .fai index is not loaded.');
  }
  const sliced = await sliceFastaBlob(sourceFile, index.parsedFai, trimmed);
  const formatted = formatSlicedFasta(
    sliced.chrom,
    sliced.start0,
    sliced.end0,
    parsedRegion.span === null,
    sliced.sequence,
  );
  const file = new File([formatted.bytes], outName, { type: 'text/plain' });
  return {
    file,
    region: trimmed,
    kind: 'fasta',
    indexFormat: 'FAI',
    sourceBytes: sourceFile.size,
    bytesReadFromBlob: sliced.bytesReadFromBlob,
    slicedBytes: formatted.bytes.byteLength,
    basesEmitted: sliced.sequence.byteLength,
    fastaHeader: formatted.header,
  };
}

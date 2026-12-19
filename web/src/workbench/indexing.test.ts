import { describe, expect, it } from 'vitest';
import {
  formatSlicedFasta,
  indexAcceptForKind,
  indexLabelForKind,
  loadLocalIndexFile,
  portIndexKind,
  sliceLocalFileWithIndex,
} from './indexing.ts';
import { buildFaiFromText } from '../../../packages/moonwater-wasm/src/indexing.ts';

describe('workbench random-access indexing helpers', () => {
  it('maps input semantic contracts to the expected index kind', () => {
    expect(portIndexKind('semantic.alignments.bam-v1')).toBe('bam');
    expect(portIndexKind('semantic.variants.plain-text-vcf4')).toBe('tabix');
    expect(portIndexKind('semantic.intervals.plain-text-bed3')).toBe('tabix');
    expect(portIndexKind('semantic.annotations.gff3-or-gtf')).toBe('tabix');
    expect(portIndexKind('semantic.sequence.plain-text-fasta')).toBe('fasta');
    expect(portIndexKind('semantic.sequence.plain-text-fasta-or-fastq')).toBe('fasta');
    expect(portIndexKind('semantic.sequence.plain-text-fastq')).toBeNull();
    expect(portIndexKind('semantic.inference.safetensors-v1')).toBeNull();
    expect(indexAcceptForKind('bam')).toBe('.bai,.csi');
    expect(indexAcceptForKind('tabix')).toBe('.tbi,.csi');
    expect(indexAcceptForKind('fasta')).toBe('.fai');
    expect(indexLabelForKind('bam')).toBe('.bai / .csi');
  });

  it('loads a .fai index and slices both whole contigs and sub-regions into valid FASTA Files', async () => {
    const fastaText = '>chr1\nACGTACGTAC\nGGGGTTTTAA\n>chr2\nCCAATTGG\n';
    const faiText = buildFaiFromText(fastaText);
    const fastaFile = new File([fastaText], 'genome.fa', { type: 'text/plain' });
    const faiFile = new File([faiText], 'genome.fa.fai', { type: 'text/plain' });

    const loaded = await loadLocalIndexFile('fasta', faiFile);
    expect(loaded.formatLabel).toBe('FAI');
    expect(loaded.contigs).toEqual(['chr1', 'chr2']);

    // Whole contig keeps bare `>chr2` header so vcf-normalize / bed-nuc match contig names cleanly.
    const whole = await sliceLocalFileWithIndex(fastaFile, loaded, 'chr2');
    expect(whole.fastaHeader).toBe('chr2');
    expect(whole.basesEmitted).toBe(8);
    expect(whole.file.name).toBe('genome.chr2.fa');
    expect(await whole.file.text()).toBe('>chr2\nCCAATTGG\n');
    expect(whole.bytesReadFromBlob).toBeLessThan(fastaFile.size);

    // Sub-region emits `>chr1:9-14` with exact bases crossing the line break.
    const sub = await sliceLocalFileWithIndex(fastaFile, loaded, 'chr1:9-14');
    expect(sub.fastaHeader).toBe('chr1:9-14');
    expect(sub.basesEmitted).toBe(6);
    expect(await sub.file.text()).toBe('>chr1:9-14\nACGGGG\n');
  });

  it('wraps long FASTA slices cleanly at 60 bases per line', () => {
    const seq = new TextEncoder().encode('A'.repeat(65));
    const formatted = formatSlicedFasta('chr17', 0, 65, true, seq, 60);
    const text = new TextDecoder().decode(formatted.bytes);
    expect(text).toBe(`>chr17\n${'A'.repeat(60)}\n${'A'.repeat(5)}\n`);
  });

  it('rejects empty index files and empty region queries fail-closed', async () => {
    const emptyFai = new File([], 'empty.fai');
    await expect(loadLocalIndexFile('fasta', emptyFai)).rejects.toThrow(/empty/i);

    const faiText = buildFaiFromText('>chr1\nACGT\n');
    const loaded = await loadLocalIndexFile('fasta', new File([faiText], 'ok.fai'));
    await expect(
      sliceLocalFileWithIndex(new File(['>chr1\nACGT\n'], 'ok.fa'), loaded, '   '),
    ).rejects.toThrow(/Enter a genomic region/i);
  });
});

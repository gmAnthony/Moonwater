import { describe, expect, it } from 'vitest';
import {
  buildRecipeCliCommand,
  buildToolCliCommand,
  shellQuote,
} from './cli-command-model.ts';

describe('shellQuote', () => {
  it('leaves safe bare tokens unquoted unless forced', () => {
    expect(shellQuote('reads.fq.gz')).toBe('reads.fq.gz');
    expect(shellQuote('moonwater.seq-stats@1.0.0')).toBe('moonwater.seq-stats@1.0.0');
    expect(shellQuote('{}', true)).toBe("'{}'");
  });

  it('escapes spaces, single quotes, and shell metacharacters with POSIX single quotes', () => {
    expect(shellQuote('my reads.fq.gz')).toBe("'my reads.fq.gz'");
    expect(shellQuote("patient's sample.bam")).toBe("'patient'\\''s sample.bam'");
    expect(shellQuote('$(rm -rf /)`id`')).toBe("'$(rm -rf /)`id`'");
    expect(shellQuote('')).toBe("''");
  });
});

describe('buildToolCliCommand', () => {
  it('builds a pinned single-input command with canonical JSON config and receipt', () => {
    const cmd = buildToolCliCommand({
      toolId: 'moonwater.seq-stats',
      version: '1.0.0',
      config: { b: 2, a: "x'y" },
      inputFilename: 'sample reads.fq',
      outputFilename: 'stats.json',
      receiptFilename: 'receipt.json',
    });
    expect(cmd).toBe(
      `moonwater run moonwater.seq-stats@1.0.0 --config '{"a":"x'\\''y","b":2}' --input 'sample reads.fq' --output stats.json --receipt receipt.json`,
    );
  });

  it('includes --decompress gzip for single-input opt-in decompression', () => {
    const cmd = buildToolCliCommand({
      toolId: 'moonwater.seq-qual',
      version: '1.0.0',
      config: { encoding: 'phred33' },
      inputFilename: 'reads.fq.gz',
      decompressGzip: true,
    });
    expect(cmd).toContain('--input reads.fq.gz --decompress gzip');
    expect(cmd).toContain('--output moonwater.seq-qual.out --receipt receipt.json');
  });

  it('emits sorted repeatable --input-port and --decompress-port flags for multi-input tools', () => {
    const cmd = buildToolCliCommand({
      toolId: 'moonwater.fastq-pair-check',
      version: '1.0.0',
      config: { idMatching: 'illumina', mismatchPolicy: 'report' },
      inputPorts: {
        r2: 'lane 1/R2.fq.gz',
        r1: "donor's R1.fq.gz",
      },
      decompressPorts: ['r2', 'r1', 'r1'],
      outputFilename: 'pair-check.json',
    });
    expect(cmd).toBe(
      `moonwater run moonwater.fastq-pair-check@1.0.0 --config '{"idMatching":"illumina","mismatchPolicy":"report"}' --input-port 'r1=donor'\\''s R1.fq.gz' --input-port 'r2=lane 1/R2.fq.gz' --decompress-port r1=gzip --decompress-port r2=gzip --output pair-check.json --receipt receipt.json`,
    );
  });

  it('preserves exact order for repeatable variadic port arrays (e.g. moonwater.bam-cat)', () => {
    const cmd = buildToolCliCommand({
      toolId: 'moonwater.bam-cat',
      version: '0.1.0',
      config: { headerPolicy: 'strict' },
      inputPorts: {
        alignments: ['batch_02.bam', 'batch_01.bam', 'batch 03.bam'],
      },
      outputFilename: 'merged.bam',
    });
    expect(cmd).toBe(
      `moonwater run moonwater.bam-cat@0.1.0 --config '{"headerPolicy":"strict"}' --input-port alignments=batch_02.bam --input-port alignments=batch_01.bam --input-port 'alignments=batch 03.bam' --output merged.bam --receipt receipt.json`,
    );
  });
});

describe('buildRecipeCliCommand', () => {
  it('builds a single-input recipe command with opt-in gzip', () => {
    const cmd = buildRecipeCliCommand({
      recipeId: 'fastq-qc-summary',
      inputFilename: 'my reads.fq.gz',
      decompressGzip: true,
      outputFilename: 'qc.json',
    });
    expect(cmd).toBe(
      `moonwater run-recipe fastq-qc-summary.json --input 'my reads.fq.gz' --decompress gzip --output qc.json --receipt receipt.json`,
    );
  });

  it('builds a multi-port recipe command with quoted special characters and per-port gzip', () => {
    const cmd = buildRecipeCliCommand({
      recipeId: "tumor-normal's-qc",
      inputPorts: {
        sites: 'targets.vcf.gz',
        alignments: 'tumor sample.bam',
      },
      decompressPorts: ['sites'],
    });
    expect(cmd).toBe(
      `moonwater run-recipe 'tumor-normal'\\''s-qc.json' --input-port 'alignments=tumor sample.bam' --input-port sites=targets.vcf.gz --decompress-port sites=gzip --output 'tumor-normal'\\''s-qc.out' --receipt receipt.json`,
    );
  });

  it('builds a variadic input + named output recipe command (ADR-0026)', () => {
    const cmd = buildRecipeCliCommand({
      recipeId: 'moonwater.bam-cat-and-index',
      recipeFilename: 'recipes/bam-cat-and-index.json',
      inputPorts: {
        alignments: ['batch_01.bam', 'batch 02.bam'],
      },
      outputPorts: {
        index: 'merged.bam.bai',
        alignments: 'merged.bam',
      },
      receiptFilename: 'merged.receipt.json',
    });
    expect(cmd).toBe(
      `moonwater run-recipe recipes/bam-cat-and-index.json --input-port alignments=batch_01.bam --input-port 'alignments=batch 02.bam' --output-port alignments=merged.bam --output-port index=merged.bam.bai --receipt merged.receipt.json`,
    );
  });
});

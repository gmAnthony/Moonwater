import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';
import { describe, expect, it } from 'vitest';
import { parseQcBundle } from './qc-report-data.ts';
import { COMPARED, REAL_RECORD_PATH, REAL_SAMPLE, SEQKIT_STATS } from './real-data.ts';

const repoPath = (path: string) => fileURLToPath(new URL(`../../../${path}`, import.meta.url));
const sha = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest('hex');

type HomeDemoRecord = {
  dataset: { reads: number; fastqBytes: number; fastqSha256: string; sampleBytes: number; sampleSha256: string; samplePath: string; url: string; license: string };
  moonwater: { version: string; outputSha256: string; output: unknown };
  seqkit: { version: string; stats: Record<string, string> };
};

const record = JSON.parse(readFileSync(repoPath(REAL_RECORD_PATH), 'utf8')) as HomeDemoRecord;

describe('home demo real-data sample', () => {
  it('constants match the committed record', () => {
    expect(record.dataset.url).toBe(REAL_SAMPLE.sourceUrl);
    expect(record.dataset.license).toMatch(/Public Domain/);
    expect(record.dataset.reads).toBe(REAL_SAMPLE.reads);
    expect(record.dataset.fastqBytes).toBe(REAL_SAMPLE.fastqBytes);
    expect(record.dataset.fastqSha256).toBe(REAL_SAMPLE.fastqSha256);
    expect(record.dataset.sampleBytes).toBe(REAL_SAMPLE.sampleBytes);
    expect(record.dataset.sampleSha256).toBe(REAL_SAMPLE.sampleSha256);
    expect(record.moonwater.version).toBe(REAL_SAMPLE.moonwaterVersion);
    expect(record.moonwater.outputSha256).toBe(REAL_SAMPLE.outputSha256);
    expect(record.seqkit.version).toBe(REAL_SAMPLE.seqkitVersion);
    for (const [key, value] of Object.entries(SEQKIT_STATS)) expect(record.seqkit.stats[key], key).toBe(value);
  });

  it('the served file is the recorded sample and decompresses to the recorded FASTQ', () => {
    const gz = readFileSync(repoPath(record.dataset.samplePath));
    expect(`/${record.dataset.samplePath.replace(/^web\/public\//, '')}`).toBe(REAL_SAMPLE.url);
    expect(sha(gz)).toBe(REAL_SAMPLE.sampleSha256);
    const fastq = gunzipSync(gz);
    expect(fastq.byteLength).toBe(REAL_SAMPLE.fastqBytes);
    expect(sha(fastq)).toBe(REAL_SAMPLE.fastqSha256);
  });

  it('the recorded Moonwater output agrees with seqkit on every compared metric', () => {
    const report = parseQcBundle(JSON.stringify(record.moonwater.output));
    expect(report).toBeDefined();
    for (const metric of COMPARED) expect(metric.ours(report!), metric.label).toBe(SEQKIT_STATS[metric.key]);
  });
});

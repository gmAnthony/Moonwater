import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import {
  SUPPORTED_QC_TOOL_IDS,
  extractQcSummary,
  tryParseJsonObject,
  tryParseStructuredOutput,
} from './qc-summary-model.ts';

type SnapshotExample = {
  id: string;
  subject: { id: string; version: string };
  expected?: { path: string };
};

type SnapshotJson = {
  examples: SnapshotExample[];
};

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATALOG_DIR = path.resolve(__dirname, '../../public/catalog');

function loadRealExpected(toolId: string): { version: string; json: unknown; exampleId: string } {
  const snapshot = JSON.parse(fs.readFileSync(path.join(CATALOG_DIR, 'snapshot.json'), 'utf8')) as SnapshotJson;
  const example = snapshot.examples.find((e) => e.subject.id === toolId && e.expected?.path);
  if (!example?.expected) {
    throw new Error(`No expected fixture found for ${toolId}`);
  }
  const text = fs.readFileSync(path.join(CATALOG_DIR, example.expected.path), 'utf8');
  const parsed = tryParseStructuredOutput(toolId, text);
  if (!parsed) {
    throw new Error(`Failed to parse expected fixture for ${toolId}`);
  }
  return {
    version: example.subject.version,
    json: parsed,
    exampleId: example.id,
  };
}

const FAKE_SHA = 'a'.repeat(64);

describe('extractQcSummary', () => {
  it('supports all 16 contract QC and BYOW summary reducers using real published expected outputs', () => {
    for (const toolId of SUPPORTED_QC_TOOL_IDS) {
      const { version, json } = loadRealExpected(toolId);
      const summary = extractQcSummary({
        toolId,
        toolVersion: version,
        outputJson: json,
        inputFilenames: { input: 'sample.bin' },
        outputSha256: FAKE_SHA,
      });

      expect(summary, `expected summary for ${toolId}`).not.toBeNull();
      expect(summary?.subjectKind).toBe('tool');
      expect(summary?.subjectId).toBe(toolId);
      expect(summary?.subjectVersion).toBe(version);
      expect(summary?.outputSha256).toBe(FAKE_SHA);
      expect(summary?.scientificValidation).toBe('not-provided');
      expect(summary?.sections).toHaveLength(1);
      const section = summary!.sections[0];
      expect(section.metrics.length + section.tables.length).toBeGreaterThan(0);

      // Ensure no invented clinical/biological pass/fail threshold wording is synthesized.
      const serialized = JSON.stringify(summary).toLowerCase();
      expect(serialized).not.toContain('clinical cutoff');
      expect(serialized).not.toContain('threshold passed');
      expect(serialized).not.toContain('threshold failed');
      expect(serialized).not.toContain('recommended range');
      expect(serialized).not.toContain('acceptable quality');
    }
  });

  it('surfaces linear-infer abstention gates and observed feature coverage verbatim', () => {
    const summary = extractQcSummary({
      toolId: 'moonwater.linear-infer',
      toolVersion: '0.1.0',
      outputJson: {
        mode: 'linear',
        activation: 'softmax',
        inputDim: 4,
        outputDim: 2,
        sampleCount: 1,
        modelSha256: 'b'.repeat(64),
        scientificValidation: 'not-provided',
        predictions: [
          {
            sampleId: 'low_cov_sample',
            observedFeatures: 1,
            totalFeatures: 4,
            observedFraction: 0.25,
            abstain: true,
            abstainReasons: ['min_observed_features', 'min_observed_fraction'],
            predictedClass: null,
            predictedIndex: null,
            topProbability: 0.62,
            topMargin: 0.24,
          },
        ],
      },
      outputSha256: FAKE_SHA,
    });
    expect(summary).not.toBeNull();
    expect(summary?.scientificValidation).toBe('not-provided');
    expect(summary?.sections[0].verdict).toEqual({
      label: 'abstention gate',
      value: 'ABSTAIN (1/1: min_observed_features, min_observed_fraction)',
    });
    expect(summary?.sections[0].metrics).toContainEqual({
      label: 'Observed features',
      value: '1 / 4',
    });
  });

  it('preserves contract-reported verdict and synchronization booleans verbatim', () => {
    const pair = loadRealExpected('moonwater.fastq-pair-check');
    const pairSummary = extractQcSummary({
      toolId: 'moonwater.fastq-pair-check',
      toolVersion: pair.version,
      outputJson: pair.json,
      outputSha256: FAKE_SHA,
    });
    expect(pairSummary?.sections[0].verdict).toEqual({
      label: 'synchronized',
      value: 'true',
    });

    const concordance = loadRealExpected('moonwater.allele-concordance');
    const concSummary = extractQcSummary({
      toolId: 'moonwater.allele-concordance',
      toolVersion: concordance.version,
      outputJson: concordance.json,
      outputSha256: FAKE_SHA,
    });
    const rawVerdict = (concordance.json as { verdict: string }).verdict;
    expect(concSummary?.sections[0].verdict).toEqual({
      label: 'verdict',
      value: rawVerdict,
    });
  });

  it('extracts multi-sink fan-out QC recipe JSON bundles', () => {
    const seqStats = loadRealExpected('moonwater.seq-stats');
    const seqQual = loadRealExpected('moonwater.seq-qual');
    const bundle = {
      schemaVersion: '1',
      recipe: { id: 'fastq-qc-fanout', version: '1.0.0' },
      outputs: {
        stats_sink: seqStats.json,
        qual_sink: seqQual.json,
        non_qc_sink: { note: 'ignored' },
      },
    };
    const summary = extractQcSummary({
      recipeId: 'fastq-qc-fanout',
      recipeVersion: '1.0.0',
      recipeSinkTools: {
        stats_sink: { id: 'moonwater.seq-stats', version: seqStats.version },
        qual_sink: { id: 'moonwater.seq-qual', version: seqQual.version },
        non_qc_sink: { id: 'moonwater.seq-filter', version: '1.0.0' },
      },
      outputJson: bundle,
      inputFilenames: { input: 'reads.fq' },
      outputSha256: FAKE_SHA,
    });
    expect(summary).not.toBeNull();
    expect(summary?.subjectKind).toBe('recipe');
    expect(summary?.subjectId).toBe('fastq-qc-fanout');
    expect(summary?.sections.map((s) => s.id)).toEqual(['qual_sink', 'stats_sink']);
    expect(summary?.scientificValidation).toBe('not-provided');
  });

  it('returns null for non-JSON, transform tools, and unknown recipe sinks', () => {
    expect(tryParseJsonObject('>chr1\nACGT\n')).toBeNull();
    expect(tryParseJsonObject('[1,2,3]')).toBeNull();
    expect(tryParseJsonObject('{bad')).toBeNull();

    expect(
      extractQcSummary({
        toolId: 'moonwater.seq-revcomp',
        toolVersion: '1.0.0',
        outputJson: { recordCount: 1 },
        outputSha256: FAKE_SHA,
      }),
    ).toBeNull();

    expect(
      extractQcSummary({
        toolId: 'moonwater.seq-stats',
        toolVersion: '1.0.0',
        outputJson: 'plain text',
        outputSha256: FAKE_SHA,
      }),
    ).toBeNull();

    expect(
      extractQcSummary({
        recipeId: 'transform-only',
        recipeVersion: '1.0.0',
        recipeSinkTools: {
          out: { id: 'moonwater.seq-revcomp', version: '1.0.0' },
        },
        outputJson: { outputs: { out: { recordCount: 1 } } },
        outputSha256: FAKE_SHA,
      }),
    ).toBeNull();
  });
});

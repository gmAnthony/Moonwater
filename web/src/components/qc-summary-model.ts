export type QcMetric = {
  label: string;
  value: string;
};

export type QcTable = {
  title: string;
  columns: string[];
  rows: string[][];
  truncatedNote?: string;
};

export type QcSection = {
  id: string;
  title: string;
  subtitle?: string;
  verdict?: { label: string; value: string };
  metrics: QcMetric[];
  tables: QcTable[];
};

export type QcSummaryModel = {
  subjectKind: 'tool' | 'recipe';
  subjectId: string;
  subjectVersion: string;
  title: string;
  sections: QcSection[];
  inputFilenames: Record<string, string>;
  outputSha256: string;
  scientificValidation: 'not-provided';
};

const MAX_TABLE_ROWS = 15;

export const SUPPORTED_QC_TOOL_IDS = [
  'moonwater.seq-stats',
  'moonwater.seq-qual',
  'moonwater.fastq-pair-check',
  'moonwater.bam-stats',
  'moonwater.bam-depth',
  'moonwater.bam-allele-counts',
  'moonwater.bam-umi-stats',
  'moonwater.vcf-stats',
  'moonwater.vcf-concordance',
  'moonwater.allele-concordance',
  'moonwater.bed-stats',
  'moonwater.gff-stats',
] as const;

export type SupportedQcToolId = (typeof SUPPORTED_QC_TOOL_IDS)[number];

type JsonObject = Record<string, unknown>;

function isPlainObject(value: unknown): value is JsonObject {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

export function tryParseJsonObject(text: string): JsonObject | null {
  const trimmed = text.trim();
  if (!trimmed.startsWith('{')) return null;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    return isPlainObject(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function fmtValue(value: unknown): string {
  if (value === null || value === undefined) return '—';
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) return String(value);
    return Number.isInteger(value) ? value.toLocaleString('en-US') : String(value);
  }
  if (typeof value === 'string') return value;
  return JSON.stringify(value);
}

function pushMetric(metrics: QcMetric[], obj: JsonObject, key: string, label: string) {
  if (!Object.prototype.hasOwnProperty.call(obj, key)) return;
  metrics.push({ label, value: fmtValue(obj[key]) });
}

function cappedTable(
  title: string,
  columns: string[],
  items: unknown,
  rowMapper: (row: JsonObject) => string[],
): QcTable | null {
  if (!Array.isArray(items) || items.length === 0) return null;
  const objs = items.filter(isPlainObject);
  if (objs.length === 0) return null;
  const shown = objs.slice(0, MAX_TABLE_ROWS);
  return {
    title,
    columns,
    rows: shown.map(rowMapper),
    ...(objs.length > MAX_TABLE_ROWS
      ? { truncatedNote: `Showing first ${MAX_TABLE_ROWS} of ${objs.length.toLocaleString('en-US')} rows.` }
      : {}),
  };
}

function extractToolQcSection(
  toolId: string,
  toolVersion: string,
  data: JsonObject,
  sectionId: string,
  titlePrefix?: string,
): QcSection | null {
  const metrics: QcMetric[] = [];
  const tables: QcTable[] = [];
  let verdict: { label: string; value: string } | undefined;
  let title = '';

  switch (toolId) {
    case 'moonwater.seq-stats': {
      title = 'Sequence Summary Statistics';
      pushMetric(metrics, data, 'recordCount', 'Records');
      pushMetric(metrics, data, 'emptyRecordCount', 'Empty records');
      pushMetric(metrics, data, 'totalBases', 'Total bases');
      pushMetric(metrics, data, 'calledBases', 'Called bases');
      pushMetric(metrics, data, 'gcBases', 'GC bases');
      pushMetric(metrics, data, 'minLength', 'Min length');
      pushMetric(metrics, data, 'maxLength', 'Max length');
      pushMetric(metrics, data, 'n50', 'N50');
      pushMetric(metrics, data, 'l50', 'L50');
      if (isPlainObject(data.baseCounts)) {
        const bc = data.baseCounts;
        tables.push({
          title: 'Reported base counts',
          columns: ['Base', 'Count'],
          rows: ['a', 'c', 'g', 't', 'u', 'n', 'other']
            .filter((k) => Object.prototype.hasOwnProperty.call(bc, k))
            .map((k) => [k.toUpperCase(), fmtValue(bc[k])]),
        });
      }
      break;
    }

    case 'moonwater.seq-qual': {
      title = 'FASTQ Quality Statistics';
      pushMetric(metrics, data, 'encoding', 'Encoding');
      pushMetric(metrics, data, 'recordCount', 'Records');
      pushMetric(metrics, data, 'emptyRecordCount', 'Empty records');
      pushMetric(metrics, data, 'totalBases', 'Total bases');
      pushMetric(metrics, data, 'sumQ', 'Sum Q');
      pushMetric(metrics, data, 'minQ', 'Min Q');
      pushMetric(metrics, data, 'medianQ', 'Median Q');
      pushMetric(metrics, data, 'maxQ', 'Max Q');
      pushMetric(metrics, data, 'q20Bases', 'Q>=20 bases');
      pushMetric(metrics, data, 'q30Bases', 'Q>=30 bases');
      const hist = cappedTable(
        'Quality histogram',
        ['Q score', 'Count'],
        data.qHistogram,
        (r) => [fmtValue(r.q), fmtValue(r.count)],
      );
      if (hist) tables.push(hist);
      break;
    }

    case 'moonwater.fastq-pair-check': {
      title = 'FASTQ Pair Synchronization Check';
      if (Object.prototype.hasOwnProperty.call(data, 'synchronized')) {
        verdict = { label: 'synchronized', value: fmtValue(data.synchronized) };
      }
      pushMetric(metrics, data, 'idMatching', 'ID matching');
      pushMetric(metrics, data, 'mismatchPolicy', 'Mismatch policy');
      pushMetric(metrics, data, 'matchedPairs', 'Matched pairs');
      pushMetric(metrics, data, 'mismatchCount', 'Mismatch count');
      pushMetric(metrics, data, 'r1Records', 'R1 records');
      pushMetric(metrics, data, 'r1Bases', 'R1 bases');
      pushMetric(metrics, data, 'r2Records', 'R2 records');
      pushMetric(metrics, data, 'r2Bases', 'R2 bases');
      if (isPlainObject(data.firstMismatch)) {
        const fm = data.firstMismatch;
        tables.push({
          title: 'First reported mismatch',
          columns: ['Record', 'Kind', 'R1 ID', 'R2 ID'],
          rows: [[fmtValue(fm.record), fmtValue(fm.kind), fmtValue(fm.r1Id), fmtValue(fm.r2Id)]],
        });
      }
      break;
    }

    case 'moonwater.bam-stats': {
      title = 'BAM Alignment Summary';
      if (isPlainObject(data.header)) {
        pushMetric(metrics, data.header, 'sortOrder', 'Sort order');
        pushMetric(metrics, data.header, 'referenceCount', 'References');
        pushMetric(metrics, data.header, 'bgzfEofPresent', 'BGZF EOF present');
        pushMetric(metrics, data.header, 'headerTextBytes', 'Header bytes');
      }
      pushMetric(metrics, data, 'unplacedUnmapped', 'Unplaced unmapped');
      if (isPlainObject(data.readLength)) {
        pushMetric(metrics, data.readLength, 'totalBases', 'Read total bases');
        pushMetric(metrics, data.readLength, 'min', 'Min read length');
        pushMetric(metrics, data.readLength, 'max', 'Max read length');
      }
      if (isPlainObject(data.mapq)) {
        pushMetric(metrics, data.mapq, 'mappedCount', 'MAPQ mapped count');
        pushMetric(metrics, data.mapq, 'mapq0Count', 'MAPQ 0 count');
        pushMetric(metrics, data.mapq, 'mapqGe20Count', 'MAPQ >= 20');
        pushMetric(metrics, data.mapq, 'mapqGe30Count', 'MAPQ >= 30');
        pushMetric(metrics, data.mapq, 'mapq255UnavailableCount', 'MAPQ 255 unavailable');
        pushMetric(metrics, data.mapq, 'min', 'Min MAPQ');
        pushMetric(metrics, data.mapq, 'max', 'Max MAPQ');
      }
      if (isPlainObject(data.qcPass) || isPlainObject(data.qcFail)) {
        const pass = isPlainObject(data.qcPass) ? data.qcPass : {};
        const fail = isPlainObject(data.qcFail) ? data.qcFail : {};
        const keys: Array<[string, string]> = [
          ['total', 'Total'],
          ['primary', 'Primary'],
          ['mapped', 'Mapped'],
          ['primaryMapped', 'Primary mapped'],
          ['paired', 'Paired'],
          ['properlyPaired', 'Properly paired'],
          ['duplicates', 'Duplicates'],
          ['primaryDuplicates', 'Primary duplicates'],
          ['secondary', 'Secondary'],
          ['supplementary', 'Supplementary'],
          ['singletons', 'Singletons'],
          ['read1', 'Read 1'],
          ['read2', 'Read 2'],
        ];
        tables.push({
          title: 'Flagstat counts (QC-pass / QC-fail)',
          columns: ['Category', 'qcPass', 'qcFail'],
          rows: keys.map(([k, label]) => [label, fmtValue(pass[k]), fmtValue(fail[k])]),
        });
      }
      if (isPlainObject(data.cigarOps)) {
        const ops = data.cigarOps;
        tables.push({
          title: 'CIGAR operations',
          columns: ['Op', 'Bases'],
          rows: ['M', 'I', 'D', 'N', 'S', 'H', 'P', 'eq', 'X']
            .filter((k) => Object.prototype.hasOwnProperty.call(ops, k))
            .map((k) => [k, fmtValue(ops[k])]),
        });
      }
      const refs = cappedTable(
        'References',
        ['Name', 'Length', 'Mapped', 'Unmapped'],
        data.references,
        (r) => [fmtValue(r.name), fmtValue(r.length), fmtValue(r.mapped), fmtValue(r.unmapped)],
      );
      if (refs) tables.push(refs);
      break;
    }

    case 'moonwater.bam-depth': {
      title = 'BAM Target Depth Summary';
      pushMetric(metrics, data, 'targetCount', 'Targets');
      pushMetric(metrics, data, 'totalTargetBases', 'Total target bases');
      pushMetric(metrics, data, 'totalBaseDepth', 'Total base depth');
      pushMetric(metrics, data, 'meanDepth', 'Mean depth');
      pushMetric(metrics, data, 'bgzfEofPresent', 'BGZF EOF present');
      const thresh = cappedTable(
        'Contract-reported depth thresholds',
        ['Depth', 'Bases at least', 'Fraction at least'],
        data.thresholds,
        (r) => [fmtValue(r.depth), fmtValue(r.basesAtLeast), fmtValue(r.fractionAtLeast)],
      );
      if (thresh) tables.push(thresh);
      const targets = cappedTable(
        'Target intervals',
        ['Target', 'Region', 'Length', 'Min', 'Mean', 'Max'],
        data.targets,
        (r) => [
          fmtValue(r.name),
          `${fmtValue(r.chrom)}:${fmtValue(r.start)}-${fmtValue(r.end)}`,
          fmtValue(r.length),
          fmtValue(r.minDepth),
          fmtValue(r.meanDepth),
          fmtValue(r.maxDepth),
        ],
      );
      if (targets) tables.push(targets);
      break;
    }

    case 'moonwater.bam-allele-counts': {
      title = 'BAM Allele Counts Summary';
      pushMetric(metrics, data, 'siteCount', 'Sites');
      pushMetric(metrics, data, 'coveredSiteCount', 'Covered sites');
      pushMetric(metrics, data, 'skippedNonSnpCount', 'Skipped non-SNP');
      pushMetric(metrics, data, 'totalEvaluatedDepth', 'Total evaluated depth');
      pushMetric(metrics, data, 'bgzfEofPresent', 'BGZF EOF present');
      const sites = cappedTable(
        'Site allele counts',
        ['Site', 'Ref/Alt', 'Depth', 'Ref', 'Alt', 'Other', 'Alt frac', 'MAF'],
        data.sites,
        (r) => [
          `${fmtValue(r.chrom)}:${fmtValue(r.pos)}`,
          `${fmtValue(r.ref)}/${fmtValue(r.alt)}`,
          fmtValue(r.depth),
          fmtValue(r.refCount),
          fmtValue(r.altCount),
          fmtValue(r.otherCount),
          fmtValue(r.altFraction),
          fmtValue(r.maf),
        ],
      );
      if (sites) tables.push(sites);
      break;
    }

    case 'moonwater.bam-umi-stats': {
      title = 'BAM UMI Family Statistics';
      pushMetric(metrics, data, 'totalRecords', 'Total records');
      pushMetric(metrics, data, 'eligibleRecords', 'Eligible records');
      pushMetric(metrics, data, 'skippedRecords', 'Skipped records');
      pushMetric(metrics, data, 'taggedRecords', 'Tagged records');
      pushMetric(metrics, data, 'untaggedRecords', 'Untagged records');
      pushMetric(metrics, data, 'taggedRate', 'Tagged rate');
      pushMetric(metrics, data, 'distinctFamilies', 'Distinct families');
      pushMetric(metrics, data, 'singletonFamilies', 'Singleton families');
      pushMetric(metrics, data, 'multiReadFamilies', 'Multi-read families');
      pushMetric(metrics, data, 'duplexFamilies', 'Duplex families');
      pushMetric(metrics, data, 'duplicationRate', 'Duplication rate');
      pushMetric(metrics, data, 'singletonRate', 'Singleton rate');
      pushMetric(metrics, data, 'minFamilySize', 'Min family size');
      pushMetric(metrics, data, 'medianFamilySize', 'Median family size');
      pushMetric(metrics, data, 'meanFamilySize', 'Mean family size');
      pushMetric(metrics, data, 'maxFamilySize', 'Max family size');
      pushMetric(metrics, data, 'bgzfEofPresent', 'BGZF EOF present');
      const hist = cappedTable(
        'Family size histogram',
        ['Family size', 'Families', 'Reads'],
        data.familySizeHistogram,
        (r) => [fmtValue(r.familySize), fmtValue(r.familyCount), fmtValue(r.readCount)],
      );
      if (hist) tables.push(hist);
      break;
    }

    case 'moonwater.vcf-stats': {
      title = 'VCF Variant Statistics';
      pushMetric(metrics, data, 'recordCount', 'Records');
      pushMetric(metrics, data, 'passCount', 'PASS filter count');
      pushMetric(metrics, data, 'sampleCount', 'Samples');
      pushMetric(metrics, data, 'chromCount', 'Contigs');
      pushMetric(metrics, data, 'snpCount', 'SNPs');
      pushMetric(metrics, data, 'indelCount', 'Indels');
      pushMetric(metrics, data, 'mnpCount', 'MNPs');
      pushMetric(metrics, data, 'multiallelicCount', 'Multiallelic');
      pushMetric(metrics, data, 'otherCount', 'Other');
      pushMetric(metrics, data, 'tsCount', 'Transitions (Ts)');
      pushMetric(metrics, data, 'tvCount', 'Transversions (Tv)');
      const chroms = cappedTable(
        'Per-contig summary',
        ['Contig', 'Records', 'PASS', 'SNP', 'Indel', 'Ts', 'Tv'],
        data.chromosomes,
        (r) => [
          fmtValue(r.chrom),
          fmtValue(r.recordCount),
          fmtValue(r.passCount),
          fmtValue(r.snpCount),
          fmtValue(r.indelCount),
          fmtValue(r.tsCount),
          fmtValue(r.tvCount),
        ],
      );
      if (chroms) tables.push(chroms);
      break;
    }

    case 'moonwater.vcf-concordance': {
      title = 'VCF Concordance Summary';
      pushMetric(metrics, data, 'matchMode', 'Match mode');
      pushMetric(metrics, data, 'queryCount', 'Query records');
      pushMetric(metrics, data, 'truthCount', 'Truth records');
      pushMetric(metrics, data, 'truePositives', 'True positives');
      pushMetric(metrics, data, 'falsePositives', 'False positives');
      pushMetric(metrics, data, 'falseNegatives', 'False negatives');
      pushMetric(metrics, data, 'precision', 'Precision');
      pushMetric(metrics, data, 'recall', 'Recall');
      pushMetric(metrics, data, 'f1', 'F1');
      if (isPlainObject(data.genotypeStats)) {
        const gs = data.genotypeStats;
        tables.push({
          title: 'Genotype comparison',
          columns: ['Compared', 'Concordant', 'Discordant', 'Missing', 'Concordance rate'],
          rows: [[
            fmtValue(gs.compared),
            fmtValue(gs.concordant),
            fmtValue(gs.discordant),
            fmtValue(gs.missing),
            fmtValue(gs.concordanceRate),
          ]],
        });
      }
      const byChrom = cappedTable(
        'Per-contig concordance',
        ['Contig', 'TP', 'FP', 'FN'],
        data.byChrom,
        (r) => [
          fmtValue(r.chrom),
          fmtValue(r.truePositives),
          fmtValue(r.falsePositives),
          fmtValue(r.falseNegatives),
        ],
      );
      if (byChrom) tables.push(byChrom);
      break;
    }

    case 'moonwater.allele-concordance': {
      title = 'Allele Concordance Summary';
      if (Object.prototype.hasOwnProperty.call(data, 'verdict')) {
        verdict = { label: 'verdict', value: fmtValue(data.verdict) };
      }
      pushMetric(metrics, data, 'sampleASiteCount', 'Sample A sites');
      pushMetric(metrics, data, 'sampleBSiteCount', 'Sample B sites');
      pushMetric(metrics, data, 'sharedSites', 'Shared sites');
      pushMetric(metrics, data, 'depthPassingSites', 'Depth-passing sites');
      pushMetric(metrics, data, 'lowDepthSites', 'Low-depth sites');
      pushMetric(metrics, data, 'informativeSites', 'Informative sites');
      pushMetric(metrics, data, 'ambiguousAfSites', 'Ambiguous AF sites');
      pushMetric(metrics, data, 'exactMatchSites', 'Exact match sites');
      pushMetric(metrics, data, 'exactConcordance', 'Exact concordance');
      pushMetric(metrics, data, 'lohCompatibleSites', 'LOH-compatible sites');
      pushMetric(metrics, data, 'lohAwareConcordance', 'LOH-aware concordance');
      pushMetric(metrics, data, 'oppositeHomSites', 'Opposite-hom sites');
      pushMetric(metrics, data, 'oppositeHomRate', 'Opposite-hom rate');
      pushMetric(metrics, data, 'meanAbsAfDiff', 'Mean |AF diff|');
      break;
    }

    case 'moonwater.bed-stats': {
      title = 'BED Interval Statistics';
      pushMetric(metrics, data, 'intervalCount', 'Intervals');
      pushMetric(metrics, data, 'chromCount', 'Contigs');
      pushMetric(metrics, data, 'totalBases', 'Total bases');
      pushMetric(metrics, data, 'mergedIntervalCount', 'Merged intervals');
      pushMetric(metrics, data, 'mergedBases', 'Merged bases');
      pushMetric(metrics, data, 'minLength', 'Min length');
      pushMetric(metrics, data, 'medianLength', 'Median length');
      pushMetric(metrics, data, 'maxLength', 'Max length');
      const chroms = cappedTable(
        'Per-contig intervals',
        ['Contig', 'Intervals', 'Total bases', 'Merged', 'Merged bases'],
        data.chromosomes,
        (r) => [
          fmtValue(r.chrom),
          fmtValue(r.intervalCount),
          fmtValue(r.totalBases),
          fmtValue(r.mergedIntervalCount),
          fmtValue(r.mergedBases),
        ],
      );
      if (chroms) tables.push(chroms);
      break;
    }

    case 'moonwater.gff-stats': {
      title = 'GFF/GTF Annotation Statistics';
      pushMetric(metrics, data, 'recordCount', 'Records');
      pushMetric(metrics, data, 'seqidCount', 'Seqids');
      pushMetric(metrics, data, 'totalSpanBases', 'Total span bases');
      pushMetric(metrics, data, 'minLength', 'Min length');
      pushMetric(metrics, data, 'medianLength', 'Median length');
      pushMetric(metrics, data, 'maxLength', 'Max length');
      if (isPlainObject(data.strandCounts)) {
        const sc = data.strandCounts;
        tables.push({
          title: 'Strand counts',
          columns: ['Plus (+)', 'Minus (-)', 'Unstranded (.)', 'Unknown (?)'],
          rows: [[fmtValue(sc.plus), fmtValue(sc.minus), fmtValue(sc.unstranded), fmtValue(sc.unknown)]],
        });
      }
      const types = cappedTable(
        'Feature types',
        ['Feature type', 'Count'],
        data.featureTypeCounts,
        (r) => [fmtValue(r.featureType), fmtValue(r.count)],
      );
      if (types) tables.push(types);
      const seqids = cappedTable(
        'Per-seqid summary',
        ['Seqid', 'Records', 'Total span bases'],
        data.seqids,
        (r) => [fmtValue(r.seqid), fmtValue(r.recordCount), fmtValue(r.totalSpanBases)],
      );
      if (seqids) tables.push(seqids);
      break;
    }

    default:
      return null;
  }

  if (metrics.length === 0 && tables.length === 0 && !verdict) {
    return null;
  }

  return {
    id: sectionId,
    title: titlePrefix ? `${titlePrefix}: ${title}` : title,
    subtitle: `${toolId}@${toolVersion}`,
    verdict,
    metrics,
    tables,
  };
}

export type ExtractQcSummaryParams = {
  toolId?: string;
  toolVersion?: string;
  recipeId?: string;
  recipeVersion?: string;
  recipeSinkTools?: Record<string, { id: string; version: string }>;
  outputJson: unknown;
  inputFilenames?: Record<string, string>;
  outputSha256: string;
};

/**
 * Extract strictly contract-reported QC fields from supported JSON reducer outputs
 * or multi-sink recipe JSON bundles. Never invents clinical/biological thresholds.
 * Returns null for non-JSON, non-QC, or unrecognized outputs.
 */
export function extractQcSummary(params: ExtractQcSummaryParams): QcSummaryModel | null {
  if (!isPlainObject(params.outputJson)) return null;
  const inputFilenames = params.inputFilenames ?? {};

  // Multi-sink fan-out recipe bundle (`{"outputs":{...},"recipe":{"id","version"},"schemaVersion":"1"}`).
  if (
    params.recipeId
    && params.recipeVersion
    && isPlainObject(params.outputJson.outputs)
    && params.recipeSinkTools
  ) {
    const sections: QcSection[] = [];
    const sinkEntries = Object.entries(params.outputJson.outputs).sort(([a], [b]) => a.localeCompare(b));
    for (const [stepId, sinkVal] of sinkEntries) {
      const sinkTool = params.recipeSinkTools[stepId];
      if (!sinkTool || !isPlainObject(sinkVal)) continue;
      const section = extractToolQcSection(sinkTool.id, sinkTool.version, sinkVal, stepId, stepId);
      if (section) sections.push(section);
    }
    if (sections.length === 0) return null;
    return {
      subjectKind: 'recipe',
      subjectId: params.recipeId,
      subjectVersion: params.recipeVersion,
      title: `Local QC Summary — ${params.recipeId}@${params.recipeVersion}`,
      sections,
      inputFilenames,
      outputSha256: params.outputSha256,
      scientificValidation: 'not-provided',
    };
  }

  // Single-tool or single-sink recipe QC JSON output.
  if (params.toolId && params.toolVersion) {
    const section = extractToolQcSection(
      params.toolId,
      params.toolVersion,
      params.outputJson,
      params.toolId,
    );
    if (!section) return null;
    const isRecipe = Boolean(params.recipeId && params.recipeVersion);
    const subjectId = isRecipe ? params.recipeId! : params.toolId;
    const subjectVersion = isRecipe ? params.recipeVersion! : params.toolVersion;
    return {
      subjectKind: isRecipe ? 'recipe' : 'tool',
      subjectId,
      subjectVersion,
      title: section.title,
      sections: [section],
      inputFilenames,
      outputSha256: params.outputSha256,
      scientificValidation: 'not-provided',
    };
  }

  return null;
}

import type { Port, ToolVersion } from '../catalog/types.ts';
import { CUSTOM_WASM_BYTES_SEMANTIC, CUSTOM_WASM_JSON_SEMANTIC } from './byoWasm.ts';
import type { FormatId } from './types.ts';

export type FormatDescriptor = {
  id: FormatId;
  label: string;
  shortLabel: string;
  sampleFilename: string;
  semanticContracts: readonly string[];
};

export const FORMAT_DESCRIPTORS: readonly FormatDescriptor[] = [
  {
    id: 'fasta',
    label: 'FASTA (plain-text)',
    shortLabel: 'FASTA',
    sampleFilename: 'sequences.fasta',
    semanticContracts: [
      'semantic.sequence.plain-text-fasta',
      'semantic.sequence.plain-text-fasta-or-fastq',
    ],
  },
  {
    id: 'fastq',
    label: 'FASTQ (plain-text)',
    shortLabel: 'FASTQ',
    sampleFilename: 'reads.fastq',
    semanticContracts: [
      'semantic.sequence.plain-text-fastq',
      'semantic.sequence.plain-text-fasta-or-fastq',
    ],
  },
  {
    id: 'bam',
    label: 'BAM alignments (BGZF/gzip)',
    shortLabel: 'BAM',
    sampleFilename: 'alignments.bam',
    semanticContracts: ['semantic.alignments.bam-v1'],
  },
  {
    id: 'bed3',
    label: 'BED3+ intervals',
    shortLabel: 'BED3+',
    sampleFilename: 'regions.bed',
    semanticContracts: ['semantic.intervals.plain-text-bed3'],
  },
  {
    id: 'vcf4',
    label: 'VCF 4.x variants',
    shortLabel: 'VCF4',
    sampleFilename: 'variants.vcf',
    semanticContracts: ['semantic.variants.plain-text-vcf4'],
  },
  {
    id: 'gff3-gtf',
    label: 'GFF3 / GTF annotations',
    shortLabel: 'GFF3/GTF',
    sampleFilename: 'annotations.gff3',
    semanticContracts: ['semantic.annotations.gff3-or-gtf'],
  },
  {
    id: 'chrom-sizes',
    label: 'Chromosome sizes (TSV)',
    shortLabel: 'chrom.sizes',
    sampleFilename: 'genome.chrom.sizes',
    semanticContracts: ['semantic.genomics.chrom-sizes'],
  },
  {
    id: 'chrom-alias-map',
    label: 'Contig alias map (2-col TSV)',
    shortLabel: 'Alias Map',
    sampleFilename: 'aliases.tsv',
    semanticContracts: ['semantic.genomics.chrom-alias-map-v1'],
  },
  {
    id: 'gzip',
    label: 'Gzip / BGZF stream',
    shortLabel: 'GZIP',
    sampleFilename: 'input.gz',
    semanticContracts: ['semantic.io.gzip-stream'],
  },
  {
    id: 'genomics-text',
    label: 'Plain-text genomics record',
    shortLabel: 'Genomics text',
    sampleFilename: 'records.txt',
    semanticContracts: [
      'semantic.privacy.plain-text-genomics-record',
      'semantic.genomics.plain-text-record-v1',
    ],
  },
  {
    id: 'raw-bytes',
    label: 'Raw bytes',
    shortLabel: 'Raw bytes',
    sampleFilename: 'input.bin',
    semanticContracts: ['semantic.sequence.raw-bytes', 'semantic.io.raw-bytes'],
  },
] as const;

const DESCRIPTOR_BY_ID = new Map<FormatId, FormatDescriptor>(
  FORMAT_DESCRIPTORS.map((descriptor) => [descriptor.id, descriptor]),
);

export function formatDescriptor(id: FormatId): FormatDescriptor {
  return DESCRIPTOR_BY_ID.get(id) ?? FORMAT_DESCRIPTORS[FORMAT_DESCRIPTORS.length - 1];
}

export function formatShortLabel(id: FormatId): string {
  return formatDescriptor(id).shortLabel;
}

/**
 * Approved Decision 4A: resolve `moonwater.chrom-rename`'s generic
 * `semantic.genomics.plain-text-record-v1` port contract to the concrete
 * semantic contract selected by `stepConfig.format`.
 */
export function effectiveSemanticContract(
  port: Port,
  stepConfig?: Record<string, unknown>,
): string {
  if (port.semanticContractRef === 'semantic.genomics.plain-text-record-v1') {
    const cfgFormat = typeof stepConfig?.format === 'string' ? stepConfig.format : undefined;
    if (cfgFormat === 'bed') return 'semantic.intervals.plain-text-bed3';
    if (cfgFormat === 'vcf') return 'semantic.variants.plain-text-vcf4';
    if (cfgFormat === 'gff') return 'semantic.annotations.gff3-or-gtf';
    if (cfgFormat === 'chrom_sizes') return 'semantic.genomics.chrom-sizes';
  }
  if (
    port.semanticContractRef === 'semantic.inference.feature-table-v1'
    && stepConfig?.format === 'bed_values'
  ) {
    return 'semantic.intervals.plain-text-bed3';
  }
  return port.semanticContractRef;
}

/**
 * Derive a concise human-readable badge label for any catalog tool port.
 */
export function portFormatBadge(port: Port, stepConfig?: Record<string, unknown>): string {
  if (port.type.id !== 'bytes') {
    return 'JSON';
  }
  const semantic = effectiveSemanticContract(port, stepConfig);
  switch (semantic) {
    case 'semantic.sequence.plain-text-fasta-or-fastq': {
      const cfgFormat = typeof stepConfig?.format === 'string' ? stepConfig.format : undefined;
      if (cfgFormat === 'fasta') return 'FASTA';
      if (cfgFormat === 'fastq') return 'FASTQ';
      return 'FASTA/Q';
    }
    case 'semantic.sequence.plain-text-fasta':
      return 'FASTA';
    case 'semantic.sequence.plain-text-fastq':
      return 'FASTQ';
    case 'semantic.sequence.raw-bytes':
      return 'Raw seq';
    case 'semantic.alignments.bam-v1':
      return 'BAM';
    case 'semantic.intervals.plain-text-bed3':
      return 'BED3+';
    case 'semantic.genomics.chrom-sizes':
      return 'chrom.sizes';
    case 'semantic.genomics.chrom-alias-map-v1':
      return 'Alias Map';
    case 'semantic.variants.plain-text-vcf4':
      return 'VCF4';
    case 'semantic.variants.bcf-v1':
      return 'BCF2';
    case 'semantic.annotations.gff3-or-gtf':
      return 'GFF3/GTF';
    case 'semantic.inference.safetensors-v1':
      return 'safetensors';
    case 'semantic.inference.feature-table-v1':
      return 'TSV';
    case 'semantic.io.gzip-stream':
      return 'GZIP';
    case 'semantic.io.raw-bytes':
      return 'Raw bytes';
    case CUSTOM_WASM_BYTES_SEMANTIC:
      return 'BYO bytes';
    case CUSTOM_WASM_JSON_SEMANTIC:
      return 'JSON';
    case 'semantic.privacy.plain-text-genomics-record':
    case 'semantic.genomics.plain-text-record-v1':
      return 'Genomics text';
    default:
      return semantic.split('.').pop() ?? port.type.id;
  }
}

/**
 * Infer default external Input Port format tags from a target step input port
 * and its resolved config.
 */
export function inferFormatsForPort(port: Port, stepConfig?: Record<string, unknown>): FormatId[] {
  const semantic = effectiveSemanticContract(port, stepConfig);
  switch (semantic) {
    case 'semantic.sequence.plain-text-fasta-or-fastq': {
      const cfgFormat = typeof stepConfig?.format === 'string' ? stepConfig.format : undefined;
      if (cfgFormat === 'fasta') return ['fasta'];
      if (cfgFormat === 'fastq') return ['fastq'];
      return ['fasta', 'fastq'];
    }
    case 'semantic.sequence.plain-text-fasta':
      return ['fasta'];
    case 'semantic.sequence.plain-text-fastq':
      return ['fastq'];
    case 'semantic.alignments.bam-v1':
      return ['bam'];
    case 'semantic.intervals.plain-text-bed3':
      return ['bed3'];
    case 'semantic.variants.plain-text-vcf4':
      return ['vcf4'];
    case 'semantic.annotations.gff3-or-gtf':
      return ['gff3-gtf'];
    case 'semantic.genomics.chrom-sizes':
      return ['chrom-sizes'];
    case 'semantic.genomics.chrom-alias-map-v1':
      return ['chrom-alias-map'];
    case 'semantic.io.gzip-stream':
      return ['gzip'];
    case 'semantic.privacy.plain-text-genomics-record':
      return ['genomics-text'];
    case 'semantic.genomics.plain-text-record-v1':
      return ['bed3', 'vcf4', 'gff3-gtf', 'chrom-sizes'];
    case 'semantic.sequence.raw-bytes':
    case 'semantic.io.raw-bytes':
    case CUSTOM_WASM_BYTES_SEMANTIC:
    default:
      return ['raw-bytes'];
  }
}

/**
 * Accepted format tags for a target step input port, accounting for explicit
 * config format pinning (e.g. `seq-filter` pinned to `format: "fastq"`, or
 * `chrom-rename` resolved by `config.format` under Decision 4A).
 */
export function acceptedFormatsForPort(port: Port, stepConfig?: Record<string, unknown>): FormatId[] {
  const semantic = effectiveSemanticContract(port, stepConfig);
  switch (semantic) {
    case 'semantic.sequence.plain-text-fasta-or-fastq': {
      const cfgFormat = typeof stepConfig?.format === 'string' ? stepConfig.format : undefined;
      if (cfgFormat === 'fasta') return ['fasta'];
      if (cfgFormat === 'fastq') return ['fastq'];
      return ['fasta', 'fastq'];
    }
    case 'semantic.sequence.plain-text-fasta':
      return ['fasta'];
    case 'semantic.sequence.plain-text-fastq':
      return ['fastq'];
    case 'semantic.alignments.bam-v1':
      return ['bam'];
    case 'semantic.intervals.plain-text-bed3':
      return ['bed3'];
    case 'semantic.variants.plain-text-vcf4':
      return ['vcf4'];
    case 'semantic.annotations.gff3-or-gtf':
      return ['gff3-gtf'];
    case 'semantic.genomics.chrom-sizes':
      return ['chrom-sizes'];
    case 'semantic.genomics.chrom-alias-map-v1':
      return ['chrom-alias-map'];
    case 'semantic.io.gzip-stream':
      return ['gzip'];
    case 'semantic.privacy.plain-text-genomics-record':
      return ['genomics-text', 'fasta', 'fastq', 'bed3', 'vcf4', 'gff3-gtf'];
    case 'semantic.genomics.plain-text-record-v1':
      return ['bed3', 'vcf4', 'gff3-gtf', 'chrom-sizes'];
    case 'semantic.sequence.raw-bytes':
    case 'semantic.io.raw-bytes':
    case CUSTOM_WASM_BYTES_SEMANTIC:
      return [
        'raw-bytes',
        'fasta',
        'fastq',
        'bam',
        'bed3',
        'vcf4',
        'gff3-gtf',
        'chrom-sizes',
        'chrom-alias-map',
        'gzip',
        'genomics-text',
      ];
    default:
      return ['raw-bytes'];
  }
}

export type CompatibilityCheck = {
  compatible: boolean;
  reason: string;
  note?: string;
};

/**
 * Validate compatibility between an external Input Port node's declared formats
 * and a downstream step's input port contract + resolved config.
 */
export function checkInputToStepPortCompatibility(
  inputName: string,
  inputFormats: readonly FormatId[],
  targetStepId: string,
  targetPort: Port,
  targetConfig: Record<string, unknown>,
): CompatibilityCheck {
  if (inputFormats.length === 0) {
    return {
      compatible: false,
      reason: `Input port "${inputName}" declares no data formats; select at least one format compatible with ${targetStepId}.${targetPort.name} (${portFormatBadge(targetPort, targetConfig)}).`,
    };
  }

  const effectiveTargetSem = effectiveSemanticContract(targetPort, targetConfig);
  const accepted = acceptedFormatsForPort(targetPort, targetConfig);
  const acceptedSet = new Set<FormatId>(accepted);

  // Every declared input format must be accepted by the target step port so the
  // input declaration does not promise unsupported formats to the step.
  const unsupported = inputFormats.filter((fmt) => !acceptedSet.has(fmt));
  if (unsupported.length === 0) {
    const label = inputFormats.map(formatShortLabel).join(' / ');
    return {
      compatible: true,
      reason: `Input "${inputName}" (${label}) satisfies ${targetStepId}.${targetPort.name} (${effectiveTargetSem}).`,
      note:
        targetPort.semanticContractRef === CUSTOM_WASM_BYTES_SEMANTIC
          ? 'User-supplied WASM step accepts generic bytes@1 (unverified by Moonwater catalog).'
          : targetPort.semanticContractRef === 'semantic.privacy.plain-text-genomics-record'
            ? 'Format-preserving privacy transform: accepts plain-text FASTA, FASTQ, BED, VCF, or GFF.'
            : targetPort.semanticContractRef === 'semantic.genomics.plain-text-record-v1'
              ? `Format-resolved contig rename port (${effectiveTargetSem}) via format="${String(targetConfig.format ?? 'unset')}".`
              : undefined,
    };
  }

  const suppliedLabels = inputFormats.map(formatShortLabel).join(', ');
  const acceptedLabels = accepted.slice(0, 4).map(formatShortLabel).join(' / ');
  return {
    compatible: false,
    reason: `Format mismatch: input "${inputName}" supplies ${suppliedLabels}, but ${targetStepId}.${targetPort.name} expects ${acceptedLabels} (${effectiveTargetSem}).`,
  };
}

/**
 * Validate structural & semantic-contract compatibility between two step ports.
 * Mirrors `web/src/catalog/validate.ts`, `web/src/workbench/recipeRunner.ts`,
 * and `crates/cli/src/registry.rs` (`port_contracts_compatible`).
 */
export function checkStepToStepPortCompatibility(
  fromStepId: string,
  fromTool: ToolVersion,
  fromPort: Port,
  fromConfig: Record<string, unknown>,
  toStepId: string,
  toTool: ToolVersion,
  toPort: Port,
  toConfig: Record<string, unknown>,
): CompatibilityCheck {
  if (fromPort.type.id !== toPort.type.id || fromPort.type.version !== toPort.type.version) {
    return {
      compatible: false,
      reason: `Type mismatch: ${fromStepId}.${fromPort.name} emits ${fromPort.type.id}@${fromPort.type.version}, but ${toStepId}.${toPort.name} expects ${toPort.type.id}@${toPort.type.version}.`,
    };
  }

  const fromSemantic = effectiveSemanticContract(fromPort, fromConfig);
  const toSemantic = effectiveSemanticContract(toPort, toConfig);
  const dynamicResolved =
    fromSemantic !== fromPort.semanticContractRef || toSemantic !== toPort.semanticContractRef;

  if (fromSemantic === toSemantic) {
    const note =
      fromSemantic === CUSTOM_WASM_BYTES_SEMANTIC || fromSemantic === CUSTOM_WASM_JSON_SEMANTIC
        ? 'Both ends are user-supplied WASM steps (unverified by Moonwater catalog).'
        : fromTool.ref.id === 'moonwater.redact'
          ? 'Format-preserving redaction step preserves record structure while stripping identifiers.'
          : dynamicResolved
            ? `Format-resolved semantic port typing (${fromSemantic}) via chrom-rename config.format.`
            : undefined;
    return {
      compatible: true,
      reason: `${fromStepId}.${fromPort.name} → ${toStepId}.${toPort.name} share ${fromPort.type.id}@${fromPort.type.version} (${fromSemantic}).`,
      note,
    };
  }

  // User-supplied BYO-WASM bytes@1 ports accept/emit generic bytes@1 so scientists
  // can wire local custom steps alongside catalog tools while keeping provenance honest.
  if (
    fromPort.type.id === 'bytes'
    && fromPort.type.version === '1'
    && (toSemantic === CUSTOM_WASM_BYTES_SEMANTIC || fromSemantic === CUSTOM_WASM_BYTES_SEMANTIC)
  ) {
    return {
      compatible: true,
      reason: `${fromStepId}.${fromPort.name} (${fromSemantic}) connects to ${toStepId}.${toPort.name} (${toSemantic}) via generic bytes@1.`,
      note: 'Edge crosses a user-supplied WASM boundary (unverified by the Moonwater catalog).',
    };
  }

  if (
    fromPort.type.id === 'bytes'
    && fromPort.type.version === '1'
    && toSemantic === 'semantic.io.raw-bytes'
  ) {
    return {
      compatible: true,
      reason: `${fromStepId}.${fromPort.name} emits bytes@1 (${fromSemantic}), which upcasts cleanly to ${toStepId}.${toPort.name} (semantic.io.raw-bytes).`,
      note: 'Any bytes@1 stream can be passed into a raw-bytes boundary adapter (e.g. bgzf-compress).',
    };
  }

  // ADR-0009 config-refined specialization:
  // `semantic.sequence.plain-text-fasta-or-fastq` with `format: "fastq"` -> `semantic.sequence.plain-text-fastq`.
  if (
    fromSemantic === 'semantic.sequence.plain-text-fasta-or-fastq'
    && toSemantic === 'semantic.sequence.plain-text-fastq'
  ) {
    if (fromConfig.format === 'fastq') {
      return {
        compatible: true,
        reason: `${fromStepId}.${fromPort.name} is pinned to format="fastq", refining plain-text-fasta-or-fastq to plain-text-fastq for ${toStepId}.${toPort.name} (ADR-0009).`,
        note: 'Config-refined FASTQ specialization (ADR-0009).',
      };
    }
    return {
      compatible: false,
      reason: `Format mismatch: ${fromStepId}.${fromPort.name} is configured with format="${String(fromConfig.format ?? 'unset')}", but ${toStepId}.${toPort.name} (${toTool.name}) requires FASTQ (semantic.sequence.plain-text-fastq). Set ${fromStepId} config.format to "fastq".`,
    };
  }

  // Explicit guidance for `moonwater.gzip-decompress` raw-bytes boundary.
  if (fromTool.ref.id === 'moonwater.gzip-decompress') {
    return {
      compatible: false,
      reason: `Semantic contract mismatch: ${fromStepId}.${fromPort.name} emits untyped decompressed bytes (${fromSemantic}), whereas ${toStepId}.${toPort.name} requires ${toSemantic}. For single-input recipes, use the opt-in gzip/BGZF decompression boundary (--decompress gzip) instead of wiring gzip-decompress directly into a typed parser.`,
      note: 'gzip-decompress emits untyped raw bytes; use --decompress gzip for single-input recipes.',
    };
  }

  const fromLabel = portFormatBadge(fromPort, fromConfig);
  const toLabel = portFormatBadge(toPort, toConfig);
  return {
    compatible: false,
    reason: `Format mismatch: ${fromStepId}.${fromPort.name} emits ${fromLabel} (${fromSemantic}), but ${toStepId}.${toPort.name} (${toTool.name}) expects ${toLabel} (${toSemantic}).`,
  };
}

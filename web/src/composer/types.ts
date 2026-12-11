import type { Ref } from '../catalog/types.ts';

export type FormatId =
  | 'fasta'
  | 'fastq'
  | 'bam'
  | 'bed3'
  | 'vcf4'
  | 'gff3-gtf'
  | 'chrom-sizes'
  | 'chrom-alias-map'
  | 'gzip'
  | 'genomics-text'
  | 'raw-bytes';

export type ComposerInputNode = {
  kind: 'input';
  /** External recipe input port name (unique across inputs). */
  id: string;
  description: string;
  /** Declared data format(s) supplied on this external input port. */
  formats: FormatId[];
  x: number;
  y: number;
};

export type ComposerStepNode = {
  kind: 'step';
  /** Unique step ID within the recipe graph. */
  id: string;
  /** Exact pinned tool reference from the loaded catalog snapshot. */
  toolRef: Ref;
  /** Resolved scientific configuration for this step. */
  config: Record<string, unknown>;
  /**
   * Optional raw JSON text draft while editing raw JSON directly.
   * When present and unparseable, validation surfaces an explicit JSON syntax error.
   */
  configText?: string;
  x: number;
  y: number;
};

export type ComposerInputEdge = {
  id: string;
  kind: 'input';
  fromInputId: string;
  toStepId: string;
  toPort: string;
};

export type ComposerStepEdge = {
  id: string;
  kind: 'step';
  fromStepId: string;
  fromPort: string;
  toStepId: string;
  toPort: string;
};

export type ComposerEdge = ComposerInputEdge | ComposerStepEdge;

export type ComposerMetadata = {
  id: string;
  version: string;
  name: string;
  summary: string;
};

export type ComposerGraph = {
  meta: ComposerMetadata;
  inputs: ComposerInputNode[];
  steps: ComposerStepNode[];
  edges: ComposerEdge[];
};

export type ComposerSelection =
  | { kind: 'input'; id: string }
  | { kind: 'step'; id: string }
  | { kind: 'edge'; id: string }
  | null;

export type ComposerIssueSeverity = 'error' | 'warning';

export type ComposerIssueCode =
  | 'empty-graph'
  | 'invalid-metadata'
  | 'duplicate-id'
  | 'unknown-tool'
  | 'invalid-config-json'
  | 'invalid-config-schema'
  | 'self-loop'
  | 'cycle'
  | 'duplicate-binding'
  | 'missing-required-port'
  | 'external-input-fanout'
  | 'multi-output-port-fanout'
  | 'dangling-input'
  | 'disconnected-node'
  | 'format-mismatch'
  | 'multi-sink-raw-bytes'
  | 'missing-browser-wasm'
  | 'format-config-mismatch';

export type ComposerIssue = {
  code: ComposerIssueCode;
  severity: ComposerIssueSeverity;
  message: string;
  hint?: string;
  nodeId?: string;
  edgeId?: string;
};

export type ComposerEdgeStatus = {
  edgeId: string;
  compatible: boolean;
  reason: string;
  note?: string;
};

export type ComposerValidationResult = {
  composition: 'compatible' | 'incompatible';
  /** Constitution Article 2: composed recipes NEVER claim scientific validation. */
  scientificValidation: 'not-provided';
  topology: 'linear' | 'fanout' | 'dag' | 'invalid';
  browserRunnable: boolean;
  browserRunnableReason?: string;
  issues: ComposerIssue[];
  errors: ComposerIssue[];
  warnings: ComposerIssue[];
  edgeStatusById: Record<string, ComposerEdgeStatus>;
  topologicalStepIds: string[];
  sinkStepIds: string[];
  /** True when the exported canonical JSON should declare explicit ADR-0011 `"inputs"`. */
  usesExplicitInputs: boolean;
};

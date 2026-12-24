import type { Recipe, RecipeOutputBinding, Ref } from '../catalog/types.ts';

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

export type CustomWasmAbi =
  | 'moonwater-abi-v1'
  | 'moonwater-abi-v2'
  | 'moonwater-stream-v1';

export type CustomWasmArtifactDescriptor = {
  sha256: string;
  abi: CustomWasmAbi;
  source: 'user-local';
  filename?: string;
  inputPorts: string[];
  outputPort: string;
  outputKind: 'bytes' | 'json';
};

export type ExportedRecipeStep = Recipe['steps'][number] & {
  customArtifact?: CustomWasmArtifactDescriptor;
};

export type ComposerRecipe = Omit<Recipe, 'steps'> & {
  steps: ExportedRecipeStep[];
};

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
  /** Exact pinned tool reference from the loaded catalog snapshot (or custom.<stem> for BYO-WASM). */
  toolRef: Ref;
  /** Resolved scientific configuration for this step. */
  config: Record<string, unknown>;
  /**
   * Optional raw JSON text draft while editing raw JSON directly.
   * When present and unparseable, validation surfaces an explicit JSON syntax error.
   */
  configText?: string;
  /** Optional descriptor for a user-supplied local BYO-WASM step (Option 2A). */
  customArtifact?: CustomWasmArtifactDescriptor;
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
  outputs?: RecipeOutputBinding[];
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
  | 'invalid-custom-ports'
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
  | 'format-config-mismatch'
  | 'custom-wasm-unverified'
  | 'custom-wasm-missing-binary';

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

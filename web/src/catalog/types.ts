export type Digest = string;

export type Ref = { id: string; version: string };

export type Asset = {
  path: string;
  sha256: Digest;
  bytes: number;
  mediaType: string;
  redistribution: 'allowed' | 'restricted' | 'unknown';
  licenseRef?: string;
};

export type Port = {
  name: string;
  type: Ref;
  required: boolean;
  variadic?: boolean;
  minItems?: number;
  semanticContractRef: string;
};

export type ToolVersion = {
  ref: Ref;
  name: string;
  summary: string;
  domain: string;
  kind: 'reader' | 'transform' | 'reducer' | 'model' | 'writer';
  maturity: 'planned' | 'experimental' | 'released' | 'deprecated';
  tags: string[];
  inputs: Port[];
  outputs: Port[];
  documentationRef: string;
  configSchemaRef: string;
  resolvedDefaults: Record<string, unknown>;
  sourceFiles?: Asset[];
  exampleIds: string[];
  evidenceIds: string[];
  benchmarkIds: string[];
  artifactIds: string[];
};

export type Artifact = {
  id: string;
  subject: Ref;
  target: string;
  interface: string;
  asset: Asset;
  buildManifestRef: string;
  demoAdapterId?: string;
};

export type Example = {
  id: string;
  subject: Ref;
  label: string;
  input?: Asset;
  inputs?: Record<string, Asset | Asset[]>;
  config: Record<string, unknown>;
  fixtureProvenanceRef: string;
  expected?: Asset;
  comparisonPolicyRef?: string;
  executableArtifactId?: string;
};

export type Evidence = {
  id: string;
  subject: Ref;
  artifactSha256?: Digest;
  configSha256: Digest;
  fixtureSha256: Digest;
  expectedSha256: Digest;
  reference: { name: string; version: string; commandRef: string };
  target: string;
  suite: Ref;
  comparisonPolicyRef: string;
  observedAt: string;
  outcome: 'passed' | 'failed' | 'passed-with-documented-divergences';
  provenance: 'illustrative' | 'publisher-recorded';
  details: Asset;
};

export type CatalogSnapshot = {
  schemaVersion: '1';
  snapshotId: string;
  publishedAt: string;
  tools: ToolVersion[];
  artifacts: Artifact[];
  examples: Example[];
  evidence: Evidence[];
};

export type SchemaField =
  | { name: string; kind: 'enum'; values: string[]; default: string }
  | { name: string; kind: 'boolean'; default: boolean }
  | { name: string; kind: 'integer'; minimum: number; maximum: number; default: number | null; nullable?: boolean }
  | { name: string; kind: 'number'; minimum: number; maximum: number; default: number }
  | { name: string; kind: 'string'; minLength: number; maxLength: number; default: string | null; nullable?: boolean }
  | { name: string; kind: 'unsupported'; construct: string; note: string; default: unknown };

export type ConfigSchema = { id: string; version: string; fields: SchemaField[] };

export type Complexity = {
  /** Plain-language summary written by the tool author, shown in the tools table. */
  summary: string;
  time: string;
  space: string;
  variables: string[];
  note: string;
};

export type DataFlowMemoryClass =
  | 'O(1)-streaming'
  | 'O(targets)-bounded-state'
  | 'full-reference-or-sort';

export type DataFlowPortRole =
  | 'stream-probe'
  | 'materialize-index'
  | 'materialize-all'
  | 'lockstep-stream';

export type DataFlowInputPort = {
  port: string;
  role: DataFlowPortRole;
};

export type DataFlowEmission =
  | 'incremental-records'
  | 'on-port-eof'
  | 'summary-at-finish'
  | 'early-prefix';

export type DataFlowVolumeProfile =
  | 'expanding'
  | 'preserving'
  | 'filtering'
  | 'fixed-summary';

export type DataFlowComputeWeight = 'light' | 'moderate' | 'heavy';

export type DataFlowProfile = {
  memoryClass: DataFlowMemoryClass;
  inputPorts: DataFlowInputPort[];
  emission: DataFlowEmission;
  pipelineBreaker: boolean;
  volumeProfile: DataFlowVolumeProfile;
  computeWeight: DataFlowComputeWeight;
  hostGuidance: string;
};

export type ToolDoc = {
  id: string;
  title: string;
  whenToUse: string;
  whenNotToUse: string;
  assumptions: string[];
  limitations: string[];
  references: { label: string; note: string }[];
  complexity?: Complexity;
  dataFlow?: DataFlowProfile;
  markdown: string;
};

export type Benchmark = {
  id: string;
  subject: Ref;
  workload: string;
  inputSize: string;
  machine: string;
  threads: string;
  buildSettings: string;
  method: string;
  repetitions: string;
  variability: string;
  status: 'not-measured' | 'illustrative' | 'measured';
  result?: string;
  peakMemory?: string;
  artifactSize?: string;
  note?: string;
  metrics?: BenchmarkMetrics;
};

/** Machine-readable numbers behind a measured benchmark, used for display. */
export type BenchmarkMetrics = {
  target: 'native' | 'wasm';
  /** Short workload label without the tool name, e.g. "FASTQ (len>=120, N<=2)". */
  case: string;
  inputBytes: number;
  inputRecords: number;
  medianNanoseconds: number;
  iqrNanoseconds: number;
  /** Omitted when the tool reads only a fixed-size prefix of its input. */
  throughputBytesPerSecond?: number;
  peakMemoryBytes: number;
  peakMemoryKind: 'rss' | 'wasm-linear-memory';
  artifactBytes: number;
  runs: number;
};

export type ComparisonPolicy = {
  id: string;
  version: string;
  schemaVersion: string;
  kind: string;
  summary: string;
};

export type RecipeInputBinding = {
  name: string;
  toStep: string;
  toPort: string;
};

export type RecipeOutputBinding = {
  name: string;
  fromStep: string;
  fromPort: string;
};

export type Recipe = {
  ref: Ref;
  name: string;
  summary: string;
  maturity: ToolVersion['maturity'];
  inputs?: RecipeInputBinding[];
  outputs?: RecipeOutputBinding[];
  steps: { id: string; tool: Ref; config: Record<string, unknown> }[];
  edges: { fromStep: string; fromPort: string; toStep: string; toPort: string }[];
  composition: 'not-checked' | 'compatible' | 'incompatible' | 'unknown';
  compositionReason: string;
  scientificValidation: 'not-provided' | 'provided-with-scope';
  validationScope?: string;
};

export type Documents = {
  schemaVersion: '1';
  toolIndex: { id: string; defaultVersion: string }[];
  documentation: ToolDoc[];
  configSchemas: ConfigSchema[];
  benchmarks: Benchmark[];
  comparisonPolicies: ComparisonPolicy[];
  suites: { id: string; version: string; name: string; note: string }[];
  manifests: { id: string; summary: string }[];
  provenance: { id: string; summary: string; licenseRef?: string }[];
  licenses: { id: string; name: string; text: string }[];
  semanticContracts: { id: string; summary: string }[];
  typeDocs: { id: string; version: string; name: string; summary: string }[];
  commandDocs: { id: string; markdown: string }[];
  adapters: { id: string; supportedAbi: string; supportedTargets: string[]; summary: string }[];
  recipes: Recipe[];
  executionBudgets: { exampleId: string; timeoutMs: number }[];
  scientificValidation: { subject: Ref; state: 'not-provided' | 'provided-with-scope'; scope?: string }[];
};

export type Catalog = { snapshot: CatalogSnapshot; documents: Documents };

export const MATURITIES = ['planned', 'experimental', 'released', 'deprecated'] as const;
export const KINDS = ['reader', 'transform', 'reducer', 'model', 'writer'] as const;

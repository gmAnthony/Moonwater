/**
 * Project Moonwater — Zero-Upload LMIC Oncology Pre-Flight Portal Core
 *
 * Composes three v1.4.0 browser-edge clinical oncology workflows via `@moonwater/wasm`:
 *   1. Targeted somatic panel pre-flight & Tumor-Normal identity gate
 *      (`moonwater.somatic-panel-tumor-normal-qc@0.1.0` + optional `.bai`/`.csi`
 *      `File.slice()` region pre-slicing)
 *   2. Local BAM PHI redaction (`moonwater.bam-redact@0.1.0`)
 *   3. Real-time intraoperative Nanopore methylation accumulation loop
 *      (`moonwater.nanopore-intraoperative-methylation-step@0.1.0`)
 *
 * License: MIT OR Apache-2.0
 *
 * Notice (Constitution Articles 2, 3, & 7):
 * - Runs 100% locally in-browser or in Node 22+ with zero host imports and zero
 *   remote uploads.
 * - Moonwater ships zero clinical model weights and zero patient data.
 * - `scientificValidation` is strictly `"not-provided"`.
 */

// In a standalone app with `@moonwater/wasm` installed from npm, replace this
// monorepo path with: `import { ... } from '@moonwater/wasm';`
import {
  formatByteCount,
  formatStreamingBadge,
  parseGenomicIndex,
  resolveBrowserExecutionProfile,
  runMoonwaterRecipe,
  runMoonwaterTool,
  sliceIndexedBamBlob,
} from '../../../packages/moonwater-wasm/dist/index.js';

/**
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').MoonwaterModuleInput} MoonwaterModuleInput
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').MoonwaterRecipe} MoonwaterRecipe
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').ReceiptDigest} ReceiptDigest
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').RecipeProgressEvent} RecipeProgressEvent
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').RecipeReceipt} RecipeReceipt
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').RecipeStepResult} RecipeStepResult
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').SlicedBamRegion} SlicedBamRegion
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').StreamInputSource} StreamInputSource
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').ToolReceipt} ToolReceipt
 */

/**
 * Exact 4-step dual-sink multi-port DAG recipe matching
 * `recipes/somatic-panel-tumor-normal-qc.json`.
 *
 * @type {MoonwaterRecipe}
 */
export const SOMATIC_PANEL_RECIPE = {
  ref: {
    id: 'moonwater.somatic-panel-tumor-normal-qc',
    version: '0.1.0',
  },
  name: 'Somatic panel & Tumor-Normal pre-flight QC (exon drop-out + FFPE strand counts + LOH-aware identity)',
  summary:
    'Four-step multi-port, dual-sink DAG recipe for browser/clinic-edge oncology panel pre-flight QC (ADR-0018 Phase 3): streams the Tumor BAM against the ordered panel BED to report on-target read fraction, clinical depth floors (100x/250x/500x), and explicit exon drop-out intervals (moonwater.bam-depth with includePanelQc=true), while jointly counting strand-split alleles (FFPE C>T/8-oxoG strand bias via moonwater.bam-allele-counts with includeStrandCounts=true) across a biallelic fingerprinting SNP panel on both Tumor and Normal BAMs and verifying LOH-aware Tumor-Normal sample identity (moonwater.allele-concordance). Structural contract composition only; scientificValidation is not-provided.',
  maturity: 'experimental',
  inputs: [
    { name: 'tumor_alignments', toStep: 'panel_depth', toPort: 'alignments' },
    { name: 'tumor_alignments', toStep: 'tumor_alleles', toPort: 'alignments' },
    { name: 'normal_alignments', toStep: 'normal_alleles', toPort: 'alignments' },
    { name: 'panel_targets', toStep: 'panel_depth', toPort: 'targets' },
    { name: 'fingerprint_sites', toStep: 'tumor_alleles', toPort: 'sites' },
    { name: 'fingerprint_sites', toStep: 'normal_alleles', toPort: 'sites' },
  ],
  steps: [
    {
      id: 'panel_depth',
      tool: { id: 'moonwater.bam-depth', version: '1.0.0' },
      config: {
        chromMismatchPolicy: 'reject',
        countDeletions: false,
        depthThresholds: [1, 20, 100, 250, 500],
        dropoutDepth: 100,
        includePanelQc: true,
        minMapq: 20,
        primaryOnly: true,
        requireBgzfEof: false,
      },
    },
    {
      id: 'tumor_alleles',
      tool: { id: 'moonwater.bam-allele-counts', version: '1.0.0' },
      config: {
        chromMismatchPolicy: 'reject',
        includeStrandCounts: true,
        minBaseq: 20,
        minMapq: 20,
        nonSnpPolicy: 'reject',
        primaryOnly: true,
        requireBgzfEof: false,
      },
    },
    {
      id: 'normal_alleles',
      tool: { id: 'moonwater.bam-allele-counts', version: '1.0.0' },
      config: {
        chromMismatchPolicy: 'reject',
        includeStrandCounts: true,
        minBaseq: 20,
        minMapq: 20,
        nonSnpPolicy: 'reject',
        primaryOnly: true,
        requireBgzfEof: false,
      },
    },
    {
      id: 'identity_check',
      tool: { id: 'moonwater.allele-concordance', version: '0.1.0' },
      config: {
        hetMaxAf: '0.75',
        hetMinAf: '0.25',
        homAltMinAf: '0.90',
        homRefMaxAf: '0.10',
        maxOppositeHomSites: 0,
        minConcordance: '0.90',
        minDepth: 20,
        minInformativeSites: 10,
      },
    },
  ],
  edges: [
    { fromStep: 'tumor_alleles', fromPort: 'counts', toStep: 'identity_check', toPort: 'sampleA' },
    { fromStep: 'normal_alleles', fromPort: 'counts', toStep: 'identity_check', toPort: 'sampleB' },
  ],
  composition: 'compatible',
  compositionReason:
    'External inputs fan out tumor_alignments -> panel_depth.alignments and tumor_alleles.alignments (semantic.alignments.bam-v1), normal_alignments -> normal_alleles.alignments (semantic.alignments.bam-v1), panel_targets -> panel_depth.targets (semantic.intervals.plain-text-bed3), and fingerprint_sites -> tumor_alleles.sites and normal_alleles.sites (semantic.variants.plain-text-vcf4). tumor_alleles.counts and normal_alleles.counts emit moonwater.bam-allele-counts.summary v1 (semantic.alignments.exact-allele-counts-v1), matching identity_check.sampleA and identity_check.sampleB verbatim. Both terminal sinks (panel_depth and identity_check) emit exact canonical JSON for the ADR-0009 multi-sink bundle. Composition compatibility is structural and contract-level; it does not establish whole-workflow or clinical scientific validation.',
  scientificValidation: 'not-provided',
};

/**
 * Exact 5-step multi-port DAG recipe matching
 * `recipes/nanopore-intraoperative-methylation-step.json`.
 *
 * @type {MoonwaterRecipe}
 */
export const INTRAOP_METHYLATION_RECIPE = {
  ref: {
    id: 'moonwater.nanopore-intraoperative-methylation-step',
    version: '0.1.0',
  },
  name: 'Intraoperative Nanopore methylation streaming tick (batch 5mC+5hmC pileup → monoid merge → probe map → bipolar abstaining MLP)',
  summary:
    'Five-step multi-port DAG recipe for one incremental intraoperative Nanopore sequencing tick (STURGEON / TUCAN / LAMPREY-style, ADR-0018 Phase 1): extracts 5mC+5hmC counts from the latest 1–5 minute BAM batch (moonwater.bam-mod-pileup), accumulates them identically into the prior cumulative pileup via the exact commutative monoid (moonwater.mod-pileup-merge), windows CpG probes by ±25 bp clamped to reference .chrom.sizes (moonwater.bed-slop), maps exact rational methylation fractions onto probe windows (moonwater.bed-map), and runs zero-dependency frozen-model MLP classification with sparse {-1, 0, +1} bipolar encoding, temperature scaling, and an explicit abstention gate (moonwater.mlp-infer). Zero clinical weights shipped; scientificValidation is not-provided.',
  maturity: 'experimental',
  inputs: [
    { name: 'batch_alignments', toStep: 'pileup_batch', toPort: 'alignments' },
    { name: 'prior_pileup', toStep: 'merge_pileup', toPort: 'left' },
    { name: 'probes', toStep: 'expand_probes', toPort: 'intervals' },
    { name: 'genome', toStep: 'expand_probes', toPort: 'genome' },
    { name: 'model', toStep: 'infer_mlp', toPort: 'model' },
  ],
  steps: [
    {
      id: 'pileup_batch',
      tool: { id: 'moonwater.bam-mod-pileup', version: '1.0.0' },
      config: {
        base: 'C',
        maxUnmodProbByte: 127,
        minMapq: 0,
        minModProbByte: 128,
        minValidCov: 1,
        modCodes: ['m', 'h'],
        primaryOnly: true,
        requireBgzfEof: false,
      },
    },
    {
      id: 'merge_pileup',
      tool: { id: 'moonwater.mod-pileup-merge', version: '0.1.0' },
      config: {
        chromMismatchPolicy: 'reject',
        chromOrder: 'lexicographic',
        duplicateSitePolicy: 'reject',
        minValidCov: 1,
      },
    },
    {
      id: 'expand_probes',
      tool: { id: 'moonwater.bed-slop', version: '1.0.0' },
      config: {
        chromMismatchPolicy: 'reject',
        left: 25,
        right: 25,
        strandAware: false,
      },
    },
    {
      id: 'map_probes',
      tool: { id: 'moonwater.bed-map', version: '1.0.0' },
      config: {
        chromMismatchPolicy: 'reject',
        dropEmpty: false,
        emptyValue: '.',
        operation: 'mean',
        valueColumn: 4,
      },
    },
    {
      id: 'infer_mlp',
      tool: { id: 'moonwater.mlp-infer', version: '0.1.0' },
      config: {
        abstention: {
          minConfidence: '0.80',
          minCoveredFeatures: 3,
          minMargin: '0.15',
        },
        bipolarThreshold: '0.5',
        classLabels: ['class_alpha', 'class_beta', 'class_gamma'],
        duplicateFeaturePolicy: 'reject',
        featureEncoding: 'bipolar_threshold',
        featureNameColumn: 4,
        featureNames: ['cg000001', 'cg000002', 'cg000003', 'cg_uncovered'],
        format: 'bed_values',
        layers: [
          { bias: 'fc1.bias', type: 'linear', weight: 'fc1.weight' },
          { bias: 'ln1.bias', eps: '1e-5', type: 'layer_norm', weight: 'ln1.weight' },
          { fn: 'gelu', type: 'activation' },
          { bias: 'fc2.bias', type: 'linear', weight: 'fc2.weight' },
        ],
        missingFeaturePolicy: 'zero',
        outputActivation: 'softmax',
        sampleId: 'intraop_tick_sample',
        temperature: '1.0',
        valueColumn: 5,
      },
    },
  ],
  edges: [
    { fromStep: 'pileup_batch', fromPort: 'pileup', toStep: 'merge_pileup', toPort: 'right' },
    { fromStep: 'expand_probes', fromPort: 'slopped', toStep: 'map_probes', toPort: 'targets' },
    { fromStep: 'merge_pileup', fromPort: 'merged', toStep: 'map_probes', toPort: 'values' },
    { fromStep: 'map_probes', fromPort: 'mapped', toStep: 'infer_mlp', toPort: 'features' },
  ],
  composition: 'compatible',
  compositionReason:
    'External inputs bind batch_alignments -> pileup_batch.alignments (semantic.alignments.bam-v1), prior_pileup -> merge_pileup.left (semantic.intervals.plain-text-bed3), probes -> expand_probes.intervals (semantic.intervals.plain-text-bed3), genome -> expand_probes.genome (semantic.genomics.chrom-sizes), and model -> infer_mlp.model (semantic.inference.safetensors-v1). pileup_batch.pileup -> merge_pileup.right -> map_probes.values and expand_probes.slopped -> map_probes.targets all share semantic.intervals.plain-text-bed3, and under Decision 4A infer_mlp (format="bed_values") resolves features to semantic.intervals.plain-text-bed3 matching map_probes.mapped cleanly. Composition compatibility is structural and contract-level; it does not establish whole-workflow or clinical scientific validation.',
  scientificValidation: 'not-provided',
};

/**
 * Bundled synthetic non-clinical demo asset paths under `/catalog/assets/`.
 */
export const DEMO_ASSET_PATHS = {
  tumorBam: '/catalog/assets/moonwater.bam-allele-counts/1.0.0/sample-default.bam',
  normalBam: '/catalog/assets/moonwater.bam-allele-counts/1.0.0/sample-default.bam',
  panelTargetsBed: '/catalog/assets/moonwater.bam-depth/1.0.0/targets-default.bed',
  fingerprintSitesVcf: '/catalog/assets/moonwater.bam-allele-counts/1.0.0/sites-default.vcf',
  phiSampleBam: '/catalog/assets/moonwater.bam-redact/0.1.0/sample-phi-full.bam',
  modBatchBam: '/catalog/assets/moonwater.bam-mod-pileup/1.0.0/sample-mods-5mc-5hmc.bam',
  priorPileupBed: '/catalog/assets/moonwater.mod-pileup-merge/0.1.0/batch-1.bed',
  demoMlpModel: '/catalog/assets/moonwater.mlp-infer/0.1.0/demo-mlp.safetensors',
};

export const DEMO_INTRAOP_PROBES_BED = [
  'chr1\t10\t12\tcg000001',
  'chr2\t34\t35\tcg000002',
  'chr2\t2\t4\tcg000003',
  'chr1\t500\t502\tcg_uncovered',
  '',
].join('\n');

export const DEMO_INTRAOP_GENOME_SIZES = ['chr1\t1000', 'chr2\t1000', ''].join('\n');

/**
 * Resolve the sealed catalog `.wasm` path for any Moonwater tool ref.
 *
 * @param {string} toolId
 * @param {string} version
 * @param {string} [catalogBase]
 * @returns {string}
 */
export function wasmAssetPathForTool(toolId, version, catalogBase = '/catalog/assets') {
  const stem = toolId.replace(/^moonwater\./, 'moonwater_').replaceAll('-', '_');
  const base = catalogBase.replace(/\/+$/, '');
  return `${base}/${toolId}/${version}/${stem}_wasm.wasm`;
}

/**
 * Fetch a sealed `.wasm` module from same-origin `/catalog/assets/`.
 *
 * @param {string} toolId
 * @param {string} version
 * @param {string} [catalogBase]
 * @returns {Promise<Uint8Array>}
 */
export async function fetchSealedWasm(toolId, version, catalogBase = '/catalog/assets') {
  const url = wasmAssetPathForTool(toolId, version, catalogBase);
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(`Failed to fetch ${url} (HTTP ${res.status})`);
  }
  return new Uint8Array(await res.arrayBuffer());
}

/**
 * Normalize a StreamInputSource into a Blob for File.slice() indexing.
 *
 * @param {StreamInputSource} source
 * @returns {Promise<Blob>}
 */
async function toBlob(source) {
  if (source instanceof Blob) return source;
  if (source instanceof Uint8Array) {
    const copy = new Uint8Array(new ArrayBuffer(source.byteLength));
    copy.set(source);
    return new Blob([copy]);
  }
  const buf = await source.slice(0, source.size).arrayBuffer();
  return new Blob([buf]);
}

/**
 * Decode UTF-8 JSON from a step output buffer.
 *
 * @param {Uint8Array} bytes
 * @returns {any}
 */
function decodeJson(bytes) {
  return JSON.parse(new TextDecoder().decode(bytes));
}

/**
 * @typedef {object} PreflightGateSummary
 * @property {'PASS' | 'REVIEW' | 'BLOCK_UPLOAD'} status
 * @property {string[]} findings
 * @property {string | null} onTargetReadFraction
 * @property {number} eligibleMappedReads
 * @property {number} onTargetReads
 * @property {number} dropoutTargetCount
 * @property {Array<{chrom: string, start: number, end: number, meanDepth: string}>} dropoutTargets
 * @property {string} identityVerdict
 * @property {number} informativeSites
 * @property {number} oppositeHomSites
 * @property {Array<{chrom: string, pos: number, ref: string, alt: string, altCount: number, altForward: number, altReverse: number, altForwardFraction: string | null}>} strandBiasedSites
 * @property {'not-provided'} scientificValidation
 */

/**
 * Compute an actionable clinic-edge pre-flight gate summary from the dual-sink
 * `somatic-panel-tumor-normal-qc` outputs.
 *
 * @param {any} panelDepth
 * @param {any} tumorAlleles
 * @param {any} identityCheck
 * @param {{ minOnTargetFraction?: number, strandBiasThreshold?: number }} [thresholds]
 * @returns {PreflightGateSummary}
 */
export function summarizePreflightGate(panelDepth, tumorAlleles, identityCheck, thresholds = {}) {
  const minOnTarget = thresholds.minOnTargetFraction ?? 0.2;
  const strandLimit = thresholds.strandBiasThreshold ?? 0.9;
  const findings = [];
  /** @type {'PASS' | 'REVIEW' | 'BLOCK_UPLOAD'} */
  let status = 'PASS';

  const identityVerdict = String(identityCheck?.verdict ?? 'unknown');
  const informativeSites = Number(identityCheck?.informativeSites ?? 0);
  const oppositeHomSites = Number(identityCheck?.oppositeHomSites ?? 0);

  if (identityVerdict === 'swapped_or_unrelated') {
    status = 'BLOCK_UPLOAD';
    findings.push(
      `Tumor-Normal sample swap detected (${oppositeHomSites} opposite-homozygote site(s) across ${informativeSites} informative SNPs).`,
    );
  } else if (identityVerdict === 'insufficient_sites') {
    if (status === 'PASS') status = 'REVIEW';
    findings.push(
      `Only ${informativeSites} informative fingerprinting SNP(s) met depth >= 20x (review sample identity before upload).`,
    );
  }

  const onTargetReadFraction =
    typeof panelDepth?.onTargetReadFraction === 'string' ? panelDepth.onTargetReadFraction : null;
  const eligibleMappedReads = Number(panelDepth?.eligibleMappedReads ?? 0);
  const onTargetReads = Number(panelDepth?.onTargetReads ?? 0);
  const dropoutTargetCount = Number(panelDepth?.dropoutTargetCount ?? 0);
  const dropoutTargets = Array.isArray(panelDepth?.dropoutTargets) ? panelDepth.dropoutTargets : [];

  if (onTargetReadFraction !== null && Number.parseFloat(onTargetReadFraction) < minOnTarget) {
    status = 'BLOCK_UPLOAD';
    findings.push(
      `Low on-target read fraction (${(Number.parseFloat(onTargetReadFraction) * 100).toFixed(1)}% < ${(minOnTarget * 100).toFixed(0)}%) — possible wrong panel BED or genome build mismatch.`,
    );
  }

  if (dropoutTargetCount > 0) {
    if (status === 'PASS') status = 'REVIEW';
    findings.push(
      `${dropoutTargetCount} target interval(s) dropped below ${panelDepth?.dropoutDepth ?? 100}x mean depth.`,
    );
  }

  const strandBiasedSites = [];
  const sites = Array.isArray(tumorAlleles?.sites) ? tumorAlleles.sites : [];
  for (const site of sites) {
    const altCount = Number(site?.altCount ?? 0);
    const altForward = Number(site?.altForward ?? 0);
    const altReverse = Number(site?.altReverse ?? 0);
    const fracStr = typeof site?.altForwardFraction === 'string' ? site.altForwardFraction : null;
    if (altCount >= 4 && fracStr !== null) {
      const f = Number.parseFloat(fracStr);
      if (f >= strandLimit || f <= 1 - strandLimit) {
        strandBiasedSites.push({
          chrom: String(site.chrom),
          pos: Number(site.pos),
          ref: String(site.ref),
          alt: String(site.alt),
          altCount,
          altForward,
          altReverse,
          altForwardFraction: fracStr,
        });
      }
    }
  }

  if (strandBiasedSites.length > 0) {
    if (status === 'PASS') status = 'REVIEW';
    findings.push(
      `${strandBiasedSites.length} variant site(s) show >= ${(strandLimit * 100).toFixed(0)}% single-strand bias (inspect for FFPE C>T or 8-oxoG artifacts).`,
    );
  }

  if (findings.length === 0) {
    findings.push('All pre-flight panel coverage, FFPE strand-balance, and Tumor-Normal identity gates passed.');
  }

  return {
    status,
    findings,
    onTargetReadFraction,
    eligibleMappedReads,
    onTargetReads,
    dropoutTargetCount,
    dropoutTargets,
    identityVerdict,
    informativeSites,
    oppositeHomSites,
    strandBiasedSites,
    scientificValidation: 'not-provided',
  };
}

/**
 * Run Workflow 1: Targeted Somatic Panel Pre-Flight & Tumor-Normal Identity Gate
 * (with optional `.bai`/`.csi` `File.slice()` region pre-slicing on the Tumor BAM).
 *
 * @param {{
 *   tumorAlignments: StreamInputSource,
 *   normalAlignments: StreamInputSource,
 *   panelTargets: StreamInputSource,
 *   fingerprintSites: StreamInputSource,
 *   tumorIndexBytes?: Uint8Array | null,
 *   region?: string | null,
 *   loadWasm?: (toolId: string, version: string) => Promise<MoonwaterModuleInput> | MoonwaterModuleInput,
 *   chunkBytes?: number,
 *   onProgress?: (event: RecipeProgressEvent) => void,
 * }} options
 */
export async function runSomaticPanelPreflight(options) {
  const loadWasm = options.loadWasm ?? ((id, ver) => fetchSealedWasm(id, ver));
  const executionProfile = resolveBrowserExecutionProfile();
  const chunkBytes = options.chunkBytes ?? executionProfile.chunkBytes;

  let activeTumor = options.tumorAlignments;
  /** @type {(SlicedBamRegion & { region: string, sourceBytes: number, indexFormat: string }) | null} */
  let regionSlice = null;

  if (options.tumorIndexBytes && options.region && options.region.trim().length > 0) {
    const trimmedRegion = options.region.trim();
    const parsedIndex = await parseGenomicIndex(options.tumorIndexBytes);
    if (parsedIndex.kind === 'tbi' || (parsedIndex.kind === 'csi' && parsedIndex.tabixHeader !== null)) {
      throw new Error('BAM pre-slicing requires a .bai or BAM .csi index.');
    }
    const tumorBlob = await toBlob(options.tumorAlignments);
    const sliced = await sliceIndexedBamBlob(tumorBlob, options.tumorIndexBytes, trimmedRegion);
    const slicedCopy = new Uint8Array(new ArrayBuffer(sliced.bytes.byteLength));
    slicedCopy.set(sliced.bytes);
    activeTumor = new Blob([slicedCopy]);
    regionSlice = {
      ...sliced,
      region: trimmedRegion,
      sourceBytes: tumorBlob.size,
      indexFormat: parsedIndex.kind.toUpperCase(),
    };
  }

  const run = await runMoonwaterRecipe({
    recipe: SOMATIC_PANEL_RECIPE,
    inputs: {
      tumor_alignments: activeTumor,
      normal_alignments: options.normalAlignments,
      panel_targets: options.panelTargets,
      fingerprint_sites: options.fingerprintSites,
    },
    resolveModule: loadWasm,
    chunkBytes,
    onProgress: options.onProgress,
  });

  const bundleBytes =
    run.outputBytes ?? new Uint8Array(await run.outputBlob.arrayBuffer());
  const bundle = decodeJson(bundleBytes);
  const panelDepth = bundle?.outputs?.panel_depth ?? null;
  const identityCheck = bundle?.outputs?.identity_check ?? null;
  if (!panelDepth || !identityCheck) {
    throw new Error('Missing expected dual-sink panel_depth / identity_check outputs.');
  }

  // Also run tumor strand-split allele counts to surface per-site FFPE C>T / 8-oxoG strand bias.
  const alleleWasm = await loadWasm('moonwater.bam-allele-counts', '1.0.0');
  const tumorAllelesRun = await runMoonwaterTool({
    module: alleleWasm,
    tool: { id: 'moonwater.bam-allele-counts', version: '1.0.0' },
    inputs: {
      alignments: activeTumor,
      sites: options.fingerprintSites,
    },
    config: SOMATIC_PANEL_RECIPE.steps[1].config,
    chunkBytes,
  });
  const tumorAllelesBytes =
    tumorAllelesRun.outputBytes ?? new Uint8Array(await tumorAllelesRun.outputBlob.arrayBuffer());
  const tumorAlleles = decodeJson(tumorAllelesBytes);
  const gate = summarizePreflightGate(panelDepth, tumorAlleles, identityCheck);

  return {
    gate,
    panelDepth,
    tumorAlleles,
    identityCheck,
    regionSlice,
    receipt: /** @type {RecipeReceipt} */ (JSON.parse(run.receiptJson)),
    receiptJson: run.receiptJson,
    inputDigests: run.inputDigests,
    outputDigest: run.outputDigest,
    stepResults: run.steps,
    streamingSteps: run.steps.filter((s) => s.streamed),
    executionProfile,
    chunkBytes,
    scientificValidation: /** @type {const} */ ('not-provided'),
  };
}

/**
 * Run Workflow 2: Local Streaming BAM PHI Redaction (`moonwater.bam-redact@0.1.0`).
 *
 * @param {{
 *   alignments: StreamInputSource,
 *   seed?: number,
 *   scrubHeaders?: boolean,
 *   scrubReadNames?: boolean,
 *   scrubSequences?: boolean,
 *   auxTagPolicy?: 'strip_identifying' | 'strip_all' | 'keep',
 *   compressionLevel?: number,
 *   loadWasm?: (toolId: string, version: string) => Promise<MoonwaterModuleInput> | MoonwaterModuleInput,
 *   chunkBytes?: number,
 * }} options
 */
export async function runBamPhiRedaction(options) {
  const loadWasm = options.loadWasm ?? ((id, ver) => fetchSealedWasm(id, ver));
  const executionProfile = resolveBrowserExecutionProfile();
  const chunkBytes = options.chunkBytes ?? executionProfile.chunkBytes;
  const wasmModule = await loadWasm('moonwater.bam-redact', '0.1.0');

  const config = {
    seed: options.seed ?? 42,
    scrubHeaders: options.scrubHeaders ?? true,
    scrubReadNames: options.scrubReadNames ?? true,
    scrubSequences: options.scrubSequences ?? true,
    auxTagPolicy: options.auxTagPolicy ?? 'strip_identifying',
    compressionLevel: options.compressionLevel ?? 6,
    requireBgzfEof: false,
  };

  const result = await runMoonwaterTool({
    module: wasmModule,
    tool: { id: 'moonwater.bam-redact', version: '0.1.0' },
    input: options.alignments,
    config,
    chunkBytes,
  });

  const redactedBytes =
    result.outputBytes ?? new Uint8Array(await result.outputBlob.arrayBuffer());
  const receiptJson = result.receiptJson ?? '';

  return {
    redactedBytes,
    config,
    receipt: receiptJson ? /** @type {ToolReceipt} */ (JSON.parse(receiptJson)) : null,
    receiptJson,
    inputDigests: result.inputDigests,
    outputDigest: result.outputDigest,
    streamed: result.streamed,
    scientificValidation: /** @type {const} */ ('not-provided'),
  };
}

/**
 * Run Workflow 3: Real-Time Intraoperative Nanopore Methylation Loop
 * (`moonwater.nanopore-intraoperative-methylation-step@0.1.0`), feeding each
 * tick's exact monoid-merged pileup into the next tick.
 *
 * @param {{
 *   batches: Array<{ label: string, alignments: StreamInputSource }>,
 *   initialPriorPileup?: StreamInputSource,
 *   probes: StreamInputSource,
 *   genome: StreamInputSource,
 *   model: StreamInputSource,
 *   loadWasm?: (toolId: string, version: string) => Promise<MoonwaterModuleInput> | MoonwaterModuleInput,
 *   chunkBytes?: number,
 *   onTickComplete?: (tick: any) => void,
 * }} options
 */
export async function runIntraoperativeMethylationTicks(options) {
  const loadWasm = options.loadWasm ?? ((id, ver) => fetchSealedWasm(id, ver));
  const executionProfile = resolveBrowserExecutionProfile();
  const chunkBytes = options.chunkBytes ?? executionProfile.chunkBytes;

  const pileupWasm = await loadWasm('moonwater.bam-mod-pileup', '1.0.0');
  const mergeWasm = await loadWasm('moonwater.mod-pileup-merge', '0.1.0');
  const featureNamesCfg = INTRAOP_METHYLATION_RECIPE.steps[4]?.config?.featureNames;
  const totalFeatureCount = Array.isArray(featureNamesCfg) ? featureNamesCfg.length : 0;

  /** @type {StreamInputSource} */
  let currentPriorPileup = options.initialPriorPileup ?? new Uint8Array(0);
  const ticks = [];

  for (let i = 0; i < options.batches.length; i += 1) {
    const batch = options.batches[i];
    const t0 = performance.now();
    const run = await runMoonwaterRecipe({
      recipe: INTRAOP_METHYLATION_RECIPE,
      inputs: {
        batch_alignments: batch.alignments,
        prior_pileup: currentPriorPileup,
        probes: options.probes,
        genome: options.genome,
        model: options.model,
      },
      resolveModule: loadWasm,
      chunkBytes,
    });

    // Advance the cumulative monoid pileup state cleanly for the next intraoperative tick.
    const batchPileupRun = await runMoonwaterTool({
      module: pileupWasm,
      tool: { id: 'moonwater.bam-mod-pileup', version: '1.0.0' },
      input: batch.alignments,
      config: INTRAOP_METHYLATION_RECIPE.steps[0].config,
      chunkBytes,
    });
    const mergedRun = await runMoonwaterTool({
      module: mergeWasm,
      tool: { id: 'moonwater.mod-pileup-merge', version: '0.1.0' },
      inputs: {
        left: currentPriorPileup,
        right: batchPileupRun.outputBlob,
      },
      config: INTRAOP_METHYLATION_RECIPE.steps[1].config,
      chunkBytes,
    });
    const elapsedMs = Math.round((performance.now() - t0) * 10) / 10;

    currentPriorPileup = mergedRun.outputBlob;

    const inferBytes = run.outputBytes ?? new Uint8Array(await run.outputBlob.arrayBuffer());
    const inference = decodeJson(inferBytes);
    const pred = Array.isArray(inference?.predictions) ? inference.predictions[0] : null;
    const tickRecord = {
      index: i + 1,
      label: batch.label,
      elapsedMs,
      coveredFeatureCount: Number(pred?.coveredFeatureCount ?? 0),
      totalFeatureCount,
      predictedLabel: pred?.predictedLabel ?? String(pred?.predictedIndex ?? 'unknown'),
      confidence: pred?.confidence ?? null,
      topMargin: pred?.topMargin ?? null,
      abstained: Boolean(pred?.abstained),
      abstentionReasons: Array.isArray(pred?.abstentionReasons) ? pred.abstentionReasons : [],
      modelSha256: String(inference?.modelSha256 ?? ''),
      mergedPileupBytes: mergedRun.outputBlob.size,
      receipt: /** @type {RecipeReceipt} */ (JSON.parse(run.receiptJson)),
      receiptJson: run.receiptJson,
      inputDigests: run.inputDigests,
      outputDigest: run.outputDigest,
      streamingStepCount: run.steps.filter((s) => s.streamed).length,
    };
    ticks.push(tickRecord);
    options.onTickComplete?.(tickRecord);
  }

  return {
    ticks,
    finalPileup: currentPriorPileup,
    executionProfile,
    chunkBytes,
    scientificValidation: /** @type {const} */ ('not-provided'),
  };
}

export { formatByteCount, formatStreamingBadge, resolveBrowserExecutionProfile };

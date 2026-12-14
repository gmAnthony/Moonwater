/**
 * Project Moonwater — Zero-Upload Browser Pipeline Starter Core
 *
 * Recipe: moonwater.nanopore-methylation-to-mlp-infer@0.1.0
 * License: MIT OR Apache-2.0
 *
 * Notice (Constitution Articles 2, 3, & 7):
 * - Runs 100% locally in-browser or in Node 22+ via `@moonwater/wasm` (zero host
 *   imports, zero remote uploads).
 * - Moonwater ships zero clinical model weights. Scientists supply their own
 *   frozen `.safetensors` weights and own assay/clinical validation.
 * - `scientificValidation` is strictly `"not-provided"`.
 */

// In a standalone app with `@moonwater/wasm` installed from npm, replace this
// monorepo path with: `import { ... } from '@moonwater/wasm';`
import {
  formatByteCount,
  formatStreamingBadge,
  resolveBrowserExecutionProfile,
  runMoonwaterRecipe,
} from '../../../packages/moonwater-wasm/dist/index.js';

/**
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').MoonwaterModuleInput} MoonwaterModuleInput
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').MoonwaterRecipe} MoonwaterRecipe
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').ReceiptDigest} ReceiptDigest
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').RecipeProgressEvent} RecipeProgressEvent
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').RecipeReceipt} RecipeReceipt
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').RecipeStepResult} RecipeStepResult
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').StreamExecutionMeta} StreamExecutionMeta
 * @typedef {import('../../../packages/moonwater-wasm/dist/index.js').StreamInputSource} StreamInputSource
 */

/**
 * @typedef {object} MlpPredictionRow
 * @property {string} sampleId
 * @property {number} predictedIndex
 * @property {string} [predictedLabel]
 * @property {string[]} [probabilities]
 * @property {string[]} [logits]
 */

/**
 * @typedef {object} MlpInferOutput
 * @property {string[]} classLabels
 * @property {number} inputDim
 * @property {string} modelSha256
 * @property {string} outputActivation
 * @property {number} outputDim
 * @property {MlpPredictionRow[]} predictions
 * @property {number} sampleCount
 */

/**
 * @typedef {object} FormattedPredictionRow
 * @property {string} sampleId
 * @property {number} predictedIndex
 * @property {string} predictedLabel
 * @property {string | null} topProbability
 * @property {Record<string, string>} probabilities
 * @property {Record<string, string>} logits
 */

/**
 * @typedef {object} FormattedPredictionSummary
 * @property {string} modelSha256
 * @property {string} outputActivation
 * @property {number} inputDim
 * @property {number} outputDim
 * @property {number} sampleCount
 * @property {string[]} classLabels
 * @property {'not-provided'} scientificValidation
 * @property {FormattedPredictionRow[]} rows
 */

/**
 * Exact 5-step multi-port DAG recipe matching
 * `recipes/nanopore-methylation-to-mlp-infer.json`:
 *
 *   alignments (.bam) ──► pileup (bam-mod-pileup) ─────────┐
 *                                                          ▼
 *   probes (.bed) ──────► expand_probes (bed-slop) ──► map_probes (bed-map)
 *   genome (.sizes) ────┘                                  │
 *                                                          ▼
 *                                                   sample_probes (bed-sample)
 *                                                          │
 *   model (.safetensors) ─────────────────────────────────►▼
 *                                                   infer_mlp (mlp-infer)
 *
 * Four of five steps (`pileup`, `map_probes`, `sample_probes`, `infer_mlp`)
 * stream in O(1) RAM via `moonwater-stream-v1` (`File.slice()`), while
 * `expand_probes` falls back transparently to `moonwater-abi-v2`.
 *
 * Swap `infer_mlp.config` (`featureNames`, `layers`, `classLabels`,
 * `outputActivation`) to match your own frozen `.safetensors` weights.
 *
 * @type {MoonwaterRecipe}
 */
export const PIPELINE_RECIPE = {
  ref: {
    id: 'moonwater.nanopore-methylation-to-mlp-infer',
    version: '0.1.0',
  },
  name: 'Nanopore methylation to frozen-model MLP inference (5mC+5hmC pileup + ±25 bp slop → map → sample → MLP)',
  summary:
    'Five-step multi-port DAG recipe composing Nanopore BAM 5mC+5hmC methylation extraction (moonwater.bam-mod-pileup), +/-25 bp CpG probe windowing clamped to reference .chrom.sizes (moonwater.bed-slop), exact rational threshold calling >= 0.5 onto probe windows (moonwater.bed-map), deterministic genomic-order probe subsampling (moonwater.bed-sample), and zero-dependency frozen-model MLP inference via Decision 4A format=bed_values port typing (moonwater.mlp-infer) in a single self-certifying SHA-256 provenance receipt. Zero clinical weights shipped; scientificValidation is not-provided.',
  maturity: 'experimental',
  inputs: [
    { name: 'alignments', toStep: 'pileup', toPort: 'alignments' },
    { name: 'probes', toStep: 'expand_probes', toPort: 'intervals' },
    { name: 'genome', toStep: 'expand_probes', toPort: 'genome' },
    { name: 'model', toStep: 'infer_mlp', toPort: 'model' },
  ],
  steps: [
    {
      id: 'pileup',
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
        callThreshold: '0.5',
        chromMismatchPolicy: 'reject',
        dropEmpty: true,
        emptyValue: '.',
        operation: 'threshold_call',
        valueColumn: 4,
      },
    },
    {
      id: 'sample_probes',
      tool: { id: 'moonwater.bed-sample', version: '1.0.0' },
      config: {
        order: 'input',
        sampleSize: 10000,
        seed: 20261210,
        whenFewer: 'keep_all',
      },
    },
    {
      id: 'infer_mlp',
      tool: { id: 'moonwater.mlp-infer', version: '0.1.0' },
      config: {
        classLabels: ['class_alpha', 'class_beta', 'class_gamma'],
        duplicateFeaturePolicy: 'reject',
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
        sampleId: 'nanopore_sample_1',
        valueColumn: 5,
      },
    },
  ],
  edges: [
    { fromStep: 'expand_probes', fromPort: 'slopped', toStep: 'map_probes', toPort: 'targets' },
    { fromStep: 'pileup', fromPort: 'pileup', toStep: 'map_probes', toPort: 'values' },
    { fromStep: 'map_probes', fromPort: 'mapped', toStep: 'sample_probes', toPort: 'intervals' },
    { fromStep: 'sample_probes', fromPort: 'sampled', toStep: 'infer_mlp', toPort: 'features' },
  ],
  composition: 'compatible',
  compositionReason:
    'External inputs bind alignments -> pileup.alignments (semantic.alignments.bam-v1), probes -> expand_probes.intervals (semantic.intervals.plain-text-bed3), genome -> expand_probes.genome (semantic.genomics.chrom-sizes), and model -> infer_mlp.model (semantic.inference.safetensors-v1). Under Decision 4A, infer_mlp (format="bed_values") resolves its features port to semantic.intervals.plain-text-bed3, matching sample_probes.sampled cleanly. Composition compatibility is structural and contract-level; it does not establish whole-workflow or clinical scientific validation.',
  scientificValidation: 'not-provided',
};

/**
 * Bundled synthetic non-clinical demo fixture URLs served from `/catalog/assets/`.
 * Zero clinical weights or patient data are shipped.
 */
export const DEMO_ASSET_PATHS = {
  alignments: '/catalog/assets/moonwater.bam-mod-pileup/1.0.0/sample-mods-5mc-5hmc.bam',
  probes: '/catalog/assets/moonwater.bed-slop/1.0.0/intervals-unstranded.bed',
  genome: '/catalog/assets/moonwater.bed-slop/1.0.0/genome-unstranded.chrom.sizes',
  model: '/catalog/assets/moonwater.mlp-infer/0.1.0/demo-mlp.safetensors',
};

/**
 * Compute the relative or same-origin URL of a sealed Moonwater `.wasm` module.
 *
 * @param {string} toolId
 * @param {string} version
 * @param {string} [baseUrl='/catalog/assets']
 * @returns {string}
 */
export function wasmAssetPathForTool(toolId, version, baseUrl = '/catalog/assets') {
  const cleanBase = baseUrl.replace(/\/+$/, '');
  const stem = `${toolId.replace(/^moonwater\./, 'moonwater_').replaceAll('-', '_')}_wasm.wasm`;
  return `${cleanBase}/${toolId}/${version}/${stem}`;
}

/**
 * Create a same-origin browser WASM loader with an in-memory `ArrayBuffer` cache.
 *
 * @param {string} [baseUrl='/catalog/assets']
 * @returns {(toolId: string, version: string) => Promise<Uint8Array>}
 */
export function createBrowserWasmLoader(baseUrl = '/catalog/assets') {
  /** @type {Map<string, Promise<Uint8Array>>} */
  const cache = new Map();

  return (toolId, version) => {
    const key = `${toolId}@${version}`;
    let pending = cache.get(key);
    if (!pending) {
      const url = wasmAssetPathForTool(toolId, version, baseUrl);
      pending = fetch(url).then(async (response) => {
        if (!response.ok) {
          throw new Error(`Failed to fetch sealed WASM module ${key} from ${url} (HTTP ${response.status}).`);
        }
        return new Uint8Array(await response.arrayBuffer());
      });
      cache.set(key, pending);
    }
    return pending;
  };
}

/**
 * Format canonical `moonwater.mlp-infer` JSON output into a chart-library-agnostic
 * summary ready for Observable Plot, Plotly, Vega-Lite, Recharts, or HTML tables.
 *
 * Preserves Moonwater's exact canonical 6-decimal numeric strings to prevent
 * display rounding drift while exposing labeled per-class probability maps and
 * embedded `modelSha256`.
 *
 * @param {MlpInferOutput} predictions
 * @returns {FormattedPredictionSummary}
 */
export function formatPredictionSummary(predictions) {
  if (!predictions || typeof predictions !== 'object' || !Array.isArray(predictions.predictions)) {
    throw new TypeError('formatPredictionSummary expects a canonical moonwater.mlp-infer JSON object.');
  }

  const classLabels = Array.isArray(predictions.classLabels) ? [...predictions.classLabels] : [];

  const rows = predictions.predictions.map((row) => {
    /** @type {Record<string, string>} */
    const probabilities = {};
    /** @type {Record<string, string>} */
    const logits = {};
    const probList = Array.isArray(row.probabilities) ? row.probabilities : [];
    const logitList = Array.isArray(row.logits) ? row.logits : [];

    for (let i = 0; i < Math.max(classLabels.length, probList.length, logitList.length); i += 1) {
      const label = classLabels[i] ?? `class_${i}`;
      if (probList[i] !== undefined) {
        probabilities[label] = probList[i];
      }
      if (logitList[i] !== undefined) {
        logits[label] = logitList[i];
      }
    }

    const predictedLabel =
      typeof row.predictedLabel === 'string' && row.predictedLabel.length > 0
        ? row.predictedLabel
        : classLabels[row.predictedIndex] ?? `class_${row.predictedIndex}`;

    const topProbability =
      Number.isInteger(row.predictedIndex) && probList[row.predictedIndex] !== undefined
        ? probList[row.predictedIndex]
        : null;

    return {
      sampleId: row.sampleId,
      predictedIndex: row.predictedIndex,
      predictedLabel,
      topProbability,
      probabilities,
      logits,
    };
  });

  return {
    modelSha256: predictions.modelSha256,
    outputActivation: predictions.outputActivation,
    inputDim: predictions.inputDim,
    outputDim: predictions.outputDim,
    sampleCount: predictions.sampleCount,
    classLabels,
    scientificValidation: 'not-provided',
    rows,
  };
}

/**
 * Execute the 5-step zero-upload Nanopore methylation -> MLP inference DAG locally.
 *
 * Passes raw `File`/`Blob` handles straight into `runMoonwaterRecipe` so streaming
 * steps (`pileup`, `map_probes`, `sample_probes`, `infer_mlp`) slice inputs directly
 * from local disk via `File.slice()` without materializing whole files in RAM.
 *
 * @param {object} params
 * @param {StreamInputSource} params.alignments - Local Nanopore BAM (`File`, `Blob`, or `Uint8Array`)
 * @param {StreamInputSource} params.probes - Local CpG probe BED (`File`, `Blob`, or `Uint8Array`)
 * @param {StreamInputSource} params.genome - Local `.chrom.sizes` / `.fa.fai` (`File`, `Blob`, or `Uint8Array`)
 * @param {StreamInputSource} params.model - Scientist-supplied frozen `.safetensors` weights
 * @param {(toolId: string, version: string) => Promise<MoonwaterModuleInput> | MoonwaterModuleInput} [params.loadWasm]
 * @param {MoonwaterRecipe} [params.recipe]
 * @param {number} [params.chunkBytes]
 * @param {StreamExecutionMeta} [params.meta]
 * @param {(event: RecipeProgressEvent) => void} [params.onProgress]
 * @returns {Promise<{
 *   predictions: MlpInferOutput,
 *   summary: FormattedPredictionSummary,
 *   receipt: RecipeReceipt,
 *   receiptJson: string,
 *   streamingSteps: RecipeStepResult[],
 *   stepResults: RecipeStepResult[],
 *   inputDigests: Record<string, ReceiptDigest>,
 *   outputDigest: ReceiptDigest,
 *   recipe: { id: string, version: string, sha256: string },
 *   topology: 'linear' | 'fanout' | 'dag',
 *   stepOrder: string[],
 *   sinkStepIds: string[],
 *   executionProfile: ReturnType<typeof resolveBrowserExecutionProfile>,
 * }>}
 */
export async function runMethylationClassifierPipeline({
  alignments,
  probes,
  genome,
  model,
  loadWasm = createBrowserWasmLoader(),
  recipe = PIPELINE_RECIPE,
  chunkBytes,
  meta,
  onProgress,
}) {
  if (!alignments || !probes || !genome || !model) {
    throw new Error(
      'All four local inputs are required: alignments (.bam), probes (.bed), genome (.chrom.sizes), and model (.safetensors).',
    );
  }

  const executionProfile = resolveBrowserExecutionProfile(
    chunkBytes !== undefined ? { chunkBytesOverride: chunkBytes } : undefined,
  );

  const result = await runMoonwaterRecipe({
    recipe,
    resolveModule: loadWasm,
    inputs: {
      alignments,
      probes,
      genome,
      model,
    },
    chunkBytes,
    meta,
    onProgress,
  });

  const rawJson = result.outputBytes
    ? new TextDecoder('utf-8', { fatal: true }).decode(result.outputBytes)
    : await result.outputBlob.text();

  /** @type {MlpInferOutput} */
  const predictions = JSON.parse(rawJson);
  /** @type {RecipeReceipt} */
  const receipt = JSON.parse(result.receiptJson);
  const streamingSteps = result.steps.filter((step) => step.streamed);

  return {
    predictions,
    summary: formatPredictionSummary(predictions),
    receipt,
    receiptJson: result.receiptJson,
    streamingSteps,
    stepResults: result.steps,
    inputDigests: result.inputDigests,
    outputDigest: result.outputDigest,
    recipe: result.recipe,
    topology: result.topology,
    stepOrder: result.stepOrder,
    sinkStepIds: result.sinkStepIds,
    executionProfile,
  };
}

export { formatByteCount, formatStreamingBadge, resolveBrowserExecutionProfile };

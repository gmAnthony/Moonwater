/**
 * Zero-Upload Browser UI Controller for the Moonwater `@moonwater/wasm` Starter.
 *
 * Notice: Uses local `File` / `Blob` handles streamed via `File.slice()`.
 * Zero bytes ever leave the browser. `scientificValidation: "not-provided"`.
 *
 * License: MIT OR Apache-2.0
 */

import {
  DEMO_ASSET_PATHS,
  PIPELINE_RECIPE,
  formatByteCount,
  formatStreamingBadge,
  resolveBrowserExecutionProfile,
  runMethylationClassifierPipeline,
} from './pipeline.mjs';

/** @type {Record<'alignments' | 'probes' | 'genome' | 'model', Blob | null>} */
const selectedFiles = { alignments: null, probes: null, genome: null, model: null };
/** @type {string | null} */
let lastReceiptJson = null;

/** @param {string} id */
const el = (id) => /** @type {HTMLElement} */ (document.getElementById(id));

const runBtn = /** @type {HTMLButtonElement} */ (el('run-btn'));
const loadDemoBtn = /** @type {HTMLButtonElement} */ (el('load-demo-btn'));
const downloadReceiptBtn = /** @type {HTMLButtonElement} */ (el('download-receipt-btn'));
const statusLine = el('status-line');
const stepList = el('step-list');
const resultsSection = el('results-section');
const resultsTbody = el('results-tbody');

const profile = resolveBrowserExecutionProfile();
el('streaming-profile').textContent = formatStreamingBadge(profile.chunkBytes);

function refreshReadyState() {
  runBtn.disabled = !Object.values(selectedFiles).every(Boolean);
}

/** @param {'alignments' | 'probes' | 'genome' | 'model'} key @param {Blob} file @param {string} label */
function assignInput(key, file, label) {
  selectedFiles[key] = file;
  el(`meta-${key}`).textContent = `${label} (${formatByteCount(file.size)})`;
  refreshReadyState();
}

/** @param {Record<string, string>} stepStates */
function renderSteps(stepStates) {
  stepList.replaceChildren(
    ...PIPELINE_RECIPE.steps.map((step) => {
      const li = document.createElement('li');
      li.textContent = `${step.id} (${step.tool.id}@${step.tool.version}) — ${stepStates[step.id] ?? 'pending'}`;
      return li;
    }),
  );
}

for (const key of /** @type {const} */ (['alignments', 'probes', 'genome', 'model'])) {
  const input = /** @type {HTMLInputElement} */ (el(`input-${key}`));
  input.addEventListener('change', () => {
    const file = input.files?.[0];
    if (file) assignInput(key, file, file.name);
  });
}

loadDemoBtn.addEventListener('click', async () => {
  statusLine.className = 'status-line';
  statusLine.textContent = 'Loading bundled synthetic non-clinical demo fixtures from same-origin /catalog/assets/...';
  try {
    for (const [key, url] of Object.entries(DEMO_ASSET_PATHS)) {
      const res = await fetch(url);
      if (!res.ok) throw new Error(`HTTP ${res.status} fetching ${url}`);
      const blob = await res.blob();
      const name = url.split('/').pop() ?? key;
      assignInput(/** @type {'alignments' | 'probes' | 'genome' | 'model'} */ (key), blob, `${name} [synthetic demo]`);
    }
    renderSteps({});
    statusLine.textContent = 'Synthetic demo fixtures ready locally. Click "Run pipeline locally (WASM)".';
  } catch (err) {
    statusLine.className = 'status-line error';
    statusLine.textContent = `Could not load synthetic demo fixtures: ${err instanceof Error ? err.message : String(err)}`;
  }
});

runBtn.addEventListener('click', async () => {
  if (!selectedFiles.alignments || !selectedFiles.probes || !selectedFiles.genome || !selectedFiles.model) return;

  runBtn.disabled = true;
  resultsSection.hidden = true;
  statusLine.className = 'status-line';
  statusLine.textContent = 'Running 5-step Moonwater WASM DAG locally in browser memory...';

  /** @type {Record<string, string>} */
  const stepStates = {};
  renderSteps(stepStates);

  try {
    const result = await runMethylationClassifierPipeline({
      alignments: selectedFiles.alignments,
      probes: selectedFiles.probes,
      genome: selectedFiles.genome,
      model: selectedFiles.model,
      onProgress: (ev) => {
        stepStates[ev.stepId] = `streaming ${ev.port}: ${formatByteCount(ev.bytesProcessed)} / ${formatByteCount(ev.totalBytes)}`;
        renderSteps(stepStates);
      },
    });

    for (const step of result.stepResults) {
      stepStates[step.stepId] = step.streamed
        ? `done (moonwater-stream-v1 · ${formatByteCount(step.outputDigest.bytes)})`
        : `done (moonwater-abi-v2 · ${formatByteCount(step.outputDigest.bytes)})`;
    }
    renderSteps(stepStates);

    lastReceiptJson = result.receiptJson;
    statusLine.className = 'status-line ok';
    statusLine.textContent = `Completed locally: ${result.streamingSteps.length}/${result.stepResults.length} steps streamed via moonwater-stream-v1 · scientificValidation: ${result.summary.scientificValidation}`;

    el('model-meta').textContent = `modelSha256: ${result.summary.modelSha256} · outputActivation: ${result.summary.outputActivation} · sampleCount: ${result.summary.sampleCount} · scientificValidation: ${result.summary.scientificValidation}`;

    resultsTbody.replaceChildren(
      ...result.summary.rows.map((row) => {
        const tr = document.createElement('tr');
        const probPairs = Object.entries(row.probabilities)
          .map(([label, prob]) => `${label}: ${prob}`)
          .join(' | ');
        for (const text of [row.sampleId, row.predictedLabel, row.topProbability ?? 'n/a', probPairs]) {
          const td = document.createElement('td');
          td.textContent = text;
          tr.append(td);
        }
        return tr;
      }),
    );

    el('raw-json').textContent = JSON.stringify(result.predictions, null, 2);
    el('receipt-json').textContent = result.receiptJson.trim();
    el('verify-cmd').textContent =
      'moonwater verify-receipt moonwater-nanopore-methylation-to-mlp-infer-receipt.json \\\n' +
      '  --recipe recipes/nanopore-methylation-to-mlp-infer.json \\\n' +
      '  --input-port alignments=<your.bam> --input-port probes=<your.bed> \\\n' +
      '  --input-port genome=<your.chrom.sizes> --input-port model=<your.safetensors>';
    resultsSection.hidden = false;
  } catch (err) {
    statusLine.className = 'status-line error';
    statusLine.textContent = `Local WASM execution error: ${err instanceof Error ? err.message : String(err)}`;
  } finally {
    refreshReadyState();
  }
});

downloadReceiptBtn.addEventListener('click', () => {
  if (!lastReceiptJson) return;
  const blob = new Blob([lastReceiptJson], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = 'moonwater-nanopore-methylation-to-mlp-infer-receipt.json';
  link.click();
  URL.revokeObjectURL(url);
});

renderSteps({});

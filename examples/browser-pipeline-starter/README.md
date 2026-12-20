# Zero-Upload `@moonwater/wasm` Browser Pipeline Starter

A minimal, copy-pasteable browser portal starter built on [`@moonwater/wasm`](../../packages/moonwater-wasm/README.md) that runs the 5-step Nanopore methylation → frozen-model MLP inference DAG (`recipes/nanopore-methylation-to-mlp-infer.json`) **100% locally in the browser** with zero host imports, zero server uploads, and CLI-identical ADR-0008 SHA-256 provenance receipts.

> **Scientific & Privacy Notice (Constitution Articles 2, 3, & 7):**
> - **Runs 100% locally · Zero uploads:** All selected `.bam`, `.bed`, `.chrom.sizes`, and `.safetensors` files stay on the user's machine and are sliced locally via `File.slice()`.
> - **`scientificValidation: "not-provided"`:** Passing conformance checks and structural DAG compatibility do **not** constitute biological or clinical validation.
> - **Zero clinical weights shipped:** Moonwater never ships clinical or diagnostic model weights. Scientists supply their own frozen `.safetensors` weights and own assay/clinical validation.

---

## Run Locally in 3 Steps

### Option A — Run the included Vite dev server (from this repository)

1. Build `@moonwater/wasm` (already built if `packages/moonwater-wasm/dist/` exists):
   ```bash
   npm --prefix packages/moonwater-wasm run build
   ```
2. Install starter dev tooling and start the local server (`vite.config.mjs` serves the sealed WASM modules and synthetic demo fixtures from `../../web/public/catalog` at `/catalog` under a local-only CSP):
   ```bash
   npm --prefix examples/browser-pipeline-starter install
   npm --prefix examples/browser-pipeline-starter run dev
   ```
3. Open `http://127.0.0.1:5179`, click **Load bundled synthetic demo** (or select your own local `.bam`, `.bed`, `.chrom.sizes`, and `.safetensors` files), click **Run pipeline locally (WASM)**, and download the ADR-0008 provenance receipt.

### Option B — Copy into an existing React, Vue, Svelte, or plain-TS app

1. Install `@moonwater/wasm` in your app and copy [`src/pipeline.mjs`](src/pipeline.mjs) into your source tree (changing the top import to `import { ... } from '@moonwater/wasm'`).
2. Host the 5 sealed `.wasm` files from `web/public/catalog/assets/` on your own static origin (or bundle them offline):
   - `moonwater.bam-mod-pileup/1.0.0/moonwater_bam_mod_pileup_wasm.wasm`
   - `moonwater.bed-slop/1.0.0/moonwater_bed_slop_wasm.wasm`
   - `moonwater.bed-map/1.0.0/moonwater_bed_map_wasm.wasm`
   - `moonwater.bed-sample/1.0.0/moonwater_bed_sample_wasm.wasm`
   - `moonwater.mlp-infer/1.0.0/moonwater_mlp_infer_wasm.wasm`
3. Call `runMethylationClassifierPipeline({ alignments, probes, genome, model, onProgress })` directly with browser `File` objects from `<input type="file">` (label buttons **"Select file"**, never "Upload").

### Zero-install Node 22 verification test

Run the full 5-step real-WASM end-to-end test directly from the repository root with Node 22 (no `npm install` required):

```bash
node --test examples/browser-pipeline-starter/test/starter.test.mjs
```

---

## How `File.slice()` Streaming Works (`moonwater-stream-v1`)

`runMethylationClassifierPipeline` passes raw `File` / `Blob` handles directly into `runMoonwaterRecipe` without calling `await file.arrayBuffer()` upfront:

| Step | Tool | WASM ABI | Host Imports | Memory Behavior |
| --- | --- | --- | --- | --- |
| 1. `pileup` | `moonwater.bam-mod-pileup@1.0.0` | `moonwater-stream-v1` | `0` | Streams BGZF/BAM chunks via `File.slice()` (`1–4 MiB` adaptive chunks) |
| 2. `expand_probes` | `moonwater.bed-slop@1.0.0` | `moonwater-abi-v2` | `0` | Bounded buffered fallback (small probe BED + `.chrom.sizes`) |
| 3. `map_probes` | `moonwater.bed-map@1.0.0` | `moonwater-stream-v1` | `0` | Streams upstream `Blob` handles without duplicating RAM |
| 4. `sample_probes` | `moonwater.bed-sample@1.0.0` | `moonwater-stream-v1` | `0` | Single-pass deterministic Algorithm R reservoir stream |
| 5. `infer_mlp` | `moonwater.mlp-infer@1.0.0` | `moonwater-stream-v1` | `0` | Streams `model` (`.safetensors`) + `features` (`bed_values`) ports |

Chunk size (`chunkBytes`, resolved by `resolveBrowserExecutionProfile()`) is strictly an **execution setting** (Constitution Article 5): changing chunk size never alters predictions, `modelSha256`, or the ADR-0008 SHA-256 receipt.

---

## Swapping In Your Own Trained Model Weights

Export your frozen PyTorch, JAX, or scikit-learn MLP weights as standard HuggingFace `safetensors` (`F32` or `F64` tensors) and update the `infer_mlp.config` block in `PIPELINE_RECIPE` inside [`src/pipeline.mjs`](src/pipeline.mjs):

- **`featureNames`**: ordered CpG probe IDs matching your model's input dimension (extracted from `featureNameColumn` of your probe BED; uncovered probes follow `missingFeaturePolicy`: `"zero"` or `"reject"`).
- **`layers`**: sequence of `linear`, `layer_norm`, `batch_norm`, and `activation` (`relu`, `gelu`, `gelu_tanh`, `sigmoid`, `tanh`) layers referencing exact tensor keys in your `.safetensors` header.
- **`classLabels`** & **`outputActivation`**: class names in logit order and `"softmax"`, `"sigmoid"`, or `"none"`.
- **Probes & genome**: supply your matching probe `.bed` (BED4 with probe IDs in column 4 so `bed-map` appends the called value in column 5) and reference `.chrom.sizes` / `.fa.fai`.

`moonwater.mlp-infer` embeds the exact SHA-256 of the supplied `.safetensors` file as `modelSha256` inside the canonical JSON predictions output.

---

## Chart-Library-Agnostic Output (`formatPredictionSummary`)

`formatPredictionSummary(predictions)` returns a clean, library-agnostic object (`{ modelSha256, outputActivation, classLabels, scientificValidation: "not-provided", rows }`) that pipes straight into any visualization library:

```js
const { predictions, summary } = await runMethylationClassifierPipeline({
  alignments,
  probes,
  genome,
  model,
});

// Flat { sampleId, label, probability } records for Observable Plot / Vega-Lite / Recharts
const bars = summary.rows.flatMap((row) =>
  Object.entries(row.probabilities).map(([label, probability]) => ({
    sampleId: row.sampleId,
    label,
    probability: Number(probability),
  })),
);

// Example 1: Observable Plot
// Plot.barY(bars, { x: 'label', y: 'probability', fill: 'label' }).plot()

// Example 2: Plotly
// Plotly.newPlot('chart', [{
//   type: 'bar',
//   x: bars.map((b) => b.label),
//   y: bars.map((b) => b.probability),
// }])

// Example 3: Vega-Lite spec
// { data: { values: bars }, mark: 'bar', encoding: { x: { field: 'label' }, y: { field: 'probability', type: 'quantitative' } } }

// Example 4: Recharts
// <BarChart data={bars}><XAxis dataKey="label" /><YAxis /><Bar dataKey="probability" /></BarChart>
```

---

## Verifying the Downloaded ADR-0008 Receipt Offline

Every local browser run produces a canonical `schemaVersion: "1"` ADR-0008 recipe receipt (`kind: "recipe"`) with zero timestamps, filenames, or hostnames. Verify it offline byte-for-byte with the native `moonwater` CLI:

```bash
moonwater verify-receipt moonwater-nanopore-methylation-to-mlp-infer-receipt.json \
  --recipe recipes/nanopore-methylation-to-mlp-infer.json \
  --input-port alignments=/path/to/sample.bam \
  --input-port probes=/path/to/probes.bed \
  --input-port genome=/path/to/genome.chrom.sizes \
  --input-port model=/path/to/model.safetensors
```

## License

Dual-licensed under `MIT OR Apache-2.0`.

# `@moonwater/wasm`

Zero-dependency embeddable TypeScript/JavaScript SDK for running sealed [Project Moonwater](https://moonwater.dev) scientific WebAssembly microtools and deterministic DAG recipes in **modern browsers** and **Node 22+**.

## Guarantees

- **Zero runtime dependencies** — pure ESM TypeScript with built-in FIPS 180-4 `IncrementalSha256` (64-bit `BigInt` length padding, safe beyond 4 GiB, no WebCrypto requirement).
- **Zero host imports enforced by default** — `inspectMoonwaterModule` and `runMoonwaterTool` verify `WebAssembly.Module.imports(mod).length === 0` before instantiation and strictly reject modules that declare host imports.
- **Automatic streaming (`moonwater-stream-v1`) with transparent fallback** — streams `File`/`Blob` inputs via `Blob.slice()` (or `Uint8Array.subarray()`) in O(1) RAM when the module exports `moonwater-stream-v1`, and falls back cleanly to `moonwater-abi-v1` / `moonwater-abi-v2` otherwise.
- **Execution-only chunking (Constitution Article 5)** — `chunkBytes` and `resolveBrowserExecutionProfile()` tune memory footprint and progress cadence only; they never alter scientific results or ADR-0008 SHA-256 receipts.
- **CLI-identical provenance receipts (ADR-0008 / ADR-0009 / ADR-0011)** — emits canonical JSON receipts (`schemaVersion: "1"`) verifiable byte-for-byte with `moonwater verify-receipt`.

## Quick Start: Browser (`<input type="file">` Streaming)

```ts
import { runMoonwaterTool } from '@moonwater/wasm';

const wasmBytes = await (await fetch('/catalog/assets/moonwater.seq-stats/1.0.0/moonwater_seq_stats_wasm.wasm')).arrayBuffer();
const file = document.querySelector<HTMLInputElement>('#fastq-file')!.files![0];

const result = await runMoonwaterTool({
  module: wasmBytes,
  tool: { id: 'moonwater.seq-stats', version: '1.0.0' },
  input: file, // streamed via File.slice() in O(1) RAM
  config: { format: 'fastq' },
  onProgress: ({ bytesProcessed, totalBytes }) => console.log(`${bytesProcessed}/${totalBytes} B`),
});

console.log(JSON.parse(result.outputTextPreview!)); // exact scientific summary
console.log(result.receiptJson);                    // canonical ADR-0008 receipt
```

## Quick Start: Node 22+ (Tool & Multi-Sink DAG Recipe)

```ts
import { readFile } from 'node:fs/promises';
import { inspectMoonwaterModule, runMoonwaterRecipe, runMoonwaterTool } from '@moonwater/wasm';

const wasm = await readFile('moonwater_bam_depth_wasm.wasm');
const info = await inspectMoonwaterModule(wasm); // { abiVersion: 2, supportsStreaming: true, streamPortOrder: ['targets', 'alignments'], importCount: 0, ... }

const depth = await runMoonwaterTool({
  module: wasm,
  tool: { id: 'moonwater.bam-depth', version: '1.0.0' },
  inputs: {
    targets: await readFile('targets.bed'),
    alignments: await readFile('sample.bam'),
  },
  config: { minMapq: 0, primaryOnly: true, countDeletions: false, requireBgzfEof: false, chromMismatchPolicy: 'reject', depthThresholds: [1, 10, 20, 30] },
});

const recipeRun = await runMoonwaterRecipe({
  recipe: await readFile('recipes/fastq-qc-bundle.json', 'utf8'),
  resolveModule: (id, ver) => readFile(`catalog/assets/${id}/${ver}/${id.replace(/^moonwater\./, 'moonwater_').replaceAll('-', '_')}_wasm.wasm`),
  inputs: { input: await readFile('reads.fq') },
});
console.log(recipeRun.outputDigest, recipeRun.receiptJson);
```

> **Versioning (`v1.4.0`):** Across all **42** sealed microtools (**32** `moonwater-stream-v1` WASM modules, zero host imports), the 32 Tier A scientific microtools ship at `1.0.0` (`maturity: "released"`). Ten tools (`moonwater.allele-concordance`, `moonwater.bam-chimeric`, `moonwater.bam-filter`, `moonwater.bam-redact`, `moonwater.bam-umi-stats`, `moonwater.bcf-to-vcf`, `moonwater.bed-liftover`, `moonwater.mlp-infer`, `moonwater.mod-pileup-merge`, `moonwater.vcf-to-bcf`) ship at `0.1.0` (`maturity: "experimental"`). `scientificValidation` is `"not-provided"` for all tools and recipes.

## API Overview

- **ABI & Execution**: `inspectMoonwaterModule`, `createMoonwaterStreamSession`, `tryCreateMoonwaterStreamSession`, `runMoonwaterTool`, `encodeMultiInputs`, `MoonwaterWasmError`
- **Streaming Output Sinks & Opt-In OPFS `StageCut` Checkpointing (ADR-0020)**: `StreamOutputSink` (type), `StageCutStore` (type), `createWritableStreamSink`, `createOpfsFileSink`, `createSyncAccessSource`, `createOpfsStageStore`, `createMemoryStageStore`
- **Recipes (DAGs, Lockstep Waves, OPFS `StageCut` Spill & Per-Port `.gz`/BGZF Streaming)**: `runMoonwaterRecipe`
- **Random-Access Genomic Indexing (`Blob.slice()`, 0 runtime deps, ADR-0017 Pillar 5 & ADR-0020)**: `parseFaiIndex`, `sliceFastaBlob`, `parseBaiIndex`, `parseTbiIndex`, `parseCsiIndex`, `parseGenomicIndex`, `parseGenomicRegion`, `sliceIndexedBamBlob`, `sliceIndexedTabixBlob`, `runIndexedVcfNormalize`, `runIndexedBedNuc`
- **Provenance Receipts (ADR-0008 / ADR-0011)**: `buildToolReceipt`, `buildRecipeReceipt`, `parseReceiptJson`, `compareReceiptVerification`
- **Hashing & Canonical JSON**: `IncrementalSha256`, `sha256Hex`, `canonicalJson`, `hexOfBytes`, `isDigest`
- **Execution Profile (ADR-0013)**: `resolveBrowserExecutionProfile`, `clampStreamChunkBytes`, `formatStreamingBadge`, `formatChunkSizeLabel`, `formatByteCount`

## License

Dual-licensed under `MIT OR Apache-2.0`.

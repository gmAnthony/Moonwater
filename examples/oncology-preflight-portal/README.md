# Moonwater Zero-Upload LMIC Oncology Pre-Flight Portal

A copy-pasteable, zero-upload browser portal starter powered by `@moonwater/wasm` (`v1.4.0`), demonstrating three clinical-edge oncology workflows running 100% locally in the browser with **zero host imports** and **zero bytes uploaded**:

1. **Targeted Somatic Panel & Tumor–Normal Pre-Flight Gate (`moonwater.somatic-panel-tumor-normal-qc@0.1.0`):**
   - Streams local Tumor and Normal BAMs against the ordered panel BED and biallelic fingerprinting SNP VCF via `moonwater-stream-v1` (`File.slice()` in O(1) RAM).
   - Supports optional **`.bai` / `.csi` random-access region pre-slicing** (`sliceIndexedBamBlob`) so a technician can inspect a single actionable locus (e.g., *TP53* `chr17:7668402-7687550`) from a multi-GB BAM in milliseconds.
   - Reports on-target read %, clinical depth floors (`100x` / `250x` / `500x`), explicit **exon drop-out intervals**, **FFPE `C>T` / `8-oxoG` strand-bias sites**, and **LOH-aware Tumor–Normal sample identity** (`matched` vs. `swapped_or_unrelated`) with a downloadable ADR-0008 SHA-256 provenance receipt.
2. **Local BAM PHI Redaction (`moonwater.bam-redact@0.1.0`):**
   - Scrubs `@RG`, `@PG`, `@CO` headers, read names, sequences, and non-structural aux tags locally in O(1) RAM using a deterministic `SplitMix64` seed so failing clinical BAMs can be exported safely for engineering debugging.
3. **Real-Time Intraoperative Nanopore Methylation Stream (`moonwater.nanopore-intraoperative-methylation-step@0.1.0`):**
   - Accumulates sequential Nanopore BAM batches through `bam-mod-pileup` → `mod-pileup-merge` (exact commutative monoid) → `bed-map` → `mlp-infer` (sparse `{-1, 0, +1}` bipolar CpG encoding, calibrated temperature, and explicit abstention gates).

> **Honest Validation Boundary (Constitution Articles 2 & 7):** All tools, recipes, and synthetic demo fixtures ship with `scientificValidation: "not-provided"` and **zero clinical model weights**. Clinical validation, assay thresholds, and diagnostic decisions belong strictly to the laboratory.

## Quick Start (Offline from Repository Checkout)

```bash
# 1. Build @moonwater/wasm once from the repo root
web/node_modules/.bin/tsc -p packages/moonwater-wasm/tsconfig.json

# 2. Type-check and run the automated Node 22 test suite
web/node_modules/.bin/tsc --noEmit -p examples/oncology-preflight-portal/tsconfig.json
node --test examples/oncology-preflight-portal/test/portal.test.mjs

# 3. Launch the local zero-upload dev server (http://127.0.0.1:5180)
cd examples/oncology-preflight-portal
npm run dev
```

## License

Dual-licensed under `MIT OR Apache-2.0`.

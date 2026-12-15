# Project Moonwater — End-to-End Real-World Genomics Proof Points

> **Scientific & Validation Scope Notice (Constitution Article 2):**
> **Research & Component Conformance Demonstration Only (`scientificValidation: "not-provided"`).**
> Exact numerical parity with `bedtools`, `samtools`, `bcftools`, and independent Python reference implementations demonstrates deterministic implementation conformance and cross-target (Native CLI == WebAssembly) reproducibility. It does **not** establish biological or clinical assay validation. Zero patient/PHI data and zero clinical model weights are shipped.

This self-contained, zero-dependency proof-point kit lets a practicing bioinformatician evaluate Project Moonwater end-to-end in ~5 seconds across **two realistic genomics workflows**:

1. **Proof Point A — Clinical Panel BAM + VCF QC (`recipes/clinical-panel-bam-vcf-qc.json`, all 6 steps `1.0.0` `released`)**:
   Unsorted UCSC-headered gene-panel BED (`bed-merge`) fanned into per-base BAM coverage depth (`bam-depth`) alongside Tan et al. indel left-alignment/parsimony (`vcf-normalize`), PASS/biallelic/QUAL>=30 filtering (`vcf-filter`), REF-span on-target intersection (`vcf-bed-intersect`), and variant summary statistics (`vcf-stats`) — compared live against `sort` + `bedtools merge` + `samtools depth` + `bcftools norm` + `bcftools view` + `bcftools stats`.
2. **Proof Point B — Zero-Upload Nanopore Methylation → Frozen-Model MLP Classification (`recipes/nanopore-methylation-to-mlp-infer.json`, 4 Tier A `1.0.0` steps + `moonwater.mlp-infer@0.1.0` `experimental`)**:
   1,024 CpG probes across `chr1`–`chr22` (`grch38` autosome lengths), realistic BGZF BAM with Dorado-style SAMv1 §1.7 `MM`/`ML` 5mC+5hmC tags (`bam-mod-pileup`), ±25 bp window expansion (`bed-slop`), exact rational `>= 0.5` calling (`bed-map`), deterministic reservoir sampling (`bed-sample`), and frozen-model F32 `safetensors` MLP inference (`1024 -> 64 -> 4`, `Linear + LayerNorm + GELU + Linear + Softmax`, synthetic non-clinical demo weights) — compared live against an independent `samtools view` + pure-Python IEEE-754 `f64` reference pipeline.

Both proof points are then executed through **`@moonwater/wasm`** (`runMoonwaterRecipe`) using raw `Blob` handles (`File.slice()` / `Blob.slice()` `moonwater-stream-v1` streaming, `0` host imports across all 11 sealed `.wasm` modules) to prove **byte-for-byte Native CLI == WebAssembly output and ADR-0008 provenance receipt identity**.

---

## Side-by-Side Measured Comparison

Measured on this repository's Linux x86_64 environment (`target/debug/moonwater` v1.1.0, `bedtools` v2.31.1, `samtools` 1.19.2, `bcftools` 1.19, Node 22, sealed release `.wasm` modules from `web/public/catalog/assets/`):

| Dimension | Legacy Unix Stack / Python Reference | Moonwater Native CLI (`moonwater run-recipe`) | Moonwater `@moonwater/wasm` (Zero-Upload Local) |
| --- | --- | --- | --- |
| **Proof Point A: Subprocesses / Temp Files** | 7 subprocesses (`sort`, `bedtools`, `samtools`, 4× `bcftools`), 9 intermediate files (incl. `.fai`) | **1 command**, **0 intermediate temp files** (in-process bounded pipes) | **1 `runMoonwaterRecipe` call**, **0 remote transfers**, `Blob.slice()` streaming |
| **Proof Point A: `panel_depth` Parity** | `6` merged exons, `410 bp`, mean `15.024390x` (`>=1x`: `390`, `>=10x`: `310`, `>=20x`: `90`, `>=30x`: `60`) | **Exact integer & 6-decimal match** across all 6 exons & 4 thresholds | **Byte-for-byte identical** to Native CLI (`2,382 B` JSON bundle) |
| **Proof Point A: `variant_qc` Parity** | `9` PASS on-target sites (`5` SNPs [`Ts=3`/`Tv=2`], `3` indels, `1` MNP) | **Exact match** across all counters (incl. homopolymer left-alignment & padded indel trim) | **Byte-for-byte identical** to Native CLI |
| **Proof Point A: Silent Failure Traps** | Default `bcftools view -T` drops exon-boundary deletion (`8` vs `9`); `bcftools view -R` on Ensembl BED exits `0` with `0` variants | Keeps exon-boundary deletion via REF-span overlap; **fails closed exit `2` (`chrom_naming_mismatch`, `0` leaked bytes)** | Same fail-closed contracts & exact error semantics in WASM |
| **Proof Point A: Streaming & Host Imports** | N/A (local Unix processes) | Streaming in-process DAG pipes | **4/6 steps streamed** (`moonwater-stream-v1`, 2 waves), **`0` host imports** |
| **Proof Point B: 1,024-Probe Methylation → MLP** | `samtools view` + Python `f64` oracle: `Subtype_B` (`0.999755`, 973/1,024 covered, 51 zero-filled) | **100% class match** (`Subtype_B`), **max \|ΔP\| = `3.97e-07` (`<= 1e-6`)**, embedded `modelSha256` | **Byte-for-byte identical** to Native CLI (`442 B` JSON), **4/5 steps streamed** (`moonwater-stream-v1`, 2 waves), **`0` host imports** |
| **Cryptographic Provenance** | None built-in (ad-hoc shell logs) | **1 canonical ADR-0008 SHA-256 receipt**, verified offline via `moonwater verify-receipt` | **Byte-for-byte identical ADR-0008 receipt**, verified offline via native `moonwater verify-receipt` |

---

## Quick 2-Command Reproduction

From the repository root (requires Python 3.10+, Node 22+, `bedtools`, `samtools`, `bcftools`, `bgzip`, and `target/debug/moonwater` built via `cargo build --locked -p moonwater-cli --bin moonwater`):

```bash
# 1. Run Proof Points A & B (Legacy Unix / Python reference vs. Moonwater Native CLI + ADR-0008 verification)
python3 examples/proof-point-end-to-end/run_proof_point.py

# 2. Verify Native CLI == @moonwater/wasm byte-for-byte output & receipt parity (Blob.slice() streaming, 0 host imports)
node examples/proof-point-end-to-end/verify_browser_wasm_parity.mjs
```

To run the automated `node:test` verification suite (which also checks Constitution Article 5 `--chunk-bytes 256` chunk-size invariance and `--giab-dir` mode):

```bash
node --test examples/proof-point-end-to-end/test/proof_point.test.mjs
```

### Persisting Artifacts & JSON Reports

Both scripts support persisting generated datasets, receipts, and machine-readable JSON summaries:

```bash
python3 examples/proof-point-end-to-end/run_proof_point.py \
  --out-dir /tmp/moonwater-proof-point \
  --json /tmp/moonwater-proof-point/cli-report.json

node examples/proof-point-end-to-end/verify_browser_wasm_parity.mjs \
  --inputs-dir /tmp/moonwater-proof-point \
  --json /tmp/moonwater-proof-point/wasm-parity-report.json
```

---

## Running Proof Point A on Real NIST GIAB HG002 CMRG Data (`--giab-dir`)

To run Proof Point A against the real public **NIST GIAB HG002 GRCh38 CMRG v1.00** small-variant benchmark (273 medically relevant challenging genes; public open-consent benchmark, zero PHI):

```bash
# 1. Opt-in download of the real NIST GIAB HG002 CMRG VCF + high-confidence BED (~1.2 MB total)
python3 validation/differential/fetch_public_corpus.py \
  --dataset giab-hg002-cmrg-vcf \
  --dataset giab-hg002-cmrg-bed \
  --out-dir /tmp/moonwater-giab

# 2. Run Proof Point A + real-data GIAB parity (Moonwater clinical-panel-vcf-qc vs. bedtools + bcftools)
python3 examples/proof-point-end-to-end/run_proof_point.py \
  --giab-dir /tmp/moonwater-giab
```

This runs `recipes/clinical-panel-vcf-qc.json` on the downloaded `giab_hg002_cmrg.vcf` and `giab_hg002_cmrg.bed`, asserts exact numerical parity (`recordCount`, `snpCount`, `indelCount`, `mnpCount`, `tsCount`, `tvCount`) against `bedtools merge` + `bcftools view -f PASS -m2 -M2 -i 'QUAL>=30'` + `bcftools view -T --targets-overlap 1` + `bcftools stats`, verifies the ADR-0008 receipt offline, and demonstrates fail-closed `chrom_naming_mismatch` rejection on Ensembl-renamed regions.

---

## What Each Script Verifies

| File | Role |
| --- | --- |
| [`run_proof_point.py`](run_proof_point.py) | Zero-dependency Python 3.10+ stdlib runner generating deterministic zero-PHI datasets for Proof Points A & B, running legacy `bedtools`/`samtools`/`bcftools` and independent `samtools view` + Python `f64` oracles side-by-side with `moonwater run-recipe` + `moonwater verify-receipt`, and checking silent bioinformatics traps. |
| [`verify_browser_wasm_parity.mjs`](verify_browser_wasm_parity.mjs) | Zero-dependency Node 22+ ESM verifier executing both recipes locally through `@moonwater/wasm` with `Blob` handles (`Blob.slice()` / `moonwater-stream-v1`) and sealed `.wasm` modules (`0` host imports), asserting byte-for-byte output + ADR-0008 receipt identity against the native CLI and verifying the WASM receipts offline with native `moonwater verify-receipt`. |
| [`test/proof_point.test.mjs`](test/proof_point.test.mjs) | `node:test` integration test covering both runners, Constitution Article 5 chunk-size invariance (`--chunk-bytes 256`), and `--giab-dir` execution. |

---

## License

Dual-licensed under `MIT OR Apache-2.0`.

---
name: moonwater
description: Discover, validate, run, compose, and copy zero-dependency Project Moonwater bioinformatics microtools via the unified `moonwater` CLI.
---

# Using Project Moonwater (`v1.7.0`)

Project Moonwater supplies zero-dependency, `#![forbid(unsafe_code)]`,
dual-licensed (`MIT OR Apache-2.0`) Rust bioinformatics microtools with exact
scientific contracts and analytical Big-O complexity bounds. Under ADR-0015–ADR-0024,
all **42 / 42 microtools and 16 / 16 curated recipes are frozen at `1.0.0`
(`maturity: "released"`, `0` `experimental`)** (zero clinical model weights
shipped with `moonwater.mlp-infer@1.0.0`). All 42 microtools and 16 recipes
declare `scientificValidation: "not-provided"`.

Always invoke Moonwater through the unified `moonwater` CLI (including `doctor`,
`--version`, `faidx`, `slice` for pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` random
access, `--decompress-port <port>=gzip`, `--reference-fai` for GRCh38-safe
reference streaming, `compile-recipe`, and the offline `mcp` stdio server), via
the zero-third-party composite GitHub Action (`uses: gmAnthony/Moonwater@v1.7.0`),
or copy a tool's source directly into the target project rather than guessing
flags or re-implementing parsers ad hoc.

## 1. Discover available tools, health-check & schemas

Check version and offline health (`doctor` verifies the embedded catalog, NIST
FIPS 180-4 SHA-256 vectors, and an in-memory `seq-stats` receipt round-trip
with zero hostnames, paths, timestamps, or env reads):

```bash
moonwater --version
moonwater doctor --json
```

Run `list --json` first (or fetch `https://moonwater.dev/llms.txt` /
`https://moonwater.dev/catalog/snapshot.json` when working without a local
checkout) to inspect all built-in tools, ports, streaming ABIs, defaults,
placement `dataFlow` profiles, and time/space complexity:

```bash
moonwater list --json
```

Inspect one tool's full contract (including `configSchema`, `resolvedDefaults`,
`complexity`, `dataFlow`, and examples) across all 42 built-in microtools:

```bash
moonwater describe moonwater.allele-concordance --json
moonwater describe moonwater.bam-allele-counts --json
moonwater describe moonwater.bam-chimeric --json
moonwater describe moonwater.bam-depth --json
moonwater describe moonwater.bam-filter --json
moonwater describe moonwater.bam-mod-pileup --json
moonwater describe moonwater.bam-redact --json
moonwater describe moonwater.bam-stats --json
moonwater describe moonwater.bam-umi-stats --json
moonwater describe moonwater.bcf-to-vcf --json
moonwater describe moonwater.bed-complement --json
moonwater describe moonwater.bed-intersect --json
moonwater describe moonwater.bed-liftover --json
moonwater describe moonwater.bed-map --json
moonwater describe moonwater.bed-merge --json
moonwater describe moonwater.bed-nuc --json
moonwater describe moonwater.bed-sample --json
moonwater describe moonwater.bed-slop --json
moonwater describe moonwater.bed-stats --json
moonwater describe moonwater.bed-windows --json
moonwater describe moonwater.bgzf-compress --json
moonwater describe moonwater.chrom-rename --json
moonwater describe moonwater.fastq-pair-check --json
moonwater describe moonwater.gff-stats --json
moonwater describe moonwater.gff-to-bed --json
moonwater describe moonwater.gzip-decompress --json
moonwater describe moonwater.mlp-infer --json
moonwater describe moonwater.mod-pileup-merge --json
moonwater describe moonwater.redact --json
moonwater describe moonwater.seq-detect --json
moonwater describe moonwater.seq-filter --json
moonwater describe moonwater.seq-kmer --json
moonwater describe moonwater.seq-qual --json
moonwater describe moonwater.seq-revcomp --json
moonwater describe moonwater.seq-stats --json
moonwater describe moonwater.seq-trim --json
moonwater describe moonwater.vcf-bed-intersect --json
moonwater describe moonwater.vcf-concordance --json
moonwater describe moonwater.vcf-filter --json
moonwater describe moonwater.vcf-normalize --json
moonwater describe moonwater.vcf-stats --json
moonwater describe moonwater.vcf-to-bcf --json
```

## 2. Run a microtool using its exact JSON config

Never guess CLI flags—construct the exact JSON object declared in
`configSchema` and pass it via `--config` (or `--config-file`). For
single-input tools, an optional trailing positional `[FILE]` binds
`--input <FILE>`, and `--echo-config` prints the resolved canonical JSON
config notice to stderr without altering stdout or receipts.

Six explicit, zero-guessing single-file shortcuts share the exact `run` and
`--receipt` code path (`--format` remains required on `seq-stats` and
`gff-stats`):

```bash
moonwater seq-stats --format fastq --echo-config reads.fq --receipt reads.receipt.json
moonwater bam-stats --require-bgzf-eof alignments.bam --receipt bam.receipt.json
moonwater vcf-stats --include-sv-breakdown calls.vcf --receipt vcf.receipt.json
moonwater bed-stats targets.bed
moonwater gff-stats --format gff3 genes.gff3
moonwater seq-detect unknown.seq
```

Full `moonwater run` examples:

```bash
# Compute exact streaming SAMv1 BAM alignment summary (samtools flagstat/idxstats parity, ADR-0012 Option 2A)
moonwater run moonwater.bam-stats \
  --config '{"requireBgzfEof":false}' \
  --input alignments.bam

# Compute exact streaming SAMv1 BAM UMI (RX/MI) family-size & duplication QC (ADR-0019, v1.0.0 released under ADR-0023)
moonwater run moonwater.bam-umi-stats \
  --config '{"umiTag":"RX","groupBy":"tag_only","minMapq":0,"primaryOnly":true,"excludeUnmapped":false,"requireBgzfEof":false}' \
  --input umi_tagged.bam

# Decode binary GA4GH BCFv2.2 to plain-text VCF 4.x (ADR-0019, v1.0.0 released under ADR-0023)
moonwater run moonwater.bcf-to-vcf \
  --config '{"stripIdxAttributes":true,"requireBgzfEof":false}' \
  --input calls.bcf \
  --output calls.vcf

# Encode plain-text VCF 4.x into BGZF-compressed GA4GH BCFv2.2 (ADR-0019, v1.0.0 released under ADR-0023)
moonwater run moonwater.vcf-to-bcf \
  --config '{"compressionLevel":6}' \
  --input calls.vcf \
  --output calls.bcf

# Compute exact streaming SAMv1 §1.7 MM/ML BAM base-modification pileup (5mC or combined 5mC+5hmC)
moonwater run moonwater.bam-mod-pileup \
  --config '{"base":"C","modCodes":["m","h"],"minMapq":0,"primaryOnly":true,"minModProbByte":128,"maxUnmodProbByte":127,"minValidCov":1,"requireBgzfEof":false}' \
  --input mod_alignments.bam \
  --output mod_pileup.bed

# Deterministically compress bytes into SAMv1 BGZF or single-member RFC 1952 gzip (ADR-0012 Option 1A)
moonwater run moonwater.bgzf-compress \
  --config '{"format":"bgzf","compressionLevel":6}' \
  --input variants.vcf \
  --output variants.vcf.bgz

# Decompress RFC 1952 gzip or multi-member BGZF at the I/O boundary (ADR-0004)
moonwater run moonwater.gzip-decompress \
  --config '{}' \
  --input reads.fq.gz \
  --output reads.fq

# Deterministically redact FASTA/FASTQ/BED/VCF bug reproducers (non-cryptographic; explicit format + seed)
moonwater run moonwater.redact \
  --config '{"format":"vcf","seed":42,"chromPolicy":"pseudonymize","coordinateShift":"random_offset","infoPolicy":"clear"}' \
  --input sensitive.vcf \
  --output redacted.vcf

# Tile a .chrom.sizes or .fa.fai genome into fixed or sliding BED3/BED4 windows (bedtools makewindows parity)
moonwater run moonwater.bed-windows \
  --config '{"windowSize":10000,"stepSize":10000,"minWindowSize":1,"emitName":true}' \
  --input hg38.chrom.sizes \
  --output windows.bed

# Sort and merge BED3+ genomic intervals
moonwater run moonwater.bed-merge \
  --config '{"distance":0}' \
  --input intervals.bed \
  --output merged.bed

# Deterministically reservoir-sample BED3+ intervals without replacement (Algorithm R + SplitMix64)
moonwater run moonwater.bed-sample \
  --config '{"sampleSize":1000,"seed":42,"order":"input","whenFewer":"keep_all"}' \
  --input probes.bed \
  --output sampled.bed

# Compute exact genome-wide and per-chromosome BED3+ statistics
moonwater run moonwater.bed-stats \
  --config '{}' \
  --input intervals.bed

# Compute exact GFF3/GTF annotation summary statistics (explicit format required)
moonwater run moonwater.gff-stats \
  --config '{"format":"gff3"}' \
  --input genes.gff3

# Project GFF3/GTF features into exact 0-based half-open BED3 or BED6 intervals
moonwater run moonwater.gff-to-bed \
  --config '{"format":"gff3","featureType":"exon","bedColumns":6,"nameAttribute":"ID"}' \
  --input genes.gff3 \
  --output exons.bed

# Stream-filter plain-text VCF 4.x records (exact decimal QUAL, strict site variantType)
moonwater run moonwater.vcf-filter \
  --config '{"passOnly":true,"biallelicOnly":true,"variantType":"all","minQual":30,"missingQualPolicy":"drop","chrom":""}' \
  --input variants.vcf \
  --output filtered.vcf

# Compute exact streaming genome-wide and per-chromosome VCF 4.x variant statistics
moonwater run moonwater.vcf-stats \
  --config '{}' \
  --input variants.vcf

# Detect unknown input format before choosing downstream config
moonwater run moonwater.seq-detect \
  --config '{}' \
  --input unknown.fa

moonwater run moonwater.seq-stats \
  --config '{"format":"fasta"}' \
  --input sample.fa

moonwater run moonwater.seq-qual \
  --config '{"encoding":"phred33"}' \
  --input reads.fq

moonwater run moonwater.seq-filter \
  --config '{"format":"fastq","minLength":50,"maxLength":1000000000,"maxNBases":2,"lineWidth":0}' \
  --input reads.fq \
  --output filtered.fq

moonwater run moonwater.seq-trim \
  --config '{"phredOffset":33,"adapter3Prime":"AGATCGGAAG","adapterMinOverlap":5,"qualityTrimMode":"mott","qualityThreshold":20,"minLength":30}' \
  --input reads.fq \
  --output trimmed.fq

moonwater run moonwater.seq-revcomp \
  --config '{"format":"fasta","alphabet":"dna","unknownBytePolicy":"reject","lineWidth":0}' \
  --input contigs.fa \
  --output revcomp.fa

moonwater run moonwater.seq-kmer \
  --config '{"format":"fasta","alphabet":"dna","k":21,"canonical":true,"ambiguousBasePolicy":"skip","minCount":1}' \
  --input contigs.fa
```

### Multi-input microtools (`--input-port`, ADR-0007 / `moonwater-abi-v2`)

Seventeen built-in microtools accept two named input ports via repeatable
`--input-port <name>=<path>` (at most one port may be `-` for stdin):

```bash
# Liftover plain-text BED3+ intervals across UCSC .chain files (exact u128 minMatch, BED6 strand flip; ADR-0019, v1.0.0 released under ADR-0023)
moonwater run moonwater.bed-liftover \
  --config '{"minMatch":"0.95","unmappedPolicy":"drop","multipleMatchPolicy":"highest_chain_score","chromMismatchPolicy":"reject","preserveExtraColumns":true}' \
  --input-port chains=hg19ToHg38.chain \
  --input-port intervals=targets_hg19.bed \
  --output targets_hg38.bed

# Run deterministic frozen-model MLP inference over HuggingFace safetensors (F32/F64, TSV or bed_values; ADR-0014 Option 3A)
moonwater run moonwater.mlp-infer \
  --config '{"format":"tsv","layers":[{"type":"linear","weight":"fc1.weight","bias":"fc1.bias"},{"type":"activation","fn":"relu"},{"type":"linear","weight":"fc2.weight","bias":"fc2.bias"}],"outputActivation":"softmax"}' \
  --input-port model=weights.safetensors \
  --input-port features=samples.tsv

# Compute exact streaming SAMv1 BAM allele read counts & B-allele frequency across VCF 4.x SNP sites
moonwater run moonwater.bam-allele-counts \
  --config '{"minMapq":20,"minBaseq":13,"primaryOnly":true,"nonSnpPolicy":"reject","chromMismatchPolicy":"reject","requireBgzfEof":false}' \
  --input-port alignments=sample.bam \
  --input-port sites=snps.vcf

# Compute exact streaming SAMv1 BAM per-base coverage depth across BED3+ clinical panel targets
moonwater run moonwater.bam-depth \
  --config '{"minMapq":0,"primaryOnly":true,"countDeletions":false,"depthThresholds":[1,10,20,30],"chromMismatchPolicy":"reject","requireBgzfEof":false}' \
  --input-port alignments=sample.bam \
  --input-port targets=panel.bed

# Audit paired-end R1/R2 FASTQ synchronization in single-pass O(L_max) RAM
moonwater run moonwater.fastq-pair-check \
  --config '{"idMatching":"illumina","mismatchPolicy":"report"}' \
  --input-port r1=reads_R1.fq \
  --input-port r2=reads_R2.fq

# Intersect or overlap-filter two unsorted BED3+ streams
moonwater run moonwater.bed-intersect \
  --config '{"mode":"intersect"}' \
  --input-port a=peaks.bed \
  --input-port b=panel.bed \
  --output overlap.bed

# Map and aggregate exact base-10 numeric BED4+ values onto BED3+ target windows
moonwater run moonwater.bed-map \
  --config '{"operation":"threshold_call","valueColumn":4,"callThreshold":"0.5","emptyValue":".","dropEmpty":true,"chromMismatchPolicy":"reject"}' \
  --input-port targets=probes.bed \
  --input-port values=mod_pileup.bed \
  --output probe_calls.bed

# Compute exact GC/AT content and per-base counts across BED3+ intervals against a reference FASTA (bedtools nuc parity)
moonwater run moonwater.bed-nuc \
  --config '{"gcDenominator":"total","chromMismatchPolicy":"reject"}' \
  --input-port intervals=windows.bed \
  --input-port reference=genome.fa \
  --output windows_nuc.tsv

# Compute exact genomic complement [0, L_c) \ union(intervals_c) against .chrom.sizes or .fa.fai
moonwater run moonwater.bed-complement \
  --config '{"chromOrder":"genome","chromMismatchPolicy":"reject"}' \
  --input-port intervals=peaks.bed \
  --input-port genome=hg38.chrom.sizes \
  --output uncovered.bed

# Stream-extend BED3+ intervals clamped to [0, L_c] (with optional fail-closed strand-aware 5'/3' slop)
moonwater run moonwater.bed-slop \
  --config '{"left":100,"right":250,"strandAware":true,"chromMismatchPolicy":"reject"}' \
  --input-port intervals=genes.bed \
  --input-port genome=hg38.chrom.sizes \
  --output padded.bed

# Harmonize UCSC/Ensembl/RefSeq contig names across BED3+, VCF 4.x, GFF3/GTF, or .chrom.sizes/.fa.fai
moonwater run moonwater.chrom-rename \
  --config '{"format":"vcf","unmappedPolicy":"reject"}' \
  --input-port input=sample.vcf \
  --input-port aliases=ucsc_to_ensembl.tsv \
  --output renamed.vcf

# Filter VCF 4.x variants against BED3+ panel regions (rejects silent chr1 vs 1 mismatch by default)
moonwater run moonwater.vcf-bed-intersect \
  --config '{"mode":"keep","chromMismatchPolicy":"reject"}' \
  --input-port variants=sample.vcf \
  --input-port regions=panel.bed \
  --output on_target.vcf

# Left-align and parsimoniously normalize VCF 4.x indels/MNPs against a reference FASTA (Tan et al. 2015)
moonwater run moonwater.vcf-normalize \
  --config '{"refMismatchPolicy":"reject","chromMismatchPolicy":"reject"}' \
  --input-port variants=sample.vcf \
  --input-port reference=genome.fa \
  --output normalized.vcf

# Compute exact site/allele and single-sample genotype concordance between truth and query VCFs
moonwater run moonwater.vcf-concordance \
  --config '{"matchMode":"exact_allele","passOnly":false,"compareGenotypes":true,"sampleIndex":0,"phaseSensitive":false,"chromMismatchPolicy":"reject"}' \
  --input-port truth=truth.vcf \
  --input-port query=query.vcf
```

### Opt-in boundary decompression (`--decompress gzip`)

Plain-text microtools and single-input `run-recipe` never silently auto-guess
compressed inputs. Pass `--decompress gzip` explicitly to decompress
single-member RFC 1952 gzip, multi-member gzip, or BGZF streams at the CLI I/O
boundary (bounded by `--max-output-bytes` as a decompression-bomb guard):

```bash
moonwater run moonwater.vcf-stats \
  --config '{}' \
  --decompress gzip \
  --max-output-bytes 268435456 \
  --input variants.vcf.gz
```

Combining `--decompress gzip` with `moonwater.gzip-decompress` or specifying an
unsupported codec exits with code `3` (`invalid_config`).

### Execution settings & deterministic parallelism (`--threads`)

- **Resource ceilings:** `--max-input-bytes`, `--max-record-bytes`,
  `--max-line-bytes`, `--max-records`, `--max-distinct-kmers`,
  `--max-leading-empty-lines`, `--max-output-bytes`, and
  `--max-decompressed-bytes` bound memory and work without altering scientific
  results.
- **Deterministic multi-threading (ADR-0006, ADR-0017, ADR-0019):** `--threads <N>`
  (`N >= 1`, default `1`; never auto-detects host CPU count) is strictly an
  execution setting on `moonwater run` and `moonwater run-recipe`, supported
  across **19** microtools (8 sequence/variant tools: `seq-kmer`, `seq-revcomp`,
  `seq-stats`, `seq-qual`, `seq-filter`, `seq-trim`, `vcf-stats`, `vcf-filter`;
  plus `bgzf-compress`, `bcf-to-vcf`, `vcf-to-bcf`, and all 8 `bam-*` tools
  including `bam-umi-stats` via parallel BGZF) and recipes containing them.
  Outputs and error reports are bit-for-bit identical to `--threads 1`. Passing
  `--threads 0` exits with code `3` (`invalid_config`).

```bash
moonwater run moonwater.seq-trim \
  --threads 4 \
  --config '{"phredOffset":33,"adapter3Prime":"AGATCGGAAG","qualityTrimMode":"mott","qualityThreshold":20,"minLength":30}' \
  --input reads.fq \
  --output trimmed.fq
```

## 3. Validate and run linear, fan-out, & multi-port DAG recipes in-process

Validate pinned versions, step configs, and port type + semantic-contract
compatibility before running on large inputs. `run-recipe` executes linear
stages (ADR-0005), 1-to-N single-pass fan-out ("tee") recipes (ADR-0009,
emitting a single canonical JSON bundle), and multi-port acyclic DAG recipes
(ADR-0011, binding external ports via repeatable `--input-port <name>=<path>`)
concurrently in-process over bounded edge pipes (zero temp files), and accepts
`--decompress gzip` (single-input recipes), `--threads <N>`, and
`--receipt <FILE>`:

```bash
moonwater check-recipe recipes/bed-merge-and-stats.json --json
moonwater run-recipe recipes/bed-merge-and-stats.json --input intervals.bed

moonwater check-recipe recipes/filter-and-stats.json --json
moonwater run-recipe recipes/filter-and-stats.json --input contigs.fa

moonwater check-recipe recipes/filter-revcomp-stats.json --json
moonwater run-recipe recipes/filter-revcomp-stats.json --input contigs.fa

moonwater check-recipe recipes/filter-and-kmer.json --json
moonwater run-recipe recipes/filter-and-kmer.json --input contigs.fa

moonwater check-recipe recipes/fastq-qc-bundle.json --json
moonwater run-recipe recipes/fastq-qc-bundle.json --input reads.fq

moonwater check-recipe recipes/vcf-filter-and-stats.json --json
moonwater run-recipe recipes/vcf-filter-and-stats.json --input variants.vcf

# Multi-port DAG recipes (ADR-0011): pass repeatable --input-port bindings
moonwater check-recipe recipes/clinical-panel-vcf-qc.json --json
moonwater run-recipe recipes/clinical-panel-vcf-qc.json \
  --input-port variants=sample.vcf \
  --input-port panel=panel.bed

moonwater check-recipe recipes/gff-exon-panel-vcf-stats.json --json
moonwater run-recipe recipes/gff-exon-panel-vcf-stats.json \
  --input-port annotations=genes.gff3 \
  --input-port variants=sample.vcf

moonwater check-recipe recipes/nanopore-methylation-probe-prep.json --json
moonwater run-recipe recipes/nanopore-methylation-probe-prep.json \
  --input-port alignments=mod_alignments.bam \
  --input-port probes=probes.bed \
  --input-port genome=hg38.chrom.sizes

moonwater check-recipe recipes/nanopore-methylation-to-mlp-infer.json --json
moonwater run-recipe recipes/nanopore-methylation-to-mlp-infer.json \
  --input-port alignments=mod_alignments.bam \
  --input-port probes=probes.bed \
  --input-port genome=hg38.chrom.sizes \
  --input-port model=classifier.safetensors

moonwater check-recipe recipes/clinical-panel-bam-vcf-qc.json --json
moonwater run-recipe recipes/clinical-panel-bam-vcf-qc.json \
  --input-port alignments=sample.bam \
  --input-port variants=sample.vcf \
  --input-port panel=panel.bed \
  --input-port reference=genome.fa
```

Note: structural/contract compatibility (`"composition":"compatible"`) does
**not** imply whole-workflow scientific validation (`"scientificValidation":"not-provided"`).

### Self-certifying execution provenance receipts (`--receipt` & `verify-receipt`)

Pass `--receipt <FILE>` to `moonwater run` (single-input or multi-input
`--input-port`) or `moonwater run-recipe` (single-input or multi-port DAG) to
emit a canonical, content-addressed SHA-256 provenance receipt
(`schemaVersion: "1"`, ADR-0008) after execution succeeds (never written on
failure). Receipts exclude execution settings (`--threads`, memory limits),
timestamps, hostnames, and file paths—so they are privacy-safe and verify
identically across thread counts, platforms, and the browser WASM workbench at
[moonwater.dev](https://moonwater.dev):

```bash
# Generate a receipt for a microtool run (raw bytes hashed before --decompress gzip)
moonwater run moonwater.seq-stats \
  --config '{"format":"fasta"}' \
  --threads 1 \
  --input contigs.fa \
  --output stats.json \
  --receipt stats.receipt.json

# Verify offline at any thread count against inputs and existing output artifact
moonwater verify-receipt stats.receipt.json \
  --input contigs.fa \
  --output stats.json \
  --threads 4 \
  --json

# Generate and verify a receipt for a multi-port DAG recipe
moonwater run-recipe recipes/clinical-panel-vcf-qc.json \
  --input-port variants=sample.vcf \
  --input-port panel=panel.bed \
  --output panel-qc.json \
  --receipt panel-qc.receipt.json

moonwater verify-receipt panel-qc.receipt.json \
  --recipe recipes/clinical-panel-vcf-qc.json \
  --input-port variants=sample.vcf \
  --input-port panel=panel.bed \
  --output panel-qc.json \
  --json
```

For multi-input tools (`moonwater.allele-concordance`,
`moonwater.bam-allele-counts`, `moonwater.bam-chimeric`, `moonwater.bam-depth`,
`moonwater.bed-complement`, `moonwater.bed-intersect`, `moonwater.bed-liftover`,
`moonwater.bed-map`, `moonwater.bed-nuc`, `moonwater.bed-slop`,
`moonwater.chrom-rename`, `moonwater.fastq-pair-check`, `moonwater.mlp-infer`,
`moonwater.mod-pileup-merge`, `moonwater.vcf-bed-intersect`,
`moonwater.vcf-concordance`, `moonwater.vcf-normalize`) and multi-port DAG
recipes, pass the same `--input-port <NAME>=<PATH>` bindings to `verify-receipt`.
Any input, recipe, output, or receipt tampering exits with code `2` and
`"kind":"receipt_mismatch"`.

### Embeddable browser & Node 22+ WASM SDK (`@moonwater/wasm`, ADR-0013, ADR-0014 & ADR-0020)

When building a zero-upload browser web app or static lab portal, use
`packages/moonwater-wasm` (`@moonwater/wasm`, zero runtime dependencies):

- **32 streaming WASM microtools (`moonwater-stream-v1`, 0 host imports):**
  `allele-concordance`, `bam-allele-counts`, `bam-chimeric`, `bam-depth`,
  `bam-filter`, `bam-mod-pileup`, `bam-redact`, `bam-stats`, `bam-umi-stats`,
  `bcf-to-vcf`, `bed-liftover`, `bed-map`, `bed-nuc`, `bed-sample`,
  `chrom-rename`, `fastq-pair-check`, `gzip-decompress`, `mlp-infer`,
  `mod-pileup-merge`, `redact`, `seq-filter`, `seq-kmer`, `seq-qual`,
  `seq-revcomp`, `seq-stats`, `seq-trim`, `vcf-bed-intersect`,
  `vcf-concordance`, `vcf-filter`, `vcf-normalize`, `vcf-stats`, and
  `vcf-to-bcf`. Pass raw browser `File`/`Blob` handles to `runMoonwaterTool` /
  `runMoonwaterRecipe` to stream multi-GB files via `File.slice()` with
  environment-aware chunk sizing (`navigator.deviceMemory`, execution setting
  only) and CLI-identical ADR-0008 receipts.
- **Streaming output sinks, OPFS checkpointing & `.fai`-sliced GRCh38 execution (ADR-0020):**
  Use `StreamOutputSink` (`createWritableStreamSink`, `createOpfsFileSink`,
  `createSyncAccessSource`), strictly opt-in `StageCutStore`
  (`createOpfsStageStore`, `createMemoryStageStore`), and
  `runIndexedVcfNormalize` / `runIndexedBedNuc`.
- **Bring-Your-Own WASM (BYO-WASM):** Custom `.wasm` modules must declare zero
  host imports (`WebAssembly.Module.imports(mod).length === 0`) and implement
  `moonwater-abi-v1`, `moonwater-abi-v2`, or `moonwater-stream-v1`. Always mark
  them unverified by the Moonwater catalog and never emit sealed catalog
  ADR-0008 CLI receipts for unverified steps.

## 4. Vendor or copy clean source into a user's Rust project (`shadcn/ui` workflow)

When adopting or customizing a microtool inside another Rust project, prefer
`moonwater vendor` to emit a ready-to-compile, zero-external-dependency layout
offline (embedded in the standalone `moonwater` binary, including prebuilt
GitHub Releases, Homebrew, self-contained PyPI wheels, and LMIC air-gapped
offline bundles for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
`aarch64-apple-darwin`, and `x86_64-pc-windows-msvc`):

```bash
# List all 42 vendoreable tools and exact emitted files
moonwater vendor --list

# Pure-std single-file tools (allele-concordance, chrom-rename, mlp-infer, mod-pileup-merge, seq-detect): emit verbatim .rs + README.md
moonwater vendor moonwater.seq-detect --out ./vendor/moonwater
moonwater vendor moonwater.chrom-rename --out ./vendor/moonwater
moonwater vendor moonwater.mlp-infer --out ./vendor/moonwater

# bedio-backed tools (bed-complement, bed-intersect, bed-liftover, bed-map, bed-merge, bed-nuc, bed-sample, bed-slop, bed-stats, bed-windows) emit standalone Cargo path crates
moonwater vendor moonwater.bed-complement --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-bed-complement/Cargo.toml

# vcfio-backed tools (vcf-bed-intersect, vcf-concordance, vcf-filter, vcf-normalize, vcf-stats) emit standalone Cargo path crates (0 external crates)
moonwater vendor moonwater.vcf-normalize --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-vcf-normalize/Cargo.toml

# gffio-backed tools (gff-stats, gff-to-bed) emit standalone Cargo path crates (0 external crates)
moonwater vendor moonwater.gff-to-bed --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-gff-to-bed/Cargo.toml

# seqio-backed tools (including seq-trim and fastq-pair-check) emit standalone Cargo path crates (no workspace inheritance)
moonwater vendor moonwater.seq-trim --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-seq-trim/Cargo.toml

# multi-parser redact emits moonwater-redact + moonwater-seqio + moonwater-bedio + moonwater-vcfio (0 external crates)
moonwater vendor moonwater.redact --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-redact/Cargo.toml
```

Existing files are never overwritten unless `--force` is passed (otherwise
`moonwater vendor` exits with code `2` and `"kind":"file_exists"`). If you only
want raw source files plus conformance tests without standalone `Cargo.toml`
manifests, `moonwater copy <tool-id> --to <DIR> [--with-seqio] [--with-bedio] [--with-vcfio] [--with-gffio] [--with-tests]`
remains available.

Preserve the provenance header in vendored/copied files; if you edit the source,
update its provenance notice because upstream Moonwater conformance evidence
applies only to the unmodified version.

## 5. Deterministic error handling (Error Contract v2, ADR-0010)

All failures emit compact canonical JSON on stderr by default (lexicographically
sorted keys; optional context keys omitted when absent):

```json
{"exitCode":N,"hint":"...","kind":"...","line":L,"message":"...","port":"...","record":R,"step":"...","tool":"..."}
```

Pass the global `--error-format <json|text>` option anywhere in argv (before or
after the subcommand; default `json`) to switch stderr diagnostics to concise
human-readable text without ever altering exit codes, stdout, receipts, or
scientific results:

```bash
moonwater --error-format text run moonwater.vcf-normalize \
  --config '{"refMismatchPolicy":"reject","chromMismatchPolicy":"reject"}' \
  --input-port variants=sample.vcf \
  --input-port reference=genome.fa
```

Structured context fields (`tool`, `step`, `port`, `line`, `record`, `hint`)
localize multi-input port failures (`a`/`b`, `targets`/`values`,
`alignments`/`targets`, `alignments`/`sites`, `chains`/`intervals`,
`intervals`/`genome`, `intervals`/`reference`, `input`/`aliases`,
`regions`/`variants`, `variants`/`reference`, `truth`/`query`, `r1`/`r2`,
`sampleA`/`sampleB`, `left`/`right`, `genes`/`alignments`, `model`/`features`)
and linear/fan-out/DAG recipe step failures programmatically. Diagnostics are
**PHI-safe** (Constitution Article 3): error messages and hints report only
structural coordinates and token classes—never raw biological sequences, Phred
quality strings, patient/sample/genotype payloads, or unbounded input lines.

| Exit code | Meaning | Action |
| --- | --- | --- |
| `0` | Success | Consume stdout / `--output` |
| `2` | Scientific/format input error or receipt verification error (e.g. `compressed_input`, `invalid_gzip`, `invalid_bam_magic`, `missing_bgzf_eof`, `truncated_bam_header`, `invalid_bam_header`, `truncated_bam_record`, `invalid_bam_record`, `invalid_ref_id`, `invalid_cigar_op`, `invalid_aux_data`, `invalid_mod_tag`, `non_snp_site`, `unmapped_chrom`, `duplicate_alias_key`, `duplicate_output_chrom`, `out_of_bounds`, `invalid_target_name`, `invalid_value_column`, `invalid_numeric_value`, `insufficient_records`, `empty_input`, `empty_genome`, `empty_reference`, `duplicate_chrom`, `unknown_chrom`, `coordinate_out_of_bounds`, `ref_mismatch`, `missing_sample`, `invalid_interval`, `invalid_strand`, `pair_mismatch`, `invalid_read_id`, `chrom_naming_mismatch`, `unsorted_input`, `invalid_receipt`, `receipt_mismatch`, `missing_fileformat`, `missing_header`, `invalid_pos`, `invalid_qual`, `column_count_mismatch`, `empty_or_inverted_interval`, `too_few_fields`, `invalid_chrom`, `invalid_alphabet_byte`, `invalid_base`, `invalid_quality_score`, `length_mismatch`) | Inspect `tool`/`step`/`port`/`line`/`record`/`hint` (or expected vs observed SHA-256 on `receipt_mismatch`) in stderr JSON; run `moonwater.seq-detect` and pass `--decompress gzip` (or `moonwater.gzip-decompress`) explicitly if `compressed_input` |
| `3` | Refined config/usage/recipe error (`invalid_usage`, `unknown_tool`, `invalid_config`, `incompatible_recipe`, `unsupported_topology`) | Check `kind`, `tool`, `step`, `port`, and `hint`: run `moonwater list --json` on `unknown_tool`, `moonwater describe <tool> --json` on `invalid_config`, or fix port wiring / acyclic DAG topology on `incompatible_recipe` / `unsupported_topology` |
| `4` | Resource/arithmetic limit exceeded (`input_too_large`, `record_too_large`, `reference_too_large`, `line_too_long`, `too_many_records`, `too_many_distinct_kmers`, `too_many_leading_empty_lines`, `output_too_large`, `decompressed_too_large`, `target_bases_too_large`, `too_many_references`, `ref_name_too_long`, `overflow`) | Raise `--max-input-bytes` / `--max-record-bytes` / `--max-line-bytes` / `--max-records` / `--max-distinct-kmers` / `--max-leading-empty-lines` / `--max-output-bytes` / `--max-decompressed-bytes` explicitly or report the bound |
| `1` | I/O error | Check file paths and permissions |

## 6. Scientific rules

- Never guess input format (`fasta` vs `fastq`, `gff3` vs `gtf`), Phred offset
  (`33` vs `64`), compression, or chromosome naming conventions (`chr1` vs `1`)
  silently—run `moonwater.seq-detect` when sequence format is unknown, opt into
  `--decompress gzip` (or `moonwater.gzip-decompress`) explicitly when
  compressed, and pass `format`, `phredOffset`, `seed`, `refMismatchPolicy`,
  and `chromMismatchPolicy` explicitly.
- Normalize indels/MNPs against the same reference FASTA (`moonwater.vcf-normalize`)
  before running `moonwater.vcf-concordance` across variant callers; never
  represent `moonwater.vcf-concordance` as a haplotype-graph benchmarking engine
  (`hap.py` / `rtg vcfeval`).
- Never represent `moonwater.redact` as cryptographic encryption or a legal
  HIPAA Safe Harbor / GDPR anonymization certification—it is a non-cryptographic
  structural scrambler for safe bug reproducers.
- Never coerce `null` summary fields (e.g. `n50: null` or `precision: null` on
  empty input) to `0`.
- Never claim scientific validation or measured benchmarks unless explicitly
  recorded in the tool's evidence (see `CONSTITUTION.md` v0.8 and
  `docs/roadmap.md`).

## 7. Compile a recipe locally (`moonwater compile-recipe`, ADR-0022 & ADR-0024)

Emit an inspectable standalone Cargo workspace plus `COMPILED_RECIPE_MANIFEST.json`
from a version-pinned `recipe.json` (Constitution Article 13 Phase D):

```bash
moonwater compile-recipe recipes/filter-and-stats.json \
  --out ./build/filter-and-stats \
  --target native \
  --profile release \
  --verify-input sample.fa \
  --json
```

- Flags: `--target native|wasm32-unknown-unknown|wasm32-wasip1` (including
  streaming zero-host-import browser WASM targeting `moonwater-stream-v1` +
  `moonwater-abi-v2`), `--profile release|dev`, `--emit-only`, `--offline`
  (default), `--verify-input <FILE>` / `--verify-input-port <NAME>=<FILE>`,
  `./artifact/compiled-recipe --inspect-intermediates <DIR>` (diagnostic mode without forcing
  production intermediate materialization), `--target-dir <DIR>`, `--force`,
  `--json`.
- Dataflow honesty: `COMPILED_RECIPE_MANIFEST.json` distinguishes intra-wave
  `StreamEdge` bounded-pipe streaming from `StageCut` buffers—never claim
  universal zero-overhead fusion.
- Offline dependency tiers: pure-`std` recipes compile 100% air-gapped with 0
  external crates; ADR-0004 `flate2`-backed recipes (`gzip-decompress`,
  `bgzf-compress`, `bam-*`, `bcf-to-vcf`, `vcf-to-bcf`) require only the 6
  pre-approved pure-Rust crates (`adler2`, `cfg-if`, `crc32fast`, `flate2`,
  `miniz_oxide`, `simd-adler32`) in local cache.
- Keep `scientificValidation: "not-provided"` honest; compiling a recipe does
  not certify biological/clinical validity.

## 8. Run the offline MCP stdio server (`moonwater mcp`, ADR-0022)

`moonwater mcp` is a zero-dependency, `#![forbid(unsafe_code)]`, strictly
offline JSON-RPC 2.0 stdio server supporting newline-delimited and
`Content-Length:` framing (copy-pasteable read-only client templates live in
`examples/mcp/` for Claude Desktop, Cursor, VS Code, and Gemini CLI, verified
by `examples/mcp/test_mcp_configs.py`):

```bash
moonwater mcp --root /path/to/workspace --read-only --max-inline-bytes 262144
```

- **Flags:** `--root <DIR>` (strict filesystem sandbox), `--read-only` (blocks
  mutating/write actions), `--max-inline-bytes <BYTES>` (response size cap).
- **Resources (2 catalog + 16 recipes via 4 URI patterns):**
  `moonwater://catalog/tools`, `moonwater://catalog/recipes`,
  `moonwater://catalog/tool/<id>`, `moonwater://recipes/<id-or-slug>`.
- **10 tools:** `moonwater_doctor`, `moonwater_list_tools`,
  `moonwater_describe_tool`, `moonwater_check_recipe`, `moonwater_run_tool`,
  `moonwater_run_recipe`, `moonwater_verify_receipt`,
  `moonwater_redact_reproducer`, `moonwater_vendor_tool`,
  `moonwater_compile_recipe`.
- **Protocol benchmark:** `benchmarks/agent_eval/run_agent_benchmark.py` is a
  12-task deterministic stdlib Python MCP protocol & policy benchmark (pipeline
  assembly & port typing, 5 silent-bug detections vs naive shell baseline,
  PHI-safe error recovery & scrubbing, receipt tamper detection &
  compiled-recipe equivalence)—not an LLM reasoning benchmark or clinical
  validation.

## 9. GitHub Actions CI integration (`action.yml`, ADR-0024)

Use the zero-third-party composite GitHub Action (`uses: gmAnthony/Moonwater@v1.7.0`,
verified in CI by `scripts/ci/test-action.py`) to install Moonwater via
`scripts/packaging/install.{sh,ps1}` with fail-closed `SHA256SUMS.txt`
verification, run `moonwater doctor --json`, validate recipes (`check-recipe`),
verify ADR-0008 receipts (`verify-receipt`), or execute commands (`run`).

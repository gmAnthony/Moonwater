# Project Moonwater

Clean, zero-dependency, portable bioinformatics microtools in Rust—with explicit
scientific contracts, verifiable conformance evidence, and a companion static
catalog with a local WebAssembly workbench at
[moonwater.dev](https://moonwater.dev).

Moonwater follows a `shadcn/ui`-inspired model for scientific code: core
microtools are small, self-contained, `#![forbid(unsafe_code)]`, dual-licensed
`MIT OR Apache-2.0`, and designed to be audited line by line, copied directly
into your own codebase, or adopted independently as crates, CLI tools, Python
bindings, or WASM modules.

**Links:** [Catalog (`moonwater.dev`)](https://moonwater.dev) · [Roadmap (`moonwater.dev/about/roadmap`)](https://moonwater.dev/about/roadmap) · [Ecosystem Comparison](docs/ecosystem-comparison.md) · [GitHub Releases & `SHA256SUMS.txt`](https://github.com/gmAnthony/Moonwater/releases) · [OCI Containers (GHCR)](https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater) · [Nextflow / Snakemake / WDL](examples/workflows/README.md) · [`@moonwater/wasm` on npm](https://www.npmjs.com/package/@moonwater/wasm) · [`moonwater` on PyPI](https://pypi.org/project/moonwater/) · [CI & Lean 4 Runs](https://github.com/gmAnthony/Moonwater/actions)

## Project status (`v1.7.0`)

Under [ADR-0015](docs/decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md)–[ADR-0030](docs/decisions/0030-standalone-wasm-sha256-helper.md),
Project Moonwater ships **44 microtools across 9 domains** (**42 `released` frozen at `1.0.0`**
under [ADR-0015](docs/decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md),
[ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), and
[ADR-0024](docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md)
plus **2 `experimental` at `0.1.0`** under [ADR-0026](docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md):
`moonwater.bam-cat` and `moonwater.bam-index`) and **17 curated recipes** (**16 `released` at `1.0.0`**
plus `bam-cat-and-index@0.1.0`). Key capabilities on `main` include default-on Phase E recipe fusion
(`moonwater compile-recipe`, [ADR-0025](docs/decisions/0025-phase-e-bioinformatics-fusion-compiler.md)),
variadic streaming WASM (`moonwater-stream-v2`) and named binary recipe outputs ([ADR-0026](docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)),
compiled browser WASM (`moonwater-stream-v1` + `moonwater-abi-v2`), crash-resumable opt-in OPFS
`StageCut` checkpoints and disk sinks in the `moonwater.dev` Recipe Runner, an embedded `2.82 KiB`
zero-import WASM SHA-256 helper ([ADR-0030](docs/decisions/0030-standalone-wasm-sha256-helper.md)),
frozen `1.0.0` BGZF default compression level `6` with documented fast opt-in levels (`--compression-level 1`
for BAM, `3` for BCF, [ADR-0029](docs/decisions/0029-bgzf-default-compression-level-policy.md)),
`>= 100 MiB` reference-paired benchmarks (`benchmarks/results/v1.7.0-large.md`), the zero-third-party
composite GitHub Action ([`action.yml`](action.yml)), and live-tested offline read-only MCP client
templates ([`examples/mcp/`](examples/mcp/README.md)). All **44 microtools** (**34 streaming WASM
modules**) and **17 curated recipes** retain **0 new external dependencies**, `#![forbid(unsafe_code)]`
across all scientific-core crates, **0 browser WASM host imports**, **0 network capability**, and
`scientificValidation: "not-provided"` (component conformance is verified against independent Python
reference implementations, the Tier 2b conformance harness, and real bioinformatics tools on synthetic
and public real-data fixtures; biological or clinical assay validation is not claimed):

- **Shared plumbing & embeddable SDK**:
  - [`crates/seqio`](crates/seqio/README.md): streaming plain-text FASTA and FASTQ readers, push decoders (`PushSeqDecoder`), writers, and pure-Rust SAMtools `.fai` index parser/builder/slicer (0 external dependencies).
  - [`crates/bedio`](crates/bedio/README.md): streaming plain-text BED3+ reading, canonical BED3 writing, `.chrom.sizes` / `.fa.fai` genome-table parsing, and canonical contig normalization (0 external dependencies).
  - [`crates/vcfio`](crates/vcfio/README.md): streaming plain-text VCF 4.x reading for native and WebAssembly targets (0 external dependencies).
  - [`crates/gffio`](crates/gffio/README.md): streaming plain-text GFF3 and GTF 9-column gene annotation reading with strict coordinate/attribute validation and `##FASTA` termination (0 external dependencies).
  - `crates/bamio`: streaming SAMv1 §4.1/§4.2 BGZF BAM header, record, push decoder (`PushBamDecoder`), writer (`BamWriter`/`BgzfWriter`), deterministic parallel BGZF (`--threads <N>`), `.bai`/`.tbi`/`.csi` virtual-offset readers & region slicers, CIGAR/long-CIGAR (`CG:B,I`), and auxiliary tag (`MM`/`ML`, `RX`/`MI`, `SA:Z:`) codec reusing ADR-0004 pure-Rust `flate2` (0 new external crates, `#![forbid(unsafe_code)]`).
  - `crates/bcfio` (`1.0.0`): pure-Rust streaming GA4GH BCFv2.2 header dictionary and typed binary record encoder/decoder reusing ADR-0004 `flate2` and `moonwater-vcfio` / `moonwater-bamio` BGZF framing (0 new external crates, `#![forbid(unsafe_code)]`, [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), `is_limit()` exit-code fix in `v1.7.0`).
  - `crates/wasm-abi`: isolates the frozen `1.0.0` `moonwater-abi-v1` (single-input), `moonwater-abi-v2` (multi-input named ports, [ADR-0007](docs/decisions/0007-multi-input-contracts-and-wasm-abi-v2.md)), and additive `moonwater-stream-v1` + variadic `moonwater-stream-v2` (chunked streaming push/drain ABIs across **34** streaming WASM microtools and compiled browser WASM recipes with reusable linear-memory scratch buffers, [ADR-0013](docs/decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0016](docs/decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md)–[ADR-0020](docs/decisions/0020-streaming-memory-hardening-and-opfs-sinks.md), [ADR-0024](docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md), [ADR-0026](docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)) linear-memory FFI boundaries (zero host imports).
  - [`packages/moonwater-wasm`](packages/moonwater-wasm/README.md) (`@moonwater/wasm` v1.7.0, [ADR-0014](docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)–[ADR-0030](docs/decisions/0030-standalone-wasm-sha256-helper.md)): zero-dependency embeddable TypeScript/ESM SDK for browsers and Node 22+ (`inspectMoonwaterModule`, `createMoonwaterStreamSession`, `runMoonwaterTool`, `runMoonwaterRecipe` with lockstep wave streaming & per-port `.gz`/BGZF decompression, streaming output sinks & opt-in OPFS `StageCut` checkpointing `StreamOutputSink` / `createWritableStreamSink` / `createOpfsFileSink` / `createSyncAccessSource` / `createOpfsStageStore` / `createMemoryStageStore`, zero-dep `Blob.slice()` `.fai`/`.bai`/`.tbi`/`.csi` region slicers plus `runIndexedVcfNormalize` / `runIndexedBedNuc`, embedded `2.82 KiB` zero-import WASM-accelerated `IncrementalSha256` / `isSha256WasmActive`, environment-aware `File.slice()` streaming, and ADR-0008 receipts), published via npm OIDC Trusted Publishing (`.github/workflows/publish-npm.yml`).
  - [`examples/browser-pipeline-starter/`](examples/browser-pipeline-starter/README.md): copy-pasteable zero-upload `@moonwater/wasm` browser portal starter streaming local Nanopore BAM methylation → frozen-model MLP inference with ADR-0008 receipts (`scientificValidation: "not-provided"`, zero clinical weights shipped).
  - [`examples/oncology-preflight-portal/`](examples/oncology-preflight-portal/README.md): turnkey zero-upload LMIC oncology browser pre-flight portal combining targeted somatic panel exon drop-out & FFPE strand QC, LOH-aware Tumor–Normal identity (`somatic-panel-tumor-normal-qc` + optional `.bai`/`.csi` `File.slice()` pre-slicing), local BAM PHI redaction (`bam-redact`), and streaming intraoperative Nanopore methylation ticks (`nanopore-intraoperative-methylation-step`; `scientificValidation: "not-provided"`).
  - [`examples/proof-point-end-to-end/`](examples/proof-point-end-to-end/README.md): reproducible 2-command End-to-End Proof Points comparing Clinical Panel BAM + VCF QC (`clinical-panel-bam-vcf-qc`, plus optional `--giab-dir` NIST GIAB HG002 CMRG mode) against `bedtools`/`samtools`/`bcftools` and a 1,024-probe Nanopore Methylation → frozen-model MLP inference DAG (`nanopore-methylation-to-mlp-infer`) with byte-for-byte Native CLI == `@moonwater/wasm` output & ADR-0008 receipt parity (`scientificValidation: "not-provided"`).
  - [`examples/byow-mlp-export/`](examples/byow-mlp-export/README.md): zero-dependency pure-Python HuggingFace `.safetensors` + `schema.moonwater.mlp-infer.v1` exporter for PyTorch `nn.Sequential` and scikit-learn `Pipeline([StandardScaler, MLPClassifier])` with live CLI parity verification (`test_export_mlp.py`).
- **44 microtools across 9 domains (42 `released` frozen at `v1.0.0` + 2 `experimental` at `v0.1.0`)**:
  - **Sequence** (`crates/seq-*`, `crates/fastq-*`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/seq-detect`](crates/seq-detect/README.md) (`moonwater.seq-detect` v1.0.0): exact $O(1)$-space leading-byte format detector (`fasta`, `fastq`, `compressed` gzip/bzip2/xz/zstd, `empty`, `unknown`; pure Rust `std`, zero dependencies).
    - [`crates/seq-filter`](crates/seq-filter/README.md) (`moonwater.seq-filter` v1.0.0): exact $O(1)$-record-memory streaming FASTA/FASTQ filter (`minLength`, `maxLength`, `maxNBases`, `lineWidth`, optional deterministic `--threads <N>`).
    - [`crates/seq-kmer`](crates/seq-kmer/README.md) (`moonwater.seq-kmer` v1.0.0): exact 2-bit-packed DNA/RNA canonical $k$-mer counter ($1 \le k \le 31$, explicit `skip`/`reject` ambiguous-base policy, `minCount`, optional deterministic `--threads <N>`).
    - [`crates/seq-qual`](crates/seq-qual/README.md) (`moonwater.seq-qual` v1.0.0): exact $O(1)$-record-memory streaming Phred33/Phred64 FASTQ quality summary (`minQ`/`medianQ`/`maxQ`, `sumQ`, `q20Bases`/`q30Bases`, sparse `qHistogram`, optional deterministic `--threads <N>`).
    - [`crates/seq-revcomp`](crates/seq-revcomp/README.md) (`moonwater.seq-revcomp` v1.0.0): exact $O(1)$-record-memory streaming DNA/RNA IUPAC reverse-complement with case preservation, lockstep FASTQ quality reversal, and optional deterministic `--threads <N>`.
    - [`crates/seq-stats`](crates/seq-stats/README.md) (`moonwater.seq-stats` v1.0.0): exact streaming FASTA/FASTQ summary statistics using a bounded exact hybrid dense+sparse length histogram ([ADR-0020](docs/decisions/0020-streaming-memory-hardening-and-opfs-sinks.md); `recordCount`, lengths, exact `u128` N50/L50 without sorting, base counts, optional deterministic `--threads <N>`).
    - [`crates/seq-trim`](crates/seq-trim/README.md) (`moonwater.seq-trim` v1.0.0): exact, fail-closed plain-text FASTQ trimmer with additive opt-in UMI extraction (`umiLength`, `umiSkip`, `umiReadEnd`, `umiHeaderSeparator`, [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md)), fixed 5'/3' cropping, two-color poly-G tail trimming (`polyGMinLen`/`polyGMaxMismatches`), exact or Myers bit-vector approximate 3' adapter cutting (`adapterMaxEdits`), `tail_threshold` and global argmax `mott` quality trimming, `minLength` filtering, and optional deterministic `--threads <N>`.
    - [`crates/fastq-pair-check`](crates/fastq-pair-check/README.md) (`moonwater.fastq-pair-check` v1.0.0): exact $O(L_{\max})$-RAM 2-input (`--input-port r1=... --input-port r2=...`, `moonwater-abi-v2` + `moonwater-stream-v1`) lockstep paired-end FASTQ auditor catching swapped mates, ID mismatches, and truncated files (`idMatching`: `illumina`/`exact`, `mismatchPolicy`: `report`/`reject`).
  - **Intervals** (`crates/bed-*`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/bed-complement`](crates/bed-complement/README.md) (`moonwater.bed-complement` v1.0.0, `released`): deterministic 2-input (`--input-port intervals=... --input-port genome=...`, `moonwater-abi-v2`) exact genomic interval complement $[0, L_c) \setminus \bigcup_i [s_i, e_i)$ against `.chrom.sizes` / `.fa.fai` with `chromOrder` (`genome`/`lexicographic`) and fail-closed `chromMismatchPolicy` / bounds guardrails.
    - [`crates/bed-intersect`](crates/bed-intersect/README.md) (`moonwater.bed-intersect` v1.0.0, `released`): deterministic 2-input (`--input-port a=... --input-port b=...`, `moonwater-abi-v2`) BED3+ interval intersection and overlap filter (`mode`: `intersect`, `keep-a`, `exclude-a`).
    - [`crates/bed-liftover`](crates/bed-liftover/README.md) (`moonwater.bed-liftover` v1.0.0, `released`, [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): zero-dependency streaming 2-input (`--input-port chains=... --input-port intervals=...`, `moonwater-abi-v2` + `moonwater-stream-v1`) UCSC `.chain` coordinate liftover with exact `u128` base-10 `minMatch`, automatic BED6 strand flipping on minus-strand destination chains, and explicit unmapped/ambiguity/contig guardrails.
    - [`crates/bed-map`](crates/bed-map/README.md) (`moonwater.bed-map` v1.0.0, `released`): deterministic 2-input (`--input-port targets=... --input-port values=...`, `moonwater-abi-v2`) BED3+/BED4+ numeric value mapping and aggregation (`count`, `sum`, `mean`, `median`, `min`, `max`, exact rational `threshold_call`) using exact base-10 arithmetic (zero IEEE 754 drift), verbatim target passthrough, optional `dropEmpty`, and fail-closed `chromMismatchPolicy` guardrails.
    - [`crates/bed-merge`](crates/bed-merge/README.md) (`moonwater.bed-merge` v1.0.0, `released`): exact deterministic BED3+ interval sorter and merger (`distance: 0..=1_000_000_000`, ASCII chromosome order).
    - [`crates/bed-nuc`](crates/bed-nuc/README.md) (`moonwater.bed-nuc` v1.0.0, `released`): exact 2-input (`--input-port intervals=... --input-port reference=...`, `moonwater-abi-v2` + `moonwater-stream-v1`, plus GRCh38-safe `--reference-fai` / `runIndexedBedNuc` O(contig)-RAM streaming) genomic interval GC/AT content and per-base nucleotide counter (`pctAt`, `pctGc`, `numA`, `numC`, `numG`, `numT`, `numN`, `numOther`, `seqLen`) with explicit `gcDenominator` (`total` / `acgt`) and fail-closed bounds & `chromMismatchPolicy` guardrails (`bedtools nuc` parity).
    - [`crates/bed-sample`](crates/bed-sample/README.md) (`moonwater.bed-sample` v1.0.0, `released`): exact deterministic single-pass Algorithm R + `SplitMix64` + Lemire unbiased `u128` reservoir sampler for plain-text BED3+ streams (`sampleSize`, explicit `seed`, `order`: `input`/`shuffled`, `whenFewer`: `keep_all`/`reject`), preserving all BED3+ columns verbatim.
    - [`crates/bed-slop`](crates/bed-slop/README.md) (`moonwater.bed-slop` v1.0.0, `released`): streaming $O(G + L_{\max})$-RAM 2-input (`--input-port intervals=... --input-port genome=...`, `moonwater-abi-v2`) BED3+ interval extension clamped to $[0, L_c]$ with optional fail-closed strand-aware 5'/3' extension (`strandAware`) and verbatim BED4+ passthrough.
    - [`crates/bed-stats`](crates/bed-stats/README.md) (`moonwater.bed-stats` v1.0.0, `released`): exact genome-wide and per-chromosome BED3+ interval statistics (`intervalCount`, `totalBases`, union `mergedBases`, `mergedIntervalCount`, `minLength`, exact discrete lower `medianLength`, `maxLength`).
    - [`crates/bed-windows`](crates/bed-windows/README.md) (`moonwater.bed-windows` v1.0.0, `released`): exact $O(G + L_{\max})$-RAM fixed-width or sliding-window genome tiling (`windowSize`, optional `stepSize`, `minWindowSize`, `emitName`) across `.chrom.sizes` / `.fa.fai` genomes (`bedtools makewindows` parity for genome-wide CNV binning and cytogenetics tiling).
  - **Variants** (`crates/vcf-*`, `crates/bcf-to-vcf`, `crates/vcf-to-bcf`, `crates/allele-concordance`, 0 new external crates, `released` `v1.0.0`):
    - [`crates/vcf-bed-intersect`](crates/vcf-bed-intersect/README.md) (`moonwater.vcf-bed-intersect` v1.0.0, `released`): streaming 2-input (`--input-port variants=... --input-port regions=...`, `moonwater-abi-v2` + `moonwater-stream-v1`) VCF 4.x × BED3+ panel filter (`mode`: `keep`/`exclude`, opt-in `useSvEnd` for symbolic `INFO/END` spans and `BND` mate coordinates per [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md)) with explicit `chromMismatchPolicy` (`reject`/`ignore`) guardrail catching silent `chr1` vs `1` / `chrM` vs `MT` mismatches.
    - [`crates/vcf-concordance`](crates/vcf-concordance/README.md) (`moonwater.vcf-concordance` v1.0.0, `released`): exact 2-input (`--input-port truth=... --input-port query=...`, `moonwater-abi-v2` + `moonwater-stream-v1`) site-level (`site_pos`) or exact-allele (`exact_allele`) variant concordance with opt-in `assumeSorted` two-cursor merge-join streaming ([ADR-0020](docs/decisions/0020-streaming-memory-hardening-and-opfs-sinks.md); `TP`/`FP`/`FN`, 6-decimal round-half-to-even `precision`/`recall`/`f1`, per-chromosome `byChrom`, optional single-sample `genotypeStats` with `phaseSensitive`) plus silent contig-naming mismatch rejection (explicitly not a haplotype-graph engine).
    - [`crates/vcf-filter`](crates/vcf-filter/README.md) (`moonwater.vcf-filter` v1.0.0, `released`): exact $O(H + L_{\max})$-space streaming plain-text VCF 4.x record filter (`passOnly`, `biallelicOnly`, strict site `variantType`, exact arbitrary-precision decimal `minQual`, somatic `FORMAT/AF` & `FORMAT/AD` VAF/`minAltReads` filtering, orthogonal missing-field policies, exact `chrom` match, optional deterministic `--threads <N>`).
    - [`crates/vcf-normalize`](crates/vcf-normalize/README.md) (`moonwater.vcf-normalize` v1.0.0, `released`): exact 2-input (`--input-port variants=... --input-port reference=...`, `moonwater-abi-v2` + `moonwater-stream-v1`, plus GRCh38-safe `--reference-fai` / `runIndexedVcfNormalize` ~64 KiB bounded window cache) Tan, Abecasis & Kang (2015) joint parsimony and left-alignment of plain-text VCF 4.x records against a FASTA reference with explicit `refMismatchPolicy` (`reject`/`skip`) and `chromMismatchPolicy` guardrails.
    - [`crates/vcf-stats`](crates/vcf-stats/README.md) (`moonwater.vcf-stats` v1.0.0, `released`): exact $O(L_{\max} + C)$-space streaming VCF 4.x variant summary statistics (`sampleCount`, `recordCount`, `passCount`, `snpCount`, `tsCount`, `tvCount`, `indelCount`, `mnpCount`, `multiallelicCount`, `otherCount`, opt-in `includeSvBreakdown` for SV/BND counts per [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md), ASCII-sorted per-chromosome breakdowns, optional deterministic `--threads <N>`).
    - `crates/bcf-to-vcf` (`moonwater.bcf-to-vcf` v1.0.0, `released`, [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): streaming pure-Rust GA4GH BCFv2.2 binary decoder to plain-text VCF 4.x with typed INFO/FORMAT/GT support (`moonwater-abi-v1` + `moonwater-stream-v1`, `--threads <N>`, reuses ADR-0004 `flate2`).
    - `crates/vcf-to-bcf` (`moonwater.vcf-to-bcf` v1.0.0, `released`, [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): streaming pure-Rust plain-text VCF 4.x encoder into BGZF-compressed GA4GH BCFv2.2 with `bcftools`-compatible IDX dictionaries (`moonwater-abi-v1` + `moonwater-stream-v1`, `--threads <N>`, reuses ADR-0004 `flate2`).
    - `crates/allele-concordance` (`moonwater.allele-concordance` v1.0.0, `released`, [ADR-0018](docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): zero-dependency LOH-aware Tumor–Normal biallelic SNP identity fingerprinting reducer over paired `bam-allele-counts` JSON outputs (`moonwater-abi-v2` + `moonwater-stream-v1`).
  - **Annotations** (`crates/gff-*`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/gff-stats`](crates/gff-stats/README.md) (`moonwater.gff-stats` v1.0.0): exact GFF3/GTF summary statistics (`recordCount`, `seqidCount`, per-`seqid` spans, `featureTypeCounts`, `strandCounts`, `totalSpanBases`, `minLength`, exact discrete lower `medianLength`, `maxLength`; explicit `format`).
    - [`crates/gff-to-bed`](crates/gff-to-bed/README.md) (`moonwater.gff-to-bed` v1.0.0): streaming $O(L_{\max})$-RAM GFF3/GTF-to-BED3/BED6 projection (`[start - 1, end)`) with optional exact `featureType` filter and deterministic column-9 `nameAttribute` decoding.
  - **Privacy** (`crates/redact`, `crates/bam-redact`, `released` `v1.0.0`):
    - [`crates/redact`](crates/redact/README.md) (`moonwater.redact` v1.0.0, `released`, 0 external deps): deterministic, grammar-preserving non-cryptographic anonymizer (*"keep the grammar, remove the biology"*) for plain-text FASTA, FASTQ, BED3+, and VCF 4.x bug reproducers (`SplitMix64` explicit `seed`, `moonwater-stream-v1`, optional contig pseudonymization, deterministic per-contig coordinate shifts, INFO clearing/shape preservation; NOT encryption or legal HIPAA/GDPR certification).
    - `crates/bam-redact` (`moonwater.bam-redact` v1.0.0, `released`, [ADR-0017](docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): streaming $O(1)$-RAM BGZF SAMv1 BAM PHI-safe redactor scrubbing `@RG`/`@PG`/`@CO`/`QNAME`/`SEQ`/non-structural aux tags while preserving mate linkage (`moonwater-stream-v1` + `--threads <N>`).
  - **I/O & Contig Harmonization** (`crates/chrom-rename`, `crates/gzip-decompress`, `released` `v1.0.0`):
    - [`crates/chrom-rename`](crates/chrom-rename/README.md) (`moonwater.chrom-rename` v1.0.0): exact pure-`std` 2-input (`--input-port input=... --input-port aliases=...`, `moonwater-abi-v2` + `moonwater-stream-v1`) chromosome/contig renamer for plain-text BED3+, VCF 4.x (including `##contig=<ID=...>` headers), GFF3/GTF (including `##sequence-region`), and `.chrom.sizes`/`.fa.fai` files with explicit `format` and `unmappedPolicy` (`reject`/`keep`/`drop`) plus fail-closed duplicate-output collision detection (0 external dependencies).
    - [`crates/gzip-decompress`](crates/gzip-decompress/README.md) (`moonwater.gzip-decompress` v1.0.0): exact streaming RFC 1952 single-member gzip, multi-member gzip, and BGZF decompression boundary adapter (`flate2` `rust_backend`, recorded in [ADR-0004](docs/decisions/0004-gzip-decompression-adapter-dependency.md); scientific-core crates remain strictly 0 external dependencies).
  - **Opt-in Compression** (`crates/bgzf-compress`, reusing ADR-0004 pure-Rust `flate2`, 0 new external crates, `released` `v1.0.0`):
    - [`crates/bgzf-compress`](crates/bgzf-compress/README.md) (`moonwater.bgzf-compress` v1.0.0): exact deterministic streaming SAMv1 §4.1 BGZF (`65,280`-byte blocks + canonical 28-byte EOF marker, optional deterministic parallel `--threads <N>`) and single-member RFC 1952 gzip compression boundary adapter (`MTIME=0`, `OS=255`, [ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md) Option 1A).
  - **Alignments** (`crates/bam-*`, `crates/mod-pileup-merge`, 0 new external crates, `released` `v1.0.0`):
    - [`crates/bam-allele-counts`](crates/bam-allele-counts/README.md) (`moonwater.bam-allele-counts` v1.0.0, `released`): exact streaming 2-input SAMv1 §4.2 BAM per-site allele read-count pileup (`A`/`C`/`G`/`T`/`N`/`del`, `refCount`/`altCount`, optional `includeStrandCounts` forward/reverse FFPE split, exact 6-decimal `altFraction`, `CG:B,I`, `--threads <N>`, fail-closed `chromMismatchPolicy`).
    - [`crates/bam-depth`](crates/bam-depth/README.md) (`moonwater.bam-depth` v1.0.0, `released`): exact streaming 2-input SAMv1 §4.2 BAM per-base coverage depth across BED3+ clinical panels (`meanDepth`/`minDepth`/`maxDepth`, exact `depthThresholds`, optional `includePanelQc` on-target read fraction & `dropoutDepth` exon drop-out list, `countDeletions`, `CG:B,I`, `--threads <N>`).
    - [`crates/bam-mod-pileup`](crates/bam-mod-pileup/README.md) (`moonwater.bam-mod-pileup` v1.0.0, `released`): exact streaming SAMv1 §1.7 `MM`/`ML` (and legacy `Mm`/`Ml`) BAM base-modification pileup (5mC, combined 5mC+5hmC, 6mA) into 8-column BED3+ TSV (`--threads <N>`).
    - [`crates/bam-stats`](crates/bam-stats/README.md) (`moonwater.bam-stats` v1.0.0, `released`): exact $O(n_{\text{ref}})$-memory streaming SAMv1 §4.2 BAM alignment summary (`samtools 1.19.2` `flagstat` & `idxstats` parity, header metadata, `readLength`, `mapq`, `cigarOps` including `CG:B,I`, `--threads <N>`).
    - `crates/bam-umi-stats` (`moonwater.bam-umi-stats` v1.0.0, `released`, [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): exact streaming SAMv1 BAM UMI (`RX`/`MI`) family-size histogram, duplication fraction, and duplex molecule QC summary (`moonwater-abi-v1` + `moonwater-stream-v1`, `--threads <N>`).
    - `crates/bam-filter` (`moonwater.bam-filter` v1.0.0, `released`, [ADR-0017](docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): streaming BGZF SAMv1 BAM record filter (flags, MAPQ, read length, regions, tags, `moonwater-stream-v1`, `--threads <N>`, verified vs. `samtools view`).
    - `crates/bam-chimeric` (`moonwater.bam-chimeric` v1.0.0, `released`, [ADR-0018](docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): streaming SAMv1 `SA:Z:` chimeric split-alignment gene-fusion & `same_gene_itd` breakpoint extractor (`moonwater-abi-v2` + `moonwater-stream-v1`, `--threads <N>`).
    - `crates/mod-pileup-merge` (`moonwater.mod-pileup-merge` v1.0.0, `released`, 0 external deps, [ADR-0018](docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)): exact commutative monoid merger for incremental 8-column `bam-mod-pileup` count tables (`moonwater-abi-v2` + `moonwater-stream-v1`).
    - `crates/bam-cat` (`moonwater.bam-cat` v0.1.0, `experimental`, [ADR-0026](docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)): zero-recompression streaming concatenation of header-compatible BGZF BAM shards (`moonwater-stream-v2` variadic input port).
    - `crates/bam-index` (`moonwater.bam-index` v0.1.0, `experimental`, [ADR-0026](docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)): single-pass streaming `.bai` / `.csi` index builder for coordinate-sorted BAM (`moonwater-stream-v1`).
  - **Inference (Tier B, `released` `v1.0.0`)**:
    - [`crates/mlp-infer`](crates/mlp-infer/README.md) (`moonwater.mlp-infer` v1.0.0, `maturity: "released"`, [ADR-0014](docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md), [ADR-0018](docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0024](docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md)): pure-Rust `#![forbid(unsafe_code)]`, zero-dependency deterministic `f64` frozen-model MLP inference runner over HuggingFace `safetensors` (`F32`/`F64`) with embedded `modelSha256`, `tsv` and `bed_values` inputs, optional `bipolar_threshold` sparse CpG encoding, softmax `temperature`, multi-submodel `ensembleModels`, deterministic `--threads <N|auto>`, explicit abstention gates, and zero clinical weights shipped (`scientificValidation: "not-provided"`).
- **17 curated linear, fan-out, & multi-port DAG recipes (16 `released` frozen at `v1.0.0` + 1 `experimental` at `v0.1.0`)**:
  - [`recipes/filter-and-stats.json`](recipes/filter-and-stats.json) (`seq-filter` → `seq-stats`, FASTA, `released` `v1.0.0`)
  - [`recipes/filter-revcomp-stats.json`](recipes/filter-revcomp-stats.json) (`seq-filter` → `seq-revcomp` → `seq-stats`, FASTA, `released` `v1.0.0`)
  - [`recipes/filter-and-kmer.json`](recipes/filter-and-kmer.json) (`seq-filter` → `seq-kmer`, FASTA, `released` `v1.0.0`)
  - [`recipes/fastq-qc-bundle.json`](recipes/fastq-qc-bundle.json) (1→3 single-pass fan-out, [ADR-0009](docs/decisions/0009-single-pass-fanout-recipes.md): `seq-filter` → `seq-stats` + `seq-qual` + `seq-kmer`, FASTQ, `released` `v1.0.0`)
  - [`recipes/bed-merge-and-stats.json`](recipes/bed-merge-and-stats.json) (`bed-merge` → `bed-stats`, BED3+, `released` `v1.0.0`)
  - [`recipes/vcf-filter-and-stats.json`](recipes/vcf-filter-and-stats.json) (`vcf-filter` → `vcf-stats`, VCF 4.x, `released` `v1.0.0`)
  - [`recipes/clinical-panel-vcf-qc.json`](recipes/clinical-panel-vcf-qc.json) (Multi-port DAG, [ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md): `variants` → `vcf-filter` + `panel` → `bed-merge` → `vcf-bed-intersect` → `vcf-stats`, `released` `v1.0.0`)
  - [`recipes/gff-exon-panel-vcf-stats.json`](recipes/gff-exon-panel-vcf-stats.json) (Multi-port DAG, [ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md): `annotations` → `gff-to-bed` → `bed-merge` + `variants` → `vcf-bed-intersect` → `vcf-stats`, `released` `v1.0.0`)
  - [`recipes/nanopore-methylation-probe-prep.json`](recipes/nanopore-methylation-probe-prep.json) (Multi-port DAG, [ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md): `alignments` → `bam-mod-pileup` + `probes` → `bed-slop` → `bed-map` → `bed-sample`, `released` `v1.0.0`)
  - [`recipes/clinical-panel-bam-vcf-qc.json`](recipes/clinical-panel-bam-vcf-qc.json) (Multi-port DAG, [ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md): `alignments` + `variants` + `panel` + `reference` → `bed-merge` → `bam-depth` + `vcf-normalize` → `vcf-filter` → `vcf-bed-intersect` → `vcf-stats`, `released` `v1.0.0`)
  - [`recipes/nanopore-multimodal-bam-prep.json`](recipes/nanopore-multimodal-bam-prep.json) & [`recipes/harmonized-window-gc-profile.json`](recipes/harmonized-window-gc-profile.json) (multi-modal nanopore & cytogenetics prep multi-port DAGs composing `chrom-rename`, `bed-windows`, `bed-nuc`, `bam-depth`, and `bam-allele-counts`, `released` `v1.0.0`)
  - [`recipes/rna-chimeric-fusion-candidates.json`](recipes/rna-chimeric-fusion-candidates.json) & [`recipes/somatic-panel-tumor-normal-qc.json`](recipes/somatic-panel-tumor-normal-qc.json) (`released` `v1.0.0`, [ADR-0018](docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0023](docs/decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md): `gff-to-bed` → `bam-chimeric@1.0.0` gene-fusion/ITD extraction and dual-sink `bam-depth` + `bam-allele-counts` → `allele-concordance@1.0.0` Tumor–Normal panel QC)
  - [`recipes/nanopore-methylation-to-mlp-infer.json`](recipes/nanopore-methylation-to-mlp-infer.json) & [`recipes/nanopore-intraoperative-methylation-step.json`](recipes/nanopore-intraoperative-methylation-step.json) (`released` `v1.0.0`, [ADR-0014](docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md) / [ADR-0018](docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) / [ADR-0024](docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md): Nanopore methylation → `mod-pileup-merge@1.0.0` → `bed-map` → `mlp-infer@1.0.0` with abstention gates; zero clinical weights shipped)
  - [`recipes/bam-cat-and-index.json`](recipes/bam-cat-and-index.json) (`experimental` `v0.1.0`, [ADR-0026](docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md): variadic `bam-cat@0.1.0` → `bam-index@0.1.0` zero-recompression concatenation and single-pass `.bai`/`.csi` indexing with named binary outputs)
  - Verified across native CLI, `wasm32-wasip1`, browser WASM builds, independent Python reference scripts, the executable Tier 2b conformance harness ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py)), the 28-case Real-World Ugly-Data Gauntlet ([`validation/differential/ugly_data_gauntlet.py`](validation/differential/ugly_data_gauntlet.py)), and public real-data differential suites under [`validation/`](validation/).
- **Lean 4 Formal Verification Pilot (`formal/lean/`, [docs/formal-verification.md](docs/formal-verification.md))**:
  - Zero-dependency, zero-`sorry`, zero-custom-axiom Lean 4 (`v4.36.0`) proof suite auditing **40 machine-checked theorems** across 7 specification modules (`IntervalAlgebra`, `VcfNormalize`, `ParallelMonoid`, `RecipeDag`, `ModPileupMonoid`, `GenomicIndex`, `ParallelBgzf`: BED interval merge/complement/slop algebra, VCF Tan et al. haplotype-preserving normalization & parsimony, ADR-0006 parallel monoid determinism, ADR-0011/0016 DAG acyclicity & wave-decomposed stage-cut streaming, ADR-0018 intraoperative methylation pileup commutative-monoid invariance, ADR-0017 SAMv1/CSIv1 `VirtualOffset` & `reg2bins` region-query soundness, and ordered block-parallel BGZF determinism & lossless round-trip), surfaced directly on `moonwater.dev` with inspectable source code. Tier 2a specification proofs only—not Rust implementation extraction or Tier 3 clinical validation.
- **Tier 2b Executable Conformance, Ugly-Data Gauntlet & Public Real-Data Differential Corpus ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py), [docs/differential-characterization.md](docs/differential-characterization.md))**:
  - Executable Tier 2b conformance harness ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py), supporting `--report-md` Lab IQ/OQ verification reports with AMP/CAP/ISO 20397-2 IQ/OQ/PQ traceability matrix covering all 44 tools and 17 recipes), 28-case Real-World Ugly-Data Gauntlet ([`validation/differential/ugly_data_gauntlet.py`](validation/differential/ugly_data_gauntlet.py)), pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` verifier ([`validation/indexing/verify_reference.py`](validation/indexing/verify_reference.py)), reproducible public real-data differential characterization (`validation/differential/`), seeded differential fuzzing ([`validation/differential/fuzz_differential.py`](validation/differential/fuzz_differential.py)), and PyTorch frozen-model MLP numerical equivalence verification ([`validation/mlp-infer/verify_pytorch_equivalence.py`](validation/mlp-infer/verify_pytorch_equivalence.py)) cross-checking Moonwater microtools and multi-port DAG recipes live against `seqkit v2.3.0`, `bedtools v2.31.1`, `bcftools 1.19`, `bgzip`, `samtools 1.19.2`, and `tabix (htslib) 1.19`.
- **Agent-first unified CLI, concurrency layers, indexing, Error Contract v2, provenance receipts & skill**:
  - [`crates/cli`](crates/cli/README.md) (`moonwater` v1.7.0): single binary for machine-readable discovery (`list --json`, `describe --json`), offline self-check (`doctor [--json]`), `--version`, `--echo-config`, trailing positional `[FILE]`, 6 explicit zero-guessing single-file shortcuts (`seq-stats --format`, `bam-stats`, `vcf-stats`, `bed-stats`, `gff-stats --format`, `seq-detect`), exact JSON-config execution (`run --config`, including multi-input `--input-port <name>=<path>` for all **17** two-input tools, variadic `--input-port` for `bam-cat`, and `--reference-fai` for GRCh38-safe bounded-RAM `vcf-normalize`/`bed-nuc`), pure-Rust random-access indexing (`faidx`, `slice` across `.bai`/`.tbi`/`.csi`), in-process linear, 1→N fan-out, and multi-port DAG recipe validation/execution (`check-recipe`, `run-recipe`), explicit opt-in `--decompress gzip` and repeatable `--decompress-port <port>=gzip` at the I/O boundary (never auto-guessed; bounded by `--max-output-bytes` / `--max-decompressed-bytes`), self-certifying provenance receipts (`--receipt`, `verify-receipt`), offline source copying (`copy`), ready-to-compile standalone vendoring (`vendor --list`, `vendor <tool-id> --out <dir>`), local recipe compilation (`compile-recipe`), and the offline MCP stdio server (`mcp`).
  - **Local compiled recipes, Phase E fusion, offline MCP server & GitHub Action ([ADR-0022](docs/decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md), [ADR-0024](docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md), [ADR-0025](docs/decisions/0025-phase-e-bioinformatics-fusion-compiler.md))**: `moonwater compile-recipe` emits an inspectable standalone Cargo workspace + `COMPILED_RECIPE_MANIFEST.json` (`native`, `wasm32-unknown-unknown` including streaming browser WASM targeting `moonwater-stream-v1` + `abi-v2`, `wasm32-wasip1`; default-on Phase E `BamFanout`/`SeqFilterFanout`/`VcfPipeline` fusion with `--no-fuse` opt-out, explicit `StreamEdge`, `ExtFanoutGroup` concurrent external-input fan-out streaming, and `StageCut` buffers; pure-`std` 100% air-gapped, ADR-0004 `flate2`-backed recipes require only the 6 cached pure-Rust crates); `moonwater mcp` exposes a zero-dependency, `#![forbid(unsafe_code)]`, strictly offline JSON-RPC 2.0 stdio server (`--root`, `--read-only`, `--max-inline-bytes`, 10 tools, 2 catalog + 17 recipe resources) with ready-to-paste client configs in [`examples/mcp/`](examples/mcp/README.md); [`action.yml`](action.yml) (`uses: gmAnthony/Moonwater@v1.7.0`) provides a zero-third-party composite GitHub Action wrapping `install.{sh,ps1}` with fail-closed `SHA256SUMS.txt` verification; and `benchmarks/agent_eval/run_agent_benchmark.py` runs a 12-task deterministic stdlib Python MCP protocol & policy benchmark (not an LLM reasoning or clinical benchmark).
  - **Error Contract v2 ([ADR-0010](docs/decisions/0010-error-contract-v2.md))**: compact canonical JSON stderr by default (plus presentation-only `--error-format <json|text>`) with structured `tool`/`step`/`port`/`line`/`record`/`hint` context, refined `EXIT_CONFIG` (`3`) kinds (`invalid_usage`, `unknown_tool`, `invalid_config`, `incompatible_recipe`, `unsupported_topology`), contract exit codes (`0`/`1`/`2`/`3`/`4`), and tested PHI-safe diagnostics.
  - **Layer 1 bounded streaming pipes, 1→N fan-out, & multi-port DAGs ([ADR-0005](docs/decisions/0005-bounded-edge-pipes-and-backpressure.md), [ADR-0009](docs/decisions/0009-single-pass-fanout-recipes.md), [ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md), [ADR-0016](docs/decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md))**: `moonwater run-recipe` streams concurrent linear, fan-out, and multi-port DAG stages in-process across fixed-capacity 256 KiB recycled-chunk pipes with blocking backpressure and zero intermediate temp files.
  - **Layer 2 deterministic intra-tool parallelism ([ADR-0006](docs/decisions/0006-deterministic-intra-tool-parallelism.md), [ADR-0017](docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0019](docs/decisions/0019-clinical-and-cohort-plumbing-primitives.md))**: `--threads <N|auto>` execution setting (defaults to `auto` on native CLI per ADR-0006 Amendment, `1` on `wasm32` and Rust library APIs) across **20** microtools (8 sequence/variant tools, `bgzf-compress`, `bcf-to-vcf`, `vcf-to-bcf`, all 8 BAM tools via parallel BGZF, and `mlp-infer`) and recipes containing them, implemented with pure Rust `std` under `#![forbid(unsafe_code)]` with bit-for-bit identical output to `--threads 1`.
  - **Self-certifying execution provenance receipts ([ADR-0008](docs/decisions/0008-self-certifying-provenance-receipts.md))**: `--receipt <FILE>` and offline `verify-receipt` emit and verify canonical, privacy-safe `schemaVersion: "1"` SHA-256 receipts (zero timestamps, hostnames, file paths, or execution settings)—byte-for-byte compatible between the `moonwater` CLI and the browser WebAssembly workbench.
  - [`skills/moonwater/SKILL.md`](skills/moonwater/SKILL.md): ready-to-load agent skill for deterministic tool discovery, invocation, multi-input ports, multi-port DAG recipes, receipt verification, Error Contract v2 recovery, and source vendoring.
- **Distribution, GitHub Action, OCI containers & LMIC offline air-gapped bundles ([docs/distribution.md](docs/distribution.md))**:
  - 1-command checksum-verifying installers (`install.sh` / `install.ps1`), zero-third-party composite GitHub Action (`uses: gmAnthony/Moonwater@v1.7.0`, [`action.yml`](action.yml), verified by `scripts/ci/test-action.py`), 4-target prebuilt native CLI binaries (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc` `.zip`) with `SHA256SUMS.txt`, signed multi-arch `FROM scratch` (`ghcr.io/gmanthony/moonwater:1.7.0`) and workflow (`:1.7.0-workflow`) OCI images + Nextflow/Snakemake/WDL Pre-Flight QC subworkflows (`examples/workflows/`), multi-arch Homebrew formula (`Formula/moonwater.rb`), PyPI OIDC Trusted Publishing for the self-contained zero-dependency Python SDK (`Development Status :: 5 - Production/Stable`, 4-target wheels including static zero-glibc musl Linux `manylinux_2_28_*.musllinux_1_2_*` wheels), npm OIDC Trusted Publishing (`.github/workflows/publish-npm.yml`) for `@moonwater/wasm`, and self-verifying **LMIC air-gapped offline bundles** pairing the native binary, the full static offline `moonwater.dev` WASM catalog, `verify-offline.sh` / `verify-offline.ps1`, and a CSP-hardened localhost server (`serve-offline.py`). Rust crates stay `publish = false` (`moonwater vendor` / pinned git dependencies per [ADR-0015](docs/decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md)).
- **Zero-dependency typed Python SDK**: [`python/`](python/README.md)
  (`python/moonwater` v1.7.0, `Development Status :: 5 - Production/Stable`)
  provides a Python 3.10+ stdlib-only, PEP 561 typed subprocess client bundling
  the native CLI binary inside 4-target wheels (including static zero-glibc musl
  Linux `manylinux_2_28_*.musllinux_1_2_*` wheels), covering all **44**
  microtools (including dedicated typed helpers for `bam_cat` and `bam_index`
  with variadic `input_ports` support), all **17** curated recipes (including
  `run_recipe(input_ports=...)` for ADR-0011 multi-port & ADR-0026 variadic DAGs),
  `Moonwater.doctor()`, pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` indexing
  (`faidx()`, `slice_region()`, `reference_fai`), explicit `decompress="gzip"`
  and `decompress_ports`, `ExecLimits` (including `threads`, `max_input_bytes`,
  and `max_decompressed_bytes`), ADR-0008 `receipt_path` / `verify_receipt`,
  `vendor`, and structured ADR-0010 contract exceptions without duplicating
  scientific code in Python.
- **Companion catalog, Offline Visual Recipe Composer & streaming local WASM workbench**: [`web/`](web/README.md)
  (published via Vercel at [moonwater.dev](https://moonwater.dev) from official
  release snapshot **`v1.7.0`**) is a searchable static catalog of all **44**
  versioned tool contracts (**42 `released` frozen at `1.0.0`** + **2
  `experimental` at `0.1.0`**) and **17** curated recipes (**16 `released` at
  `1.0.0`** + `bam-cat-and-index@0.1.0`) with an inspectable **Source** tab,
  inspectable Lean 4 formal verification proof browser
  (`/about/validation/formal`), an **Offline Visual Recipe Composer**
  (`/recipes/composer`) for authoring, port-validating, executing in Chrome
  WASM (including fail-closed zero-import BYO-WASM steps), and exporting
  ADR-0009/ADR-0011/ADR-0014 DAG recipes and `moonwater compile-recipe` commands
  with zero uploads, route-level code-splitting, isolated worker-based
  `moonwater-abi-v1`, `moonwater-abi-v2`, and environment-aware
  **`moonwater-stream-v1` / `moonwater-stream-v2`
  ([ADR-0013](docs/decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0026](docs/decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md))**
  `File.slice()` streaming WASM workbenches across **34** microtools and browser
  DAG recipes, crash-resumable opt-in OPFS `StageCut` checkpoints & streaming
  output-to-disk sinks (`Stream output to disk`) in the Recipe Runner, live CLI
  command snippets, printable contract-only QC summary cards, plus browser
  ADR-0008 receipt download and offline verification. `scripts/seal-catalog.mjs`
  auto-discovers per-tool manifests (`crates/*/moonwater-tool.json`) and curated
  recipes (`recipes/*.json`), verifying compiled WASM modules against
  independent goldens when sealing the catalog. Every tool and recipe keeps
  `scientificValidation: "not-provided"`.

## Governance and documentation

- [CONSTITUTION.md](CONSTITUTION.md) — governing design policy (v0.9),
  priorities, scientific evidence & verification philosophy, dependency rules,
  and licensing
- [docs/roadmap.md](docs/roadmap.md) ([published live at `moonwater.dev/about/roadmap`](https://moonwater.dev/about/roadmap)) — product roadmap (North Star, scope tiers, anti-drift gates, evidence ladder, Goals 1–3, and shipped milestones through `v1.7.0` under [ADR-0024](docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md)–[ADR-0030](docs/decisions/0030-standalone-wasm-sha256-helper.md))
- [docs/formal-verification.md](docs/formal-verification.md) — Lean 4 formal
  verification pilot (40 machine-checked Tier 2a specification theorems)
- [docs/distribution.md](docs/distribution.md) — GitHub Action, Homebrew, PyPI,
  npm, OCI containers, GitHub Releases, and LMIC air-gapped offline bundle guide
- [CHANGELOG.md](CHANGELOG.md) — release history (`v0.1.0`–`v1.7.0`)
- [docs/catalog-specification.md](docs/catalog-specification.md) — companion
  catalog website and WASM workbench specification
- [docs/agentic-development.md](docs/agentic-development.md) — task lifecycle,
  validation gates, and human/agent authority boundaries (v0.3)
- [docs/for-agents.md](docs/for-agents.md) — guide for external AI agents building CLI, Python, `@moonwater/wasm`, and `moonwater mcp` workflows (paired with auto-generated [`moonwater.dev/llms.txt`](web/public/llms.txt))
- [AGENTS.md](AGENTS.md) — short working instructions for coding agents developing Moonwater
- [skills/moonwater/SKILL.md](skills/moonwater/SKILL.md) — agent skill for
  using Moonwater microtools via the `moonwater` CLI
- [docs/decisions/](docs/decisions/) — recorded maintainer architecture,
  scientific, licensing, concurrency, multi-input ABI, provenance, error
  contract, multi-port DAG, optional format adapter, streaming WASM ABI,
  embeddable SDK/inference, `v1.0.0` contract freeze, placement-aware waves,
  `v1.2.0` indexing/BAM transforms, oncology track, clinical/cohort plumbing,
  OPFS memory hardening, `v1.4.0` install/UX, local compiled recipes / offline
  MCP, Phase E fusion, variadic streaming (`bam-cat`/`bam-index`), BGZF
  compression policy, and standalone WASM SHA-256 decisions (`ADR-0001`–`ADR-0030`)

## Repository layout

| Path | Role |
| --- | --- |
| `action.yml` | Zero-third-party composite GitHub Action (`uses: gmAnthony/Moonwater@v1.7.0`) wrapping `scripts/packaging/install.{sh,ps1}` with fail-closed `SHA256SUMS.txt` verification |
| `crates/` | Cargo workspace for all 44 Rust microtools, 44 WASM wrappers, standalone `sha256-wasm`, shared plumbing (`seqio` + `.fai`, `bedio`, `vcfio`, `gffio`, `bamio` + `.bai`/`.tbi`/`.csi`, `bcfio`, `wasm-abi`), optional boundary adapters (`bgzf-compress`, `gzip-decompress`, `bam-*`, `bcf-to-vcf`, `vcf-to-bcf`), Tier B inference (`mlp-infer`), and unified `moonwater` CLI (`cli`) |
| `packages/` | Zero-dependency embeddable `@moonwater/wasm` JS/TS SDK (`packages/moonwater-wasm/`) for browsers and Node 22+ |
| `examples/` | Copy-pasteable zero-upload `@moonwater/wasm` browser portal starters ([`examples/browser-pipeline-starter/`](examples/browser-pipeline-starter/README.md), [`examples/oncology-preflight-portal/`](examples/oncology-preflight-portal/README.md)), BYOW MLP exporter ([`examples/byow-mlp-export/`](examples/byow-mlp-export/README.md)), offline MCP client templates ([`examples/mcp/`](examples/mcp/README.md)), Nextflow/Snakemake/WDL workflow modules ([`examples/workflows/`](examples/workflows/README.md)), and reproducible End-to-End Proof Points ([`examples/proof-point-end-to-end/`](examples/proof-point-end-to-end/README.md)) |
| `recipes/` | 17 curated linear, fan-out (ADR-0009), multi-port DAG (ADR-0011/ADR-0014/ADR-0018), & variadic streaming (ADR-0026) recipe manifests covering sequence QC, interval stats, clinical VCF/BAM panel QC, nanopore methylation probe prep, intraoperative methylation accumulation, RNA chimeric fusions/ITDs, Tumor–Normal panel QC, genome-wide CNV/GC/BAF binning, cross-build contig harmonization, BAM concatenation/indexing, and frozen-model MLP inference |
| `formal/lean/` | Zero-dependency Lean 4 (`v4.36.0`) formal verification pilot (40 machine-checked Tier 2a specification theorems, zero `sorry`, zero custom axioms) |
| `python/` | Zero-dependency typed Python 3.10+ SDK (`python/moonwater`) and stdlib `unittest` conformance suite |
| `validation/` | Independent Python reference verifiers, executable Tier 2b conformance harness ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py), with `--report-md` Lab IQ/OQ reports), 28-case Real-World Ugly-Data Gauntlet ([`validation/differential/ugly_data_gauntlet.py`](validation/differential/ugly_data_gauntlet.py)), `.fai`/`.bai`/`.tbi`/`.csi` verifier ([`validation/indexing/verify_reference.py`](validation/indexing/verify_reference.py)), oncology intraoperative benchmark harness (`validation/oncology/`), real-tool differential suite & seeded fuzzer ([`validation/differential/fuzz_differential.py`](validation/differential/fuzz_differential.py)), PyTorch MLP numerical equivalence verifier ([`validation/mlp-infer/verify_pytorch_equivalence.py`](validation/mlp-infer/verify_pytorch_equivalence.py)), and public real-data corpus |
| `benchmarks/` | Reproducible zero-dependency native, ADR-0005 recipe, ADR-0009 fan-out, ADR-0011 multi-port DAG, ADR-0006 `--threads`, WebAssembly benchmark harness (`run_benchmarks.py`, `wasm_bench.mjs`), and 12-task deterministic MCP protocol & policy benchmark (`agent_eval/run_agent_benchmark.py`) |
| `skills/` | Agent skills (`skills/moonwater/SKILL.md`) for deterministic CLI and copy-paste adoption |
| `Formula/` | Homebrew formula (`Formula/moonwater.rb`) rendered deterministically from release `SHA256SUMS.txt` |
| `calibration/` | Development-only `calibration-abi-v1` WASM fixture module (excluded from the workspace so its lockfile and output path stay isolated) |
| `web/` | Static Vite + React + TypeScript catalog, Offline Visual Recipe Composer, WASM workbench, browser receipt verifier, Lean 4 proof viewer, and live recipe runner (see [`web/README.md`](web/README.md)) |
| `scripts/` | Catalog sealing (`seal-catalog.mjs`), offline bundle builder (`build-offline-bundle.mjs`), packaging helpers (`scripts/packaging/`), atomic benchmark updater (`apply-benchmarks.py`), Node WASI test runner (`wasi-runner.mjs`), dependency guard (`scripts/ci/check-deps.py`), and CI scripts (`scripts/ci/rust.sh`) |
| `docs/` | Roadmap, design system, formal verification pilot, distribution guide, ecosystem comparison, specifications, development guide, and Architecture Decision Records (`ADR-0001`–`ADR-0030`) |

## Commands

From the repository root, with Rust, Python 3.10+, and Node 22:

### Rust workspace & calibration module

```bash
python3 scripts/ci/check-deps.py
scripts/ci/rust.sh fmt
scripts/ci/rust.sh clippy
scripts/ci/rust.sh test
scripts/ci/rust.sh wasm

# Run workspace tests on 32-bit WASI under Node's built-in WASI runtime
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 --workspace
```

### Python SDK

```bash
cargo build --locked -p moonwater-cli --bin moonwater
PYTHONPATH=python MOONWATER_BIN="$PWD/target/debug/moonwater" \
  python3 -m unittest discover -s python/tests -v
```

### Quick install, `moonwater doctor`, CLI shortcuts & vendoring

Install scripts, 4-target prebuilt native `moonwater` CLI archives
(`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
`aarch64-apple-darwin`, and `x86_64-pc-windows-msvc` `.zip`, with
`SHA256SUMS.txt`), Homebrew tap sync (`Formula/moonwater.rb`), self-contained
PyPI platform wheels, and self-verifying **LMIC air-gapped offline bundles** are
managed by [`.github/workflows/release.yml`](.github/workflows/release.yml) and
[`.github/workflows/publish-python.yml`](.github/workflows/publish-python.yml)
on `v*` tags (see [docs/distribution.md](docs/distribution.md) and
[ADR-0021](docs/decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md)).

```bash
# 1-command checksum-verified CLI install (Linux x86_64/arm64, macOS arm64)
curl -fsSL https://raw.githubusercontent.com/gmAnthony/Moonwater/main/scripts/packaging/install.sh | bash

# Verify installation, SHA-256 vectors, and in-memory receipt round-trip offline
moonwater --version
moonwater doctor --json

# Explicit zero-guessing single-file shortcuts (identical outputs & receipts to `moonwater run`)
moonwater seq-stats --format fastq --echo-config reads.fq --receipt reads.receipt.json
moonwater bam-stats alignments.bam --receipt bam.receipt.json
moonwater vcf-stats --include-sv-breakdown calls.vcf --receipt vcf.receipt.json
moonwater bed-stats targets.bed
moonwater gff-stats --format gff3 genes.gff3
moonwater seq-detect unknown.seq
```

From any standalone `moonwater` binary, you can vendor zero-dependency Rust
source offline into your own project:

```bash
# List all 44 vendoreable tools and exact emitted files
moonwater vendor --list

# Pure-std tools (seq-detect, chrom-rename): emit single Rust source file (verbatim) + README.md
moonwater vendor moonwater.seq-detect --out ./vendor/moonwater

# seqio / bedio / vcfio / gffio-backed tools: emit standalone Cargo path crates (0 external crates)
moonwater vendor moonwater.vcf-normalize --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-vcf-normalize/Cargo.toml
```

### Benchmarks & same-machine catalog updates

```bash
# Measure all 44 tools on one quiet local machine and atomically update tool manifests
python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local-standard.json \
  && python3 scripts/apply-benchmarks.py --require-all benchmarks/results/local-standard.json
```

See [`benchmarks/README.md`](benchmarks/README.md) for presets, ADR-0005
recipe comparisons, ADR-0009 fan-out comparisons, ADR-0006 `--threads` scaling
sweeps, and WASM measurements.

### Local compiled recipes, offline MCP server, GitHub Action & agent protocol benchmark ([ADR-0022](docs/decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md), [ADR-0024](docs/decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md))

```bash
# Emit and compile a standalone Cargo workspace + COMPILED_RECIPE_MANIFEST.json offline
moonwater compile-recipe recipes/filter-and-stats.json --out ./build/filter-and-stats --target native --profile release --verify-input sample.fa

# Run the zero-dependency offline MCP JSON-RPC 2.0 stdio server (copy-paste client configs in examples/mcp/)
moonwater mcp --root /path/to/workspace --read-only --max-inline-bytes 262144

# Validate the composite GitHub Action (action.yml, uses: gmAnthony/Moonwater@v1.7.0) and offline MCP templates
python3 scripts/ci/test-action.py --cli-bin ./target/debug/moonwater
python3 examples/mcp/test_mcp_configs.py --cli-bin ./target/debug/moonwater

# Run the 12-task deterministic stdlib Python MCP protocol & policy benchmark (not an LLM reasoning or clinical benchmark)
python3 benchmarks/agent_eval/run_agent_benchmark.py --cli-bin ./target/release/moonwater
```

### Catalog website

```bash
npm install --prefix web
npm run seal        # Rewrites web/public/catalog/ and the e2e test catalog; do not hand-edit
npm test
npm run lint
npm run dev
npm run build
npm run test:e2e
```

See [`web/README.md`](web/README.md) for catalog fixtures, Content Security
Policy headers (`web/deploy-headers.txt`), tested browser matrix, and privacy
details.

## Contributing, Security & License

- See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.
- See [SECURITY.md](SECURITY.md) for Private Vulnerability Reporting and PHI/redaction rules.
- Core Moonwater microtools, `packages/moonwater-wasm/`, `python/`, and `calibration/` are dual-licensed under `MIT OR Apache-2.0` ([LICENSE-MIT](LICENSE-MIT) / [LICENSE-APACHE](LICENSE-APACHE); see [ADR-0001](docs/decisions/0001-licensing-source-model-and-first-tool.md) and [CONSTITUTION.md](CONSTITUTION.md), Article 11).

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

**Links:** [Catalog (`moonwater.dev`)](https://moonwater.dev) · [Ecosystem Comparison](docs/ecosystem-comparison.md) · [GitHub Releases & `SHA256SUMS.txt`](https://github.com/gmAnthony/Moonwater/releases) · [OCI Containers (GHCR)](https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater) · [Nextflow / Snakemake / WDL](examples/workflows/README.md) · [`@moonwater/wasm` on npm](https://www.npmjs.com/package/@moonwater/wasm) · [`moonwater` on PyPI](https://pypi.org/project/moonwater/) · [CI & Lean 4 Runs](https://github.com/gmAnthony/Moonwater/actions)

## Project status (`v1.1.0` release)

Under [ADR-0015](docs/decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md)
and [ADR-0016](docs/decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md),
the **32 Tier A microtools** across 8 domains and **12 curated recipes** remain
frozen at **`1.0.0` (`maturity: "released"`)** with Constitution Article 12
SemVer guarantees, while `v1.1.0` ships placement-aware wave scheduling,
machine-checked `dataFlow` profiles across all 33 tools, WASM scratch-buffer
reuse + lockstep `moonwater-stream-v1` fusion, 24 Lean 4 formal proofs, and
the Visual Recipe Composer data-flow simulator. Tier B frozen-model inference
(`moonwater.mlp-infer`) and its recipe
(`moonwater.nanopore-methylation-to-mlp-infer`) remain at **`0.1.0`
(`maturity: "experimental"`)**. All 33 microtools and 13 curated recipes retain
`scientificValidation: "not-provided"` (component conformance is verified
byte-for-byte against independent Python reference implementations, the Tier 2b
conformance harness, and real bioinformatics tools on synthetic and public
real-data fixtures; biological or clinical assay validation is not claimed):

- **Shared plumbing & embeddable SDK**:
  - [`crates/seqio`](crates/seqio/README.md): streaming plain-text FASTA and FASTQ readers, push decoders (`PushSeqDecoder`), and writers (0 external dependencies).
  - [`crates/bedio`](crates/bedio/README.md): streaming plain-text BED3+ reading, canonical BED3 writing, `.chrom.sizes` / `.fa.fai` genome-table parsing, and canonical contig normalization (0 external dependencies).
  - [`crates/vcfio`](crates/vcfio/README.md): streaming plain-text VCF 4.x reading for native and WebAssembly targets (0 external dependencies).
  - [`crates/gffio`](crates/gffio/README.md): streaming plain-text GFF3 and GTF 9-column gene annotation reading with strict coordinate/attribute validation and `##FASTA` termination (0 external dependencies).
  - `crates/bamio`: streaming SAMv1 §4.1/§4.2 BGZF BAM header, record, push decoder (`PushBamDecoder`), writer (`BamWriter`/`BgzfWriter`), CIGAR/long-CIGAR (`CG:B,I`), and auxiliary tag (`MM`/`ML`) codec reusing ADR-0004 pure-Rust `flate2` (0 new external crates, `#![forbid(unsafe_code)]`).
  - `crates/wasm-abi`: isolates the frozen `1.0.0` `moonwater-abi-v1` (single-input), `moonwater-abi-v2` (multi-input named ports, [ADR-0007](docs/decisions/0007-multi-input-contracts-and-wasm-abi-v2.md)), and additive `moonwater-stream-v1` (chunked streaming push/drain ABI across 25 high-volume WASM microtools with reusable linear-memory scratch buffers, [ADR-0013](docs/decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0016](docs/decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md), [ADR-0017](docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md)) linear-memory FFI boundaries (zero host imports).
  - [`packages/moonwater-wasm`](packages/moonwater-wasm/README.md) (`@moonwater/wasm` v1.1.0, [ADR-0014](docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md), [ADR-0015](docs/decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0016](docs/decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md)): zero-dependency embeddable TypeScript/ESM SDK for browsers and Node 22+ (`inspectMoonwaterModule`, `createMoonwaterStreamSession`, `planRecipeWaves`, `runMoonwaterTool`, `runMoonwaterRecipe` with lockstep wave streaming, `IncrementalSha256`, environment-aware `File.slice()` streaming, and ADR-0008 receipts), published via npm OIDC Trusted Publishing (`.github/workflows/publish-npm.yml`).
  - [`examples/browser-pipeline-starter/`](examples/browser-pipeline-starter/README.md): copy-pasteable zero-upload `@moonwater/wasm` browser portal starter streaming local Nanopore BAM methylation → frozen-model MLP inference with ADR-0008 receipts (`scientificValidation: "not-provided"`, zero clinical weights shipped).
  - [`examples/proof-point-end-to-end/`](examples/proof-point-end-to-end/README.md): reproducible 2-command End-to-End Proof Points comparing Clinical Panel BAM + VCF QC (`clinical-panel-bam-vcf-qc`, plus optional `--giab-dir` NIST GIAB HG002 CMRG mode) against `bedtools`/`samtools`/`bcftools` and a 1,024-probe Nanopore Methylation → frozen-model MLP inference DAG (`nanopore-methylation-to-mlp-infer`) with byte-for-byte Native CLI == `@moonwater/wasm` output & ADR-0008 receipt parity (`scientificValidation: "not-provided"`).
- **38 microtools across 9 domains (32 `released` Tier A tools at `v1.0.0` + 6 `experimental` tools at `v0.1.0`: `allele-concordance`, `bam-chimeric`, `bam-redact`, `bam-filter`, `mod-pileup-merge`, `mlp-infer`) and 16 curated recipes**:
  - **Sequence** (`crates/seq-*`, `crates/fastq-*`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/seq-detect`](crates/seq-detect/README.md) (`moonwater.seq-detect` v1.0.0): exact $O(1)$-space leading-byte format detector (`fasta`, `fastq`, `compressed` gzip/bzip2/xz/zstd, `empty`, `unknown`; pure Rust `std`, zero dependencies).
    - [`crates/seq-filter`](crates/seq-filter/README.md) (`moonwater.seq-filter` v1.0.0): exact $O(1)$-record-memory streaming FASTA/FASTQ filter (`minLength`, `maxLength`, `maxNBases`, `lineWidth`, optional deterministic `--threads <N>`).
    - [`crates/seq-kmer`](crates/seq-kmer/README.md) (`moonwater.seq-kmer` v1.0.0): exact 2-bit-packed DNA/RNA canonical $k$-mer counter ($1 \le k \le 31$, explicit `skip`/`reject` ambiguous-base policy, `minCount`, optional deterministic `--threads <N>`).
    - [`crates/seq-qual`](crates/seq-qual/README.md) (`moonwater.seq-qual` v1.0.0): exact $O(1)$-record-memory streaming Phred33/Phred64 FASTQ quality summary (`minQ`/`medianQ`/`maxQ`, `sumQ`, `q20Bases`/`q30Bases`, sparse `qHistogram`, optional deterministic `--threads <N>`).
    - [`crates/seq-revcomp`](crates/seq-revcomp/README.md) (`moonwater.seq-revcomp` v1.0.0): exact $O(1)$-record-memory streaming DNA/RNA IUPAC reverse-complement with case preservation, lockstep FASTQ quality reversal, and optional deterministic `--threads <N>`.
    - [`crates/seq-stats`](crates/seq-stats/README.md) (`moonwater.seq-stats` v1.0.0): exact streaming FASTA/FASTQ summary statistics (`recordCount`, lengths, N50/L50, base counts, optional deterministic `--threads <N>`).
    - [`crates/seq-trim`](crates/seq-trim/README.md) (`moonwater.seq-trim` v1.0.0): exact, fail-closed plain-text FASTQ trimmer with fixed 5'/3' cropping, exact full/partial-suffix 3' adapter cutting, `tail_threshold` and global argmax `mott` quality trimming, `minLength` filtering, and optional deterministic `--threads <N>`.
    - [`crates/fastq-pair-check`](crates/fastq-pair-check/README.md) (`moonwater.fastq-pair-check` v1.0.0): exact $O(L_{\max})$-RAM 2-input (`--input-port r1=... --input-port r2=...`, `moonwater-abi-v2`) lockstep paired-end FASTQ auditor catching swapped mates, ID mismatches, and truncated files (`idMatching`: `illumina`/`exact`, `mismatchPolicy`: `report`/`reject`).
  - **Intervals** (`crates/bed-*`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/bed-complement`](crates/bed-complement/README.md) (`moonwater.bed-complement` v1.0.0): deterministic 2-input (`--input-port intervals=... --input-port genome=...`, `moonwater-abi-v2`) exact genomic interval complement $[0, L_c) \setminus \bigcup_i [s_i, e_i)$ against `.chrom.sizes` / `.fa.fai` with `chromOrder` (`genome`/`lexicographic`) and fail-closed `chromMismatchPolicy` / bounds guardrails.
    - [`crates/bed-intersect`](crates/bed-intersect/README.md) (`moonwater.bed-intersect` v1.0.0): deterministic 2-input (`--input-port a=... --input-port b=...`, `moonwater-abi-v2`) BED3+ interval intersection and overlap filter (`mode`: `intersect`, `keep-a`, `exclude-a`).
    - [`crates/bed-map`](crates/bed-map/README.md) (`moonwater.bed-map` v1.0.0): deterministic 2-input (`--input-port targets=... --input-port values=...`, `moonwater-abi-v2`) BED3+/BED4+ numeric value mapping and aggregation (`count`, `sum`, `mean`, `median`, `min`, `max`, exact rational `threshold_call`) using exact base-10 arithmetic (zero IEEE 754 drift), verbatim target passthrough, optional `dropEmpty`, and fail-closed `chromMismatchPolicy` guardrails.
    - [`crates/bed-merge`](crates/bed-merge/README.md) (`moonwater.bed-merge` v1.0.0): exact deterministic BED3+ interval sorter and merger (`distance: 0..=1_000_000_000`, ASCII chromosome order).
    - [`crates/bed-nuc`](crates/bed-nuc/README.md) (`moonwater.bed-nuc` v1.0.0): exact 2-input (`--input-port intervals=... --input-port reference=...`, `moonwater-abi-v2`) genomic interval GC/AT content and per-base nucleotide counter (`pctAt`, `pctGc`, `numA`, `numC`, `numG`, `numT`, `numN`, `numOther`, `seqLen`) with explicit `gcDenominator` (`total` / `acgt`) and fail-closed bounds & `chromMismatchPolicy` guardrails (`bedtools nuc` parity).
    - [`crates/bed-sample`](crates/bed-sample/README.md) (`moonwater.bed-sample` v1.0.0): exact deterministic single-pass Algorithm R + `SplitMix64` + Lemire unbiased `u128` reservoir sampler for plain-text BED3+ streams (`sampleSize`, explicit `seed`, `order`: `input`/`shuffled`, `whenFewer`: `keep_all`/`reject`), preserving all BED3+ columns verbatim.
    - [`crates/bed-slop`](crates/bed-slop/README.md) (`moonwater.bed-slop` v1.0.0): streaming $O(G + L_{\max})$-RAM 2-input (`--input-port intervals=... --input-port genome=...`, `moonwater-abi-v2`) BED3+ interval extension clamped to $[0, L_c]$ with optional fail-closed strand-aware 5'/3' extension (`strandAware`) and verbatim BED4+ passthrough.
    - [`crates/bed-stats`](crates/bed-stats/README.md) (`moonwater.bed-stats` v1.0.0): exact genome-wide and per-chromosome BED3+ interval statistics (`intervalCount`, `totalBases`, union `mergedBases`, `mergedIntervalCount`, `minLength`, exact discrete lower `medianLength`, `maxLength`).
    - [`crates/bed-windows`](crates/bed-windows/README.md) (`moonwater.bed-windows` v1.0.0): exact $O(G + L_{\max})$-RAM fixed-width or sliding-window genome tiling (`windowSize`, optional `stepSize`, `minWindowSize`, `emitName`) across `.chrom.sizes` / `.fa.fai` genomes (`bedtools makewindows` parity for genome-wide CNV binning and cytogenetics tiling).
  - **Variants** (`crates/vcf-*`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/vcf-bed-intersect`](crates/vcf-bed-intersect/README.md) (`moonwater.vcf-bed-intersect` v1.0.0): streaming 2-input (`--input-port variants=... --input-port regions=...`, `moonwater-abi-v2`) VCF 4.x × BED3+ panel filter (`mode`: `keep`/`exclude`) with explicit `chromMismatchPolicy` (`reject`/`ignore`) guardrail catching silent `chr1` vs `1` / `chrM` vs `MT` mismatches.
    - [`crates/vcf-concordance`](crates/vcf-concordance/README.md) (`moonwater.vcf-concordance` v1.0.0): exact 2-input (`--input-port truth=... --input-port query=...`, `moonwater-abi-v2`) site-level (`site_pos`) or exact-allele (`exact_allele`) variant concordance (`TP`/`FP`/`FN`, 6-decimal round-half-to-even `precision`/`recall`/`f1`, per-chromosome `byChrom`, optional single-sample `genotypeStats` with `phaseSensitive`) plus silent contig-naming mismatch rejection (explicitly not a haplotype-graph engine).
    - [`crates/vcf-filter`](crates/vcf-filter/README.md) (`moonwater.vcf-filter` v1.0.0): exact $O(H + L_{\max})$-space streaming plain-text VCF 4.x record filter (`passOnly`, `biallelicOnly`, strict site `variantType`, exact arbitrary-precision decimal `minQual`, orthogonal `missingQualPolicy`, exact `chrom` match, optional deterministic `--threads <N>`).
    - [`crates/vcf-normalize`](crates/vcf-normalize/README.md) (`moonwater.vcf-normalize` v1.0.0): exact 2-input (`--input-port variants=... --input-port reference=...`, `moonwater-abi-v2`) Tan, Abecasis & Kang (2015) joint parsimony and left-alignment of plain-text VCF 4.x records against a FASTA reference with explicit `refMismatchPolicy` (`reject`/`skip`) and `chromMismatchPolicy` guardrails.
    - [`crates/vcf-stats`](crates/vcf-stats/README.md) (`moonwater.vcf-stats` v1.0.0): exact $O(L_{\max} + C)$-space streaming VCF 4.x variant summary statistics (`sampleCount`, `recordCount`, `passCount`, `snpCount`, `tsCount`, `tvCount`, `indelCount`, `mnpCount`, `multiallelicCount`, `otherCount`, ASCII-sorted per-chromosome breakdowns, optional deterministic `--threads <N>`).
  - **Annotations** (`crates/gff-*`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/gff-stats`](crates/gff-stats/README.md) (`moonwater.gff-stats` v1.0.0): exact GFF3/GTF summary statistics (`recordCount`, `seqidCount`, per-`seqid` spans, `featureTypeCounts`, `strandCounts`, `totalSpanBases`, `minLength`, exact discrete lower `medianLength`, `maxLength`; explicit `format`).
    - [`crates/gff-to-bed`](crates/gff-to-bed/README.md) (`moonwater.gff-to-bed` v1.0.0): streaming $O(L_{\max})$-RAM GFF3/GTF-to-BED3/BED6 projection (`[start - 1, end)`) with optional exact `featureType` filter and deterministic column-9 `nameAttribute` decoding.
  - **Privacy** (`crates/redact`, 0 external dependencies, `released` `v1.0.0`):
    - [`crates/redact`](crates/redact/README.md) (`moonwater.redact` v1.0.0): deterministic, grammar-preserving non-cryptographic anonymizer (*"keep the grammar, remove the biology"*) for plain-text FASTA, FASTQ, BED3+, and VCF 4.x bug reproducers (`SplitMix64` explicit `seed`, optional contig pseudonymization, deterministic per-contig coordinate shifts, INFO clearing/shape preservation; NOT encryption or legal HIPAA/GDPR certification).
  - **I/O & Contig Harmonization** (`crates/chrom-rename`, `crates/gzip-decompress`, `released` `v1.0.0`):
    - [`crates/chrom-rename`](crates/chrom-rename/README.md) (`moonwater.chrom-rename` v1.0.0): exact pure-`std` 2-input (`--input-port input=... --input-port aliases=...`, `moonwater-abi-v2`) chromosome/contig renamer for plain-text BED3+, VCF 4.x (including `##contig=<ID=...>` headers), GFF3/GTF (including `##sequence-region`), and `.chrom.sizes`/`.fa.fai` files with explicit `format` and `unmappedPolicy` (`reject`/`keep`/`drop`) plus fail-closed duplicate-output collision detection (0 external dependencies).
    - [`crates/gzip-decompress`](crates/gzip-decompress/README.md) (`moonwater.gzip-decompress` v1.0.0): exact streaming RFC 1952 single-member gzip, multi-member gzip, and BGZF decompression boundary adapter (`flate2` `rust_backend`, recorded in [ADR-0004](docs/decisions/0004-gzip-decompression-adapter-dependency.md); scientific-core crates remain strictly 0 external dependencies).
  - **Opt-in Compression** (`crates/bgzf-compress`, reusing ADR-0004 pure-Rust `flate2`, 0 new external crates, `released` `v1.0.0`):
    - [`crates/bgzf-compress`](crates/bgzf-compress/README.md) (`moonwater.bgzf-compress` v1.0.0): exact deterministic streaming SAMv1 §4.1 BGZF (`65,280`-byte blocks + canonical 28-byte EOF marker) and single-member RFC 1952 gzip compression boundary adapter (`MTIME=0`, `OS=255`, [ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md) Option 1A; scientific-core crates remain strictly 0 external dependencies).
  - **Alignments** (`crates/bam-allele-counts`, `crates/bam-depth`, `crates/bam-mod-pileup`, `crates/bam-stats`, reusing `moonwater-bamio` / ADR-0004 pure-Rust `flate2`, 0 new external crates, `released` `v1.0.0`):
    - [`crates/bam-allele-counts`](crates/bam-allele-counts/README.md) (`moonwater.bam-allele-counts` v1.0.0): exact streaming 2-input (`--input-port alignments=... --input-port sites=...`, `moonwater-abi-v2`) SAMv1 §4.2 BAM per-site allele read-count pileup (`A`/`C`/`G`/`T`/`N`/`del`, `refCount`/`altCount`, exact 6-decimal round-half-to-even `altFraction` for B-allele frequency / LOH & mosaicism prep) across VCF 4.x SNP panels with `minMapq`, `minBaseq`, `primaryOnly`, `nonSnpPolicy` (`reject`/`skip`), `CG:B,I` long CIGARs, and fail-closed `chromMismatchPolicy` without requiring a `.bai` index ([ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md) Option 2A, `#![forbid(unsafe_code)]`, 0 new external crates).
    - [`crates/bam-depth`](crates/bam-depth/README.md) (`moonwater.bam-depth` v1.0.0): exact streaming 2-input (`--input-port alignments=... --input-port targets=...`, `moonwater-abi-v2`) SAMv1 §4.2 BAM per-base coverage depth across BED3+ clinical panels (`meanDepth`/`minDepth`/`maxDepth`, exact `depthThresholds` `basesAtLeast`/`fractionAtLeast`, `countDeletions`, `CG:B,I` long CIGARs, and fail-closed `chromMismatchPolicy` without requiring a `.bai` index; [ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md) Option 2A, `#![forbid(unsafe_code)]`, 0 new external crates).
    - [`crates/bam-mod-pileup`](crates/bam-mod-pileup/README.md) (`moonwater.bam-mod-pileup` v1.0.0): exact streaming SAMv1 §1.7 `MM`/`ML` (and legacy `Mm`/`Ml`) BAM base-modification pileup (5mC, combined 5mC+5hmC, 6mA) projecting per-read calls through CIGAR alignments into 8-column BED3+ TSV composable directly with `moonwater.bed-map` ([ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md) Option 2A, `#![forbid(unsafe_code)]`, 0 new external crates).
    - [`crates/bam-stats`](crates/bam-stats/README.md) (`moonwater.bam-stats` v1.0.0): exact $O(n_{\text{ref}})$-memory streaming read-only SAMv1 §4.2 BAM alignment summary adapter emitting `samtools 1.19.2`-compatible `qcPass`/`qcFail` flagstat counters, per-reference mapped/unmapped `idxstats` counts (no `.bai` required), header metadata (`bgzfEofPresent`, `sortOrder`), `readLength`, `mapq`, and `cigarOps` (including SAMv1 §4.2.2 `CG:B,I` long CIGARs; [ADR-0012](docs/decisions/0012-optional-format-adapters-evaluation.md) Option 2A, `#![forbid(unsafe_code)]`, 0 new external crates).
  - **Inference (Tier B, `experimental` `v0.1.0`)**:
    - [`crates/mlp-infer`](crates/mlp-infer/README.md) (`moonwater.mlp-infer` v0.1.0, `maturity: "experimental"`, [ADR-0014](docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)): pure-Rust `#![forbid(unsafe_code)]`, zero-dependency deterministic `f64` frozen-model MLP inference runner over HuggingFace `safetensors` (`F32`/`F64`) with embedded `modelSha256`, `tsv` and `bed_values` inputs, and zero clinical weights shipped (`scientificValidation: "not-provided"`).
- **13 curated linear, fan-out, & multi-port DAG recipes (12 `released` `v1.0.0` + 1 `experimental` `v0.1.0`)**:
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
  - [`recipes/nanopore-methylation-to-mlp-infer.json`](recipes/nanopore-methylation-to-mlp-infer.json) (Multi-port DAG, [ADR-0014](docs/decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md): `alignments` → `bam-mod-pileup` + `probes` + `genome` → `bed-slop` → `bed-map` → `bed-sample` + `model` → `mlp-infer`; `experimental` `v0.1.0`, zero clinical weights shipped, `scientificValidation: "not-provided"`)
  - Verified across native CLI, `wasm32-wasip1`, browser WASM builds, independent Python reference scripts, the executable Tier 2b conformance harness ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py)), and public real-data differential suites under [`validation/`](validation/).
- **Lean 4 Formal Verification Pilot (`formal/lean/`, [docs/formal-verification.md](docs/formal-verification.md))**:
  - Zero-dependency, zero-`sorry`, zero-custom-axiom Lean 4 (`v4.36.0`) proof suite auditing **20 machine-checked theorems** over Moonwater's core specifications (BED interval merge & complement algebra, BED slop clamping, VCF Tan et al. haplotype-preserving normalization & idempotency, VCF concordance conservation laws, GFF-to-BED coordinate bijection, and ADR-0011 DAG acyclicity / determinism), surfaced directly on `moonwater.dev` with inspectable source code. Tier 2a specification proofs only—not Rust implementation extraction or Tier 3 clinical validation.
- **Tier 2b Executable Conformance & Public Real-Data Differential Corpus ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py), [docs/differential-characterization.md](docs/differential-characterization.md))**:
  - Executable Tier 2b conformance harness ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py), supporting `--report-md` Lab IQ/OQ verification reports) plus reproducible public real-data differential characterization (`validation/differential/`), seeded differential fuzzing ([`validation/differential/fuzz_differential.py`](validation/differential/fuzz_differential.py)), and PyTorch frozen-model MLP numerical equivalence verification ([`validation/mlp-infer/verify_pytorch_equivalence.py`](validation/mlp-infer/verify_pytorch_equivalence.py)) cross-checking Moonwater microtools and multi-port DAG recipes live against `seqkit`, `bedtools`, `bcftools`, `bgzip`, and `samtools` across synthetic edge-case fixtures, scale stress workloads, and public real genomics slices (GIAB, ClinVar, GENCODE, and public sequencing reads), documenting exact agreements and deliberate divergences transparently.
- **Agent-first unified CLI, concurrency layers, Error Contract v2, provenance receipts & skill**:
  - [`crates/cli`](crates/cli/README.md) (`moonwater` v1.0.0): single binary for machine-readable discovery (`list --json`, `describe --json`), exact JSON-config execution (`run --config`, including multi-input `--input-port <name>=<path>` for all 13 two-input tools: `bam-allele-counts`, `bam-depth`, `bed-complement`, `bed-intersect`, `bed-map`, `bed-nuc`, `bed-slop`, `chrom-rename`, `fastq-pair-check`, `mlp-infer`, `vcf-bed-intersect`, `vcf-concordance`, `vcf-normalize`), in-process linear, 1→N fan-out, and multi-port DAG recipe validation/execution (`check-recipe`, `run-recipe`), explicit opt-in `--decompress gzip` at the I/O boundary (never auto-guessed; bounded by `--max-output-bytes` / `--max-decompressed-bytes`), self-certifying provenance receipts (`--receipt`, `verify-receipt`), offline source copying (`copy --to --with-seqio --with-bedio --with-vcfio --with-gffio --with-tests`), and ready-to-compile standalone vendoring (`vendor --list`, `vendor <tool-id> --out <dir>`).
  - **Error Contract v2 ([ADR-0010](docs/decisions/0010-error-contract-v2.md))**: compact canonical JSON stderr by default (plus presentation-only `--error-format <json|text>`) with structured `tool`/`step`/`port`/`line`/`record`/`hint` context, refined `EXIT_CONFIG` (`3`) kinds (`invalid_usage`, `unknown_tool`, `invalid_config`, `incompatible_recipe`, `unsupported_topology`), contract exit codes (`0`/`1`/`2`/`3`/`4`), and tested PHI-safe diagnostics.
  - **Layer 1 bounded streaming pipes, 1→N fan-out, & multi-port DAGs ([ADR-0005](docs/decisions/0005-bounded-edge-pipes-and-backpressure.md), [ADR-0009](docs/decisions/0009-single-pass-fanout-recipes.md), [ADR-0011](docs/decisions/0011-multi-port-recipes-and-dag-execution.md))**: `moonwater run-recipe` streams concurrent linear, fan-out, and multi-port DAG stages in-process across fixed-capacity recycled-chunk pipes with blocking backpressure and zero intermediate temp files.
  - **Layer 2 deterministic intra-tool parallelism ([ADR-0006](docs/decisions/0006-deterministic-intra-tool-parallelism.md))**: explicit `--threads <N>` execution setting (`N >= 1`, default `1`; never auto-detects host CPU count) across 8 microtools (`seq-kmer`, `seq-revcomp`, `seq-stats`, `seq-qual`, `seq-filter`, `seq-trim`, `vcf-stats`, `vcf-filter`) and recipes containing them, implemented with pure Rust `std` under `#![forbid(unsafe_code)]` with bit-for-bit identical output to `--threads 1`.
  - **Self-certifying execution provenance receipts ([ADR-0008](docs/decisions/0008-self-certifying-provenance-receipts.md))**: `--receipt <FILE>` and offline `verify-receipt` emit and verify canonical, privacy-safe `schemaVersion: "1"` SHA-256 receipts (zero timestamps, hostnames, file paths, or execution settings)—byte-for-byte compatible between the `moonwater` CLI and the browser WebAssembly workbench.
  - [`skills/moonwater/SKILL.md`](skills/moonwater/SKILL.md): ready-to-load agent skill for deterministic tool discovery, invocation, multi-input ports, multi-port DAG recipes, receipt verification, Error Contract v2 recovery, and source vendoring.
- **Distribution & LMIC offline air-gapped bundles ([docs/distribution.md](docs/distribution.md))**:
  - Prebuilt native CLI binaries (`x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`) with `SHA256SUMS.txt`, Homebrew formula (`Formula/moonwater.rb`), PyPI OIDC Trusted Publishing for the zero-dependency Python SDK, npm OIDC Trusted Publishing (`.github/workflows/publish-npm.yml`) for `@moonwater/wasm`, and self-verifying **LMIC air-gapped offline bundles** pairing the native binary, the full static offline `moonwater.dev` WASM catalog, `verify-offline.sh`, and a CSP-hardened localhost server (`serve-offline.py`). Rust crates stay `publish = false` (`moonwater vendor` / pinned git dependencies per [ADR-0015](docs/decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md)).
- **Zero-dependency typed Python SDK**: [`python/`](python/README.md)
  (`python/moonwater` v1.0.0) provides a Python 3.10+ stdlib-only, PEP 561 typed
  subprocess client covering all 33 microtools (including `mlp_infer`,
  `bed_windows`, `bed_nuc`, `bam_allele_counts`, `chrom_rename`, `bed_map`,
  `bed_sample`, `bam_mod_pileup`, `bam_depth`, `bam_stats`, `bgzf_compress`,
  `vcf_normalize`, `vcf_concordance`, `gff_stats`, `gff_to_bed`, `redact`,
  `seq_trim`, and all 13 two-input tools), all 13 curated recipes
  (including `run_recipe(input_ports=...)` for ADR-0011 multi-port DAGs),
  explicit `decompress="gzip"`, `ExecLimits` (including `threads`,
  `max_input_bytes`, and `max_decompressed_bytes`), ADR-0008 `receipt_path` /
  `verify_receipt`, `vendor`, and structured ADR-0010 contract exceptions
  without duplicating scientific code in Python.
- **Companion catalog, Offline Visual Recipe Composer & streaming local WASM workbench**: [`web/`](web/README.md)
  (published via Vercel at [moonwater.dev](https://moonwater.dev) from official
  release snapshot **`v1.1.0`**) is a searchable static catalog of all 35
  versioned tool contracts (32 `released` at `1.0.0`, 3 `experimental` at
  `0.1.0`) and 13 curated recipes (12 `released` at `1.0.0`, 1 `experimental` at
  `0.1.0`) with an inspectable **Source** tab, inspectable Lean 4 formal
  verification proof browser (`/about/validation/formal`), an **Offline Visual
  Recipe Composer** (`/recipes/composer`) for authoring, port-validating,
  executing in Chrome WASM (including fail-closed zero-import BYO-WASM steps),
  and exporting ADR-0009/ADR-0011/ADR-0014 DAG recipes with zero uploads,
  isolated worker-based `moonwater-abi-v1`, `moonwater-abi-v2`, and
  environment-aware **`moonwater-stream-v1` ([ADR-0013](docs/decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md))**
  `File.slice()` streaming WASM workbenches across 22 microtools and browser DAG
  recipes, plus browser ADR-0008 receipt download and offline verification.
  `scripts/seal-catalog.mjs` auto-discovers per-tool manifests
  (`crates/*/moonwater-tool.json`) and curated recipes (`recipes/*.json`),
  verifying compiled WASM modules against independent goldens when sealing the
  catalog. Every tool and recipe keeps `scientificValidation: "not-provided"`.

## Governance and documentation

- [CONSTITUTION.md](CONSTITUTION.md) — governing design policy (v0.6),
  priorities, scientific evidence & verification philosophy, dependency rules,
  and licensing
- [docs/roadmap.md](docs/roadmap.md) — versioned product roadmap, verification
  philosophy, and milestone tracker
- [docs/formal-verification.md](docs/formal-verification.md) — Lean 4 formal
  verification pilot (24 machine-checked Tier 2a specification theorems)
- [docs/distribution.md](docs/distribution.md) — Homebrew, PyPI, npm, GitHub Releases,
  and LMIC air-gapped offline bundle guide
- [CHANGELOG.md](CHANGELOG.md) — release history (`v0.1.0`–`v1.0.0`)
- [docs/catalog-specification.md](docs/catalog-specification.md) — companion
  catalog website and WASM workbench specification
- [docs/agentic-development.md](docs/agentic-development.md) — task lifecycle,
  validation gates, and human/agent authority boundaries
- [AGENTS.md](AGENTS.md) — short working instructions for coding agents developing Moonwater
- [docs/for-agents.md](docs/for-agents.md) — guide for external AI agents building CLI, Python, and `@moonwater/wasm` pipelines (paired with auto-generated [`moonwater.dev/llms.txt`](web/public/llms.txt))
- [skills/moonwater/SKILL.md](skills/moonwater/SKILL.md) — agent skill for
  using Moonwater microtools via the `moonwater` CLI
- [docs/decisions/](docs/decisions/) — recorded maintainer architecture,
  scientific, licensing, concurrency, multi-input ABI, provenance, error
  contract, multi-port DAG, optional format adapter, streaming WASM ABI,
  embeddable SDK/inference, and `v1.0.0` contract-freeze decisions (`ADR-0001`–`ADR-0015`)

## Repository layout

| Path | Role |
| --- | --- |
| `crates/` | Cargo workspace for all 33 Rust microtools, 33 WASM wrappers, shared plumbing (`seqio`, `bedio`, `vcfio`, `gffio`, `bamio`, `wasm-abi`), optional boundary adapters (`bgzf-compress`, `gzip-decompress`, `bam-allele-counts`, `bam-depth`, `bam-mod-pileup`, `bam-stats`), Tier B inference (`mlp-infer`), and unified `moonwater` CLI (`cli`) |
| `packages/` | Zero-dependency embeddable `@moonwater/wasm` JS/TS SDK (`packages/moonwater-wasm/`) for browsers and Node 22+ |
| `examples/` | Copy-pasteable zero-upload `@moonwater/wasm` browser portal starter ([`examples/browser-pipeline-starter/`](examples/browser-pipeline-starter/README.md)) and reproducible End-to-End Proof Points ([`examples/proof-point-end-to-end/`](examples/proof-point-end-to-end/README.md)) comparing Clinical Panel BAM+VCF QC & 1,024-probe Nanopore Methylation → MLP inference across legacy Unix tools, Native CLI, and `@moonwater/wasm` |
| `recipes/` | 13 curated linear, fan-out (ADR-0009), & multi-port DAG (ADR-0011/ADR-0014) recipe manifests covering sequence QC, interval stats, clinical VCF/BAM panel QC, nanopore methylation probe prep, genome-wide CNV/GC/BAF binning, cross-build contig harmonization, and frozen-model MLP inference |
| `formal/lean/` | Zero-dependency Lean 4 (`v4.36.0`) formal verification pilot (20 machine-checked Tier 2a specification theorems, zero `sorry`, zero custom axioms) |
| `python/` | Zero-dependency typed Python 3.10+ SDK (`python/moonwater`) and stdlib `unittest` conformance suite |
| `validation/` | Independent Python reference verifiers, executable Tier 2b conformance harness ([`validation/tier2b/run_conformance.py`](validation/tier2b/run_conformance.py), with `--report-md` Lab IQ/OQ reports), real-tool differential suite & seeded fuzzer ([`validation/differential/fuzz_differential.py`](validation/differential/fuzz_differential.py)), PyTorch MLP numerical equivalence verifier ([`validation/mlp-infer/verify_pytorch_equivalence.py`](validation/mlp-infer/verify_pytorch_equivalence.py)), and public real-data corpus cross-checking microtools and recipes byte-for-byte |
| `benchmarks/` | Reproducible zero-dependency native, ADR-0005 recipe, ADR-0009 fan-out, ADR-0011 multi-port DAG, ADR-0006 `--threads`, and WebAssembly benchmark harness (`run_benchmarks.py`, `wasm_bench.mjs`) |
| `skills/` | Agent skills (`skills/moonwater/SKILL.md`) for deterministic CLI and copy-paste adoption |
| `Formula/` | Homebrew formula (`Formula/moonwater.rb`) rendered deterministically from release `SHA256SUMS.txt` |
| `calibration/` | Development-only `calibration-abi-v1` WASM fixture module (excluded from the workspace so its lockfile and output path stay isolated) |
| `web/` | Static Vite + React + TypeScript catalog, Offline Visual Recipe Composer, WASM workbench, browser receipt verifier, Lean 4 proof viewer, and live recipe runner (see [`web/README.md`](web/README.md)) |
| `scripts/` | Catalog sealing (`seal-catalog.mjs`), offline bundle builder (`build-offline-bundle.mjs`), packaging helpers (`scripts/packaging/`), atomic benchmark updater (`apply-benchmarks.py`), Node WASI test runner (`wasi-runner.mjs`), dependency guard (`scripts/ci/check-deps.py`), and CI scripts (`scripts/ci/rust.sh`) |
| `docs/` | Roadmap, formal verification pilot, distribution guide, specifications, development guide, and Architecture Decision Records (`ADR-0001`–`ADR-0015`) |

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

### Vendoring microtools, prebuilt CLI binaries & LMIC offline bundles

Prebuilt native `moonwater` CLI archives (`x86_64-unknown-linux-gnu` and
`aarch64-apple-darwin`, with `SHA256SUMS.txt`), Homebrew formula updates, PyPI
packages, and self-verifying **LMIC air-gapped offline bundles** are published
by [`.github/workflows/release.yml`](.github/workflows/release.yml) on `v*`
tags (see [docs/distribution.md](docs/distribution.md)). From any standalone
`moonwater` binary, you can vendor zero-dependency Rust source offline into
your own project:

```bash
# List all 33 vendoreable tools and exact emitted files
moonwater vendor --list

# Pure-std tools (seq-detect, chrom-rename): emit single Rust source file (verbatim) + README.md
moonwater vendor moonwater.seq-detect --out ./vendor/moonwater

# seqio / bedio / vcfio / gffio-backed tools: emit standalone Cargo path crates (0 external crates)
moonwater vendor moonwater.vcf-normalize --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-vcf-normalize/Cargo.toml
```

### Benchmarks & same-machine catalog updates

```bash
# Measure all 33 tools on one quiet local machine and atomically update tool manifests
python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local-standard.json \
  && python3 scripts/apply-benchmarks.py --require-all benchmarks/results/local-standard.json
```

See [`benchmarks/README.md`](benchmarks/README.md) for presets, ADR-0005
recipe comparisons, ADR-0009 fan-out comparisons, ADR-0006 `--threads` scaling
sweeps, and WASM measurements.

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

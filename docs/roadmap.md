# Project Moonwater Roadmap

> **Status note (Constitution Article 2):** This roadmap describes Project
> Moonwater's mission, scope boundaries, and shipped `v0.1.0`–`v1.2.0`
> foundations (32 `released` Tier A microtools and 12 `released` curated recipes
> frozen at `1.0.0`, plus 6 `experimental` `0.1.0` microtools and 4
> `experimental` `0.1.0` curated recipes under
> [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md),
> [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md),
> [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md),
> and [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md)).
> Passing component conformance tests, Lean 4 specification proofs, differential
> characterization suites, Tier 2b conformance checks, and recipe structural
> checks (`composition: "compatible"`) do **not** constitute biological or
> clinical validation (`scientificValidation: "not-provided"`). Every new tool
> or contract requires explicit maintainer approval before shipping.

## North Star Mission

Project Moonwater exists to make **auditable, deterministic bioinformatics
pipelines effortless to build, inspect, verify, and run anywhere**—without
requiring opaque container images, sprawling dependency trees, or remote data
uploads.

We specifically design for three underserved realities in modern genomics:

1. **AI-agent-assembled workflows:** Agents need schema-driven discovery
   (`list --json`, `describe --json`), strict typed JSON configuration,
   deterministic structured errors, and cryptographic verification—not fragile
   flag guessing over ad hoc Bash one-liners.
2. **Privacy-constrained clinical and PHI environments:** Sensitive patient
   files (VCFs, BED panels, sequence reads) should run 100% locally—on a
   workstation, air-gapped server, or zero-upload browser session at
   [moonwater.dev](https://moonwater.dev)—with zero network capability,
   telemetry, or filename/hostname leakage (Constitution Article 3).
3. **Scientists in low-to-middle income countries (LMICs) and resource-bounded
   labs:** Heavy Docker/Conda stacks, multi-gigabyte container pulls, cloud
   egress fees, and HPC clusters should never be prerequisites for rigorous
   computational biology. Single-binary native tools (< 1 MiB for all 14 tools
   in `v0.2.0`), `O(1)`-memory streaming pipes, copy-pasteable zero-dependency
   Rust source (`shadcn/ui` style), and offline WebAssembly modules lower the
   barrier to reproducible analysis.

**Beyond legacy flag parity:** Moonwater does not merely clone decades-old CLI
conventions. Whenever a verifiable methodological or architectural improvement
exists—such as single-pass fan-out pipelines, self-certifying receipts,
explicit pre-flight concordance checks, or zero-upload client-side execution—we
leapfrog legacy workflows while keeping reference-compatible behaviors and
improved variants strictly explicit (Constitution Article 2).

---

## Scope, Verification Philosophy & Ecosystem Stewardship

### Moonwater's Role: Complete Within Its Lane, Not Lookalike Monoliths

Moonwater aims to be **cohesive and complete across the deterministic genomics
plumbing layer**—format parsing, exact QC, preprocessing, interval algebra,
variant preparation, concordance auditing, redaction, and single-receipt DAG
composition. If one missing glue step forces a researcher, clinical lab, LMIC
team, or AI agent back into a multi-gigabyte container image, Moonwater's core
guarantees (zero-upload browser execution, `< 2 MiB` offline binaries, and
single-receipt provenance) break at that seam.

At the same time, Moonwater does **not** set out to write drive-by ports of
empirically calibrated aligners, basecallers, or variant callers (such as
`BWA-MEM`, `Minimap2`, `STAR`, `GATK HaplotypeCaller`, `Mutect2`,
`DeepVariant`, or `Dorado`). Around those heavy domain engines, Moonwater
builds the auditable, zero-dependency, copy-pasteable microtools, contracts,
and verification primitives that **domain authors, clinical teams, LMIC labs,
and AI agents can inspect and compose cleanly.**

### Testable Scope Criterion: Three-Tier Rewrite Policy

We decide whether an operation belongs in Moonwater—including when a
pre-existing bioinformatics tool already performs it—using three explicit tiers
grounded in specification clarity and validation ownership, rather than lines
of code or novelty:

| Tier | Scope & Examples | Policy |
| --- | --- | --- |
| **Tier A: Closed-form & deployment-painful tools** | Unambiguous mathematical contracts where independent implementations *must* agree, plus legacy QC/preprocessing glue trapped in heavy JVM/Perl/Conda stacks (format parsers, exact QC and Picard-style metrics, `bed-merge`/`bed-map`/`bed-subtract`, `vcf-normalize`/`vcf-decompose`, `bam-stats`/`bam-mod-pileup`/`bam-depth`/`bam-filter`, `faidx`, deterministic filters, concordance gates, bounded streaming, SHA-256 receipts, grammar-preserving redaction). | **Actively in scope.** Deliberately built to make Moonwater's lane cohesive and complete, backed by differential characterization against established reference tools with explicit agreement and divergence tables. |
| **Tier B: Algorithmic tools with clear specs & public benchmarks** | Operations beyond pure plumbing (such as lightweight targeted k-mer/minimizer classification, deterministic UMI grouping/consensus, or frozen-model inference runners under [Constitution Article 7](../CONSTITUTION.md#article-7-scientific-configuration-and-models)). | **Selective, high bar.** In scope only when Moonwater's fundamentals unlock a capability the incumbent cannot provide (e.g., zero-upload browser WASM for PHI or air-gapped LMIC execution) *and* Moonwater explicitly owns a real benchmark corpus and scientific validation scope. |
| **Tier C: Empirically calibrated monoliths** | Aligners, assemblers, basecallers, and germline/somatic callers encoding years of interacting heuristics tuned to sequencing physics and clinical edge cases (soft-clipping vs. gap penalties, MAPQ calibration, active-region assembly, paralogs such as `FLT3-ITD`, `SMN1`/`SMN2`, `CYP2D6`). | **Out of scope without validation ownership.** Crossing into empirical biological heuristics (`ReferenceCompatible` rather than `Exact`) requires dedicated biological/clinical validation ownership or active collaboration with domain authors—never synthetic unit tests alone. |

Before approving a rewrite of an existing capability into Moonwater, we apply
three concrete questions:

1. **Does it close a real pipeline seam or replace painful deployment?** For
   example, eliminating a JVM/Conda/C++ dependency, unlocking zero-upload
   browser WASM, or keeping a real DAG under one self-certifying SHA-256
   receipt.
2. **Can we verify it honestly?** Either a closed-form contract with a
   differential oracle against the incumbent (Tier A), or an owned benchmark
   corpus with explicit scientific scope (Tier B).
3. **Is the incumbent weak where Moonwater is strong?** Replacing heavy
   Java/Perl/Conda tooling or non-WASM C utilities has high ROI; duplicating an
   already-fast, actively maintained modern Rust tool purely for parity has low
   ROI unless zero-dependency copyability or offline WASM is the specific
   unlock.

### The Three-Tier Evidence Ladder

A green test suite is evidence; it is not absolution. Moonwater keeps three
distinct activities visibly separate across code, CLI output, and
[moonwater.dev](https://moonwater.dev):

| Tier | Question Answered | Where It Lives |
| --- | --- | --- |
| **1. Benchmarked** | How fast and how much memory on a specific workload and machine? | `benchmarks/run_benchmarks.py` & tool **Benchmarks** tab (same-machine provenance, median + IQR, warm-cache notes) |
| **2. Component-Verified** | Does the tool obey its explicit specification across versions, inputs, edge cases, thread counts, and native/WASM/WASI targets? | `validation/` oracles, property tests, `1T == NT` equivalence, Lean 4 Tier 2a [Formal Verification](formal-verification.md), and live [Differential Characterization](differential-characterization.md) |
| **3. Clinically / Scientifically Validated** | Is the full assay and workflow fit for a specific biological or medical decision on real patient samples? | Owned by the laboratory or study; Moonwater marks components `scientificValidation: "not-provided"` unless explicit scoped clinical/scientific validation exists |

### Ecosystem Stewardship

Moonwater exists to complement—not needlessly churn—the open-source
bioinformatics ecosystem. Established projects such as `htslib`/`bcftools`,
`bedtools`, `seqkit`, `biowasm` (Aioli), `noodles`, `rust-htslib`, and Fulcrum
Genomics' `fgumi`, `bwa-mem3`, and `Riker` carry years of deep domain
maintenance. See the [Ecosystem Comparison](ecosystem-comparison.md) for an
explicit matrix contrasting Moonwater with `biowasm`/Aioli, `noodles`, and
`samtools`/`bcftools`/`bedtools`. Where a workflow needs a heavy empirical
engine, Moonwater provides clean pre-flight checks, streaming plumbing,
provenance receipts, and differential verification around it. Where Moonwater
implements an overlapping closed-form tool to keep pipelines cohesive, offline,
and self-certifying, we characterize it directly against the incumbent—or
contribute improvements upstream—while documenting both exact agreements and
deliberate divergences transparently. See [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md)
for the approved `v1.2.0` five-pillar roadmap.

---

## Shipped Foundations (`v0.1.0` – `v1.2.0`)

Everything below is shipped through `v1.2.0` ([ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md), [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md)) with `#![forbid(unsafe_code)]`
across all scientific-core crates and zero external dependencies in the shipped
scientific core (only `flate2` + pure-Rust backend isolated to the ADR-0004 /
ADR-0012 optional compression and BAM adapters, enforced by
`scripts/ci/check-deps.py` with 0 new external crates since ADR-0004):

| Layer | Shipped Capability | Reference |
| --- | --- | --- |
| **Shared Format Crates & Indexing** | `moonwater-seqio` (FASTA/FASTQ + pure-Rust `.fai` index), `moonwater-bedio` (BED3+ & `.chrom.sizes`/`.fa.fai` genome tables), `moonwater-vcfio` (VCF 4.x), `moonwater-gffio` (GFF3/GTF) — 0 external deps; plus `moonwater-bamio` (streaming SAMv1 §4.1/§4.2 BGZF BAM reader + writer, parallel BGZF `--threads`, `.bai`/`.tbi`/`.csi` random-access slicers, `CG:B,I`, `MM`/`ML` & `SA:Z:` aux tags reusing ADR-0004 `flate2`, 0 new external crates) | `crates/{seqio,bedio,vcfio,gffio,bamio}`, [genomic-index-v1](specs/types/genomic-index-v1.md) |
| **38 Microtools (9 Domains)** | **32 `released` Tier A microtools (`1.0.0`):** Sequence (`seq-detect`, `seq-filter`, `seq-kmer`, `seq-qual`, `seq-revcomp`, `seq-stats`, `seq-trim`, `fastq-pair-check`), Intervals (`bed-complement`, `bed-intersect`, `bed-map`, `bed-merge`, `bed-nuc`, `bed-sample`, `bed-slop`, `bed-stats`, `bed-windows`), Variants (`vcf-filter`, `vcf-stats`, `vcf-bed-intersect`, `vcf-normalize`, `vcf-concordance`), Annotations (`gff-stats`, `gff-to-bed`), Privacy (`redact`), I/O & Contig Harmonization (`chrom-rename`, `gzip-decompress`), Opt-in Compression (`bgzf-compress`), Alignments (`bam-stats`, `bam-mod-pileup`, `bam-depth`, `bam-allele-counts`); plus **6 `experimental` microtools (`0.1.0`):** Privacy (`bam-redact`), Alignments (`bam-filter`, `bam-chimeric`, `mod-pileup-merge`), Variants (`allele-concordance`), and Tier B Inference (`mlp-infer`, zero clinical weights shipped) — all 38 publishing additive `dataFlow` placement contracts (`//! Data-flow:` + `documentation.dataFlow`) | `crates/*`, [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md), [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) |
| **16 Curated Recipes** | **12 `released` (`1.0.0`):** Linear (`filter-and-stats`, `filter-revcomp-stats`, `filter-and-kmer`, `bed-merge-and-stats`, `vcf-filter-and-stats`), Single-Pass Fan-Out (`fastq-qc-bundle`), and Multi-Port DAGs (`clinical-panel-vcf-qc`, `gff-exon-panel-vcf-stats`, `nanopore-methylation-probe-prep`, `clinical-panel-bam-vcf-qc`, `nanopore-multimodal-bam-prep`, `harmonized-window-gc-profile`); plus **4 `experimental` (`0.1.0`):** `nanopore-methylation-to-mlp-infer`, `nanopore-intraoperative-methylation-step`, `rna-chimeric-fusion-candidates`, `somatic-panel-tumor-normal-qc` — all `scientificValidation: "not-provided"` | `recipes/*.json` |
| **Streaming Browser WASM & `@moonwater/wasm` SDK** | **25 streaming `moonwater-stream-v1` WASM modules** (`File.slice()` O(1) RAM, reusable linear-memory scratch buffers, lockstep wave execution, per-port `.gz`/BGZF streaming decompression, zero-dep `Blob.slice()` `.fai`/`.bai`/`.tbi`/`.csi` region slicing, zero host imports, chunk-size invariance verified), zero-dependency `@moonwater/wasm` JS/TS SDK (`packages/moonwater-wasm/`, npm OIDC Trusted Publishing), and copy-pasteable zero-upload browser portal starter (`examples/browser-pipeline-starter/`) | [ADR-0013](decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md), [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md), [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), `packages/moonwater-wasm/`, `examples/browser-pipeline-starter/` |
| **Offline Visual Recipe Composer & BYO-WASM** | Zero-upload client-side DAG editor (`/recipes/composer`) on `moonwater.dev` with live port & semantic-contract compatibility checks (including Decision 4A format-resolved `chrom-rename` and `mlp-infer` port typing), placement-aware wave badges, `stream` vs `stage-cut` wire overlays, byte-packet flow simulation preview, fail-closed zero-import BYO-WASM steps (`User-supplied WASM · unverified`), Chrome WASM execution, canonical recipe JSON export, and ready-to-run CLI commands | `web/src/pages/RecipeComposerPage.tsx`, `web/src/composer/dataFlowPlan.ts`, [ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md) |
| **Layer 1 Streaming, Fan-Out & Multi-Port DAGs** | Placement-aware execution wave planner (`WavePlan`), concurrent 256 KiB bounded edge pipes, batched hashing, zero-copy `Arc` chunk-recycled 1-to-N fan-out ("tee") trees, and acyclic multi-port fan-in DAG execution with deterministic error precedence | [ADR-0005](decisions/0005-bounded-edge-pipes-and-backpressure.md), [ADR-0009](decisions/0009-single-pass-fanout-recipes.md), [ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md) |
| **Layer 2 Deterministic Parallelism** | Explicit `--threads <N>` across 16 tools (8 sequence/variant tools plus `bgzf-compress` and all 7 BAM tools via parallel BGZF) producing bit-for-bit identical output to `--threads 1` | [ADR-0006](decisions/0006-deterministic-intra-tool-parallelism.md), [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) |
| **Opt-in Boundary Adapters (0 New Crates)** | Explicit `--decompress gzip` / per-port `--decompress-port <port>=gzip` (`gzip-decompress`), deterministic SAMv1 BGZF / RFC 1952 gzip output (`bgzf-compress`), and streaming SAMv1 BAM adapters (`bam-stats`, `bam-mod-pileup`, `bam-depth`, `bam-allele-counts`, `bam-redact`, `bam-filter`, `bam-chimeric`) reusing pure-Rust ADR-0004 `flate2` via `moonwater-bamio` | [ADR-0004](decisions/0004-gzip-decompression-adapter-dependency.md), [ADR-0012](decisions/0012-optional-format-adapters-evaluation.md), [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) |
| **Multi-Input Contracts & ABI v2** | Named `--input-port` CLI execution, multi-dep offline vendoring, and `moonwater-abi-v2` canonical multi-input WASM envelope across all 16 two-input tools (`allele-concordance`, `bam-allele-counts`, `bam-chimeric`, `bam-depth`, `bed-complement`, `bed-intersect`, `bed-map`, `bed-nuc`, `bed-slop`, `chrom-rename`, `fastq-pair-check`, `mlp-infer`, `mod-pileup-merge`, `vcf-bed-intersect`, `vcf-concordance`, `vcf-normalize`) | [ADR-0007](decisions/0007-multi-input-contracts-and-wasm-abi-v2.md) |
| **Self-Certifying Provenance Receipts** | Zero-dep FIPS 180-4 SHA-256 receipts (`--receipt`, `moonwater verify-receipt`) with byte-for-byte compatible **Download Receipt** and offline **Verify Receipt** in Chrome at `moonwater.dev` | [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) |
| **Error Contract v2 & PHI-Safe Diagnostics** | Structured `tool`/`step`/`port`/`hint` JSON stderr context, refined `EXIT_CONFIG` kinds, presentation-only `--error-format <json\|text>`, and tested PHI-safe diagnostics | [ADR-0010](decisions/0010-error-contract-v2.md) |
| **PHI-Safe Grammar-Preserving Anonymizers** | Deterministic `SplitMix64` structural redactors for plain-text FASTA/FASTQ/BED3+/VCF 4.x (`moonwater.redact`) and streaming BGZF SAMv1 BAM (`moonwater.bam-redact@0.1.0`) across CLI and zero-upload Chrome WASM (`moonwater-stream-v1`) | [redact-v1](specs/tools/redact-v1.md), [bam-redact-v1](specs/tools/bam-redact-v1.md) |
| **Lean 4 Formal Verification Pilot (Tier 2a)** | 24 audited zero-dependency, zero-`sorry`, zero-custom-axiom Lean 4 (`v4.36.0`) theorems across `IntervalAlgebra` (`bed-merge`/`bed-complement`/`bed-slop`), `VcfNormalize` (Tan et al. Algorithm 1), `ParallelMonoid` (ADR-0006 `--threads` determinism for `seq-stats`), and `RecipeDag` (ADR-0011 multi-port DAG acyclicity/deadlock freedom/termination & ADR-0016 `WavePlan` stage-cut & non-fan-in proofs), inspectable live on `moonwater.dev` | [Formal Verification](formal-verification.md) |
| **Tier 2b Conformance, Adversarial Fuzzing & Differential Corpus** | Executable Tier 2b conformance harness (`validation/tier2b/run_conformance.py`), 28-case Real-World Ugly-Data Gauntlet (`validation/differential/ugly_data_gauntlet.py`), adversarial parser/BAM boundary fuzzing, 25-tool streaming chunk-size invariance suite, and live differential characterization verified against `seqkit`, `bedtools`, `bcftools`, `bgzip`, `samtools`, and `tabix` | [Differential Characterization](differential-characterization.md), [Ugly-Data Gauntlet](ugly-data-gauntlet.md), `validation/tier2b/` |
| **Packaging, OCI Containers, LMIC Offline Bundles & Benchmarks** | Prebuilt Linux `x86_64` + macOS `arm64` binaries with `SHA256SUMS.txt`, multi-arch signed `FROM scratch` & workflow OCI images (`ghcr.io/gmanthony/moonwater`) + Nextflow/Snakemake/WDL modules (`examples/workflows/`), Homebrew formula, PyPI (`4 - Beta`) & npm OIDC Trusted Publishing, self-verifying LMIC air-gapped offline bundles, and Apple M1 benchmark harness | [distribution.md](distribution.md), `examples/workflows/`, `benchmarks/`, `python/`, `packages/moonwater-wasm/` |
| **Public Governance, Ecosystem Comparison & Agent Guide** | Constitution v0.6, Roadmap, all 18 [Architecture Decisions](decisions/), [Ecosystem Comparison](ecosystem-comparison.md), [Agent Guide](for-agents.md) (`/about/agents`), auto-generated [`/llms.txt`](/llms.txt), Lean 4 [Formal Verification](formal-verification.md), and the Differential Characterization report published directly on `moonwater.dev` | [CONSTITUTION.md](../CONSTITUTION.md), [Decisions](decisions/), [Ecosystem Comparison](ecosystem-comparison.md) |

---

## Four Leapfrog Pillars

1. **Single-Pass Fan-Out & Multi-Port DAG Recipes (`ADR-0009`, `ADR-0011`) — Shipped:** One streaming read (and one `--decompress gzip` pass) concurrently feeds `seq-stats`, `seq-qual`, and `seq-kmer` over zero-copy `Arc<Vec<u8>>` bounded edges (`recipes/fastq-qc-bundle.json`), while multi-port DAGs (including `recipes/clinical-panel-vcf-qc.json`, `recipes/gff-exon-panel-vcf-stats.json`, `recipes/nanopore-methylation-probe-prep.json`, `recipes/clinical-panel-bam-vcf-qc.json`, `v0.7.0` multi-modal nanopore/cytogenetics prep workflows, `recipes/nanopore-methylation-to-mlp-infer.json`, and the `v1.2.0` ADR-0018 oncology recipes) wire multi-input `moonwater-abi-v2` microtools directly inside self-certifying single-receipt pipelines in both the native CLI and Chrome WASM.
2. **Self-Certifying Provenance Receipts (`ADR-0008`) — Shipped:** Privacy-safe, deterministic SHA-256 receipts (zero timestamps, filenames, or hostnames; thread-count invariant across `--threads 1` and `--threads 4`) emitted and verified offline in both `moonwater` CLI and `moonwater.dev`.
3. **Pre-Flight Data & Cross-Format Concordance Gates — Shipped & Expanding:** First-class 2-input `moonwater-abi-v2` guardrails catching silent genomics bugs before downstream compute is wasted (`allele-concordance`, `bam-allele-counts`, `bam-chimeric`, `bam-depth`, `bed-map`, `bed-nuc`, `chrom-rename`, `mlp-infer`, `mod-pileup-merge`, `vcf-normalize`, `vcf-concordance`, `vcf-bed-intersect`, `bed-complement`, and `bed-slop` contig-naming, reference-allele, non-SNP, unmapped-contig, feature-order, & coordinate-bounds guardrails; `fastq-pair-check` mate-swap & truncation auditor).
4. **Zero-Upload Local Clinical / PHI Workflows at `moonwater.dev` & `@moonwater/wasm` — Shipped & Expanding:** Client-side WebAssembly execution inside an isolated worker under strict CSP (`web/deploy-headers.txt`)—supporting single-input, multi-input (`moonwater-abi-v2`), 25 streaming `moonwater-stream-v1` modules (`File.slice()` O(1) RAM with per-port lockstep `.gz`/BGZF streaming decompression and zero-dep `Blob.slice()` `.fai`/`.bai`/`.tbi`/`.csi` region slicing), opt-in local gzip/BGZF compression and decompression, local BAM alignment inspection/filtering/fusion-detection/PHI-redaction (`moonwater.bam-stats`, `moonwater.bam-mod-pileup`, `moonwater.bam-depth`, `moonwater.bam-allele-counts`, `moonwater.bam-redact`, `moonwater.bam-filter`, `moonwater.bam-chimeric`), incremental methylation accumulation and frozen-model MLP inference (`moonwater.mod-pileup-merge`, `moonwater.mlp-infer`, zero clinical weights shipped), Tumor–Normal identity fingerprinting (`moonwater.allele-concordance`), contig harmonization (`moonwater.chrom-rename`), genomic windowing and GC/AT profiling (`moonwater.bed-windows`, `moonwater.bed-nuc`), grammar-preserving bug-reproducer redaction (`moonwater.redact`), visual offline DAG authoring with BYO-WASM steps (`/recipes/composer`), embeddable `@moonwater/wasm` portals (`examples/browser-pipeline-starter/`), fan-out & multi-port DAG recipes, inspectable Lean 4 proofs, and local provenance receipt verification with zero bytes leaving the user's machine.

---

## Release Horizons (`v0.3.0` → `v1.2.0`)

### `v0.3.0` — Privacy, Error Ergonomics, & Zero-Friction Distribution (Shipped)

Focused on making clinical bug sharing safe, agent/human error recovery airtight, installation effortless in resource-bounded environments, and completing high-frequency exact preprocessing primitives:

1. **Error Contract v2 ([ADR-0010](decisions/0010-error-contract-v2.md)) — Shipped:**
   - Extended canonical CLI stderr JSON with optional structured context (`tool`, `step`, `port`, `hint`) alongside `exitCode`, `kind`, `message`, `line`, and `record`.
   - Refined `EXIT_CONFIG` (`3`) into distinct stable machine kinds (`invalid_usage`, `unknown_tool`, `invalid_config`, `incompatible_recipe`, `unsupported_topology`) so agents never need to regex-parse error prose.
   - Added `--error-format <json|text>` (default `json`) as a presentation-only flag that never alters exit codes or scientific results.
   - Enforced a tested **PHI-safe diagnostics invariant** (Constitution Article 3): error messages and hints never echo raw biological sequences, quality strings, or patient/sample payloads.
2. **PHI-Safe Grammar-Preserving Anonymizer (`moonwater.redact`) — Shipped:**
   - *"Keep the grammar, remove the biology"*: zero-dep CLI + zero-upload browser WASM tool ([redact-v1](specs/tools/redact-v1.md)) that deterministically scrambles sequence bases, sample IDs, INFO values, and coordinates (with an explicit user-supplied `SplitMix64` seed) while preserving exact syntax, line endings, read/indel lengths, `QUAL`/`FILTER` grammar, and cross-file overlaps—enabling clinical teams to share structural bug reproducers safely without leaking raw biological sequences or obvious identifiers.
3. **Distribution & LMIC Air-Gapped Offline Bundles ([distribution.md](distribution.md)) — Shipped:**
   - Added **PyPI** Trusted Publishing for the zero-dependency Python SDK (`python/moonwater`), deterministic **Homebrew** formula rendering (`Formula/moonwater.rb`), and automated **LMIC air-gapped offline bundles** pairing the prebuilt native binary, `SHA256SUMS.txt`, the static offline `moonwater.dev` catalog, `verify-offline.sh`, and a CSP-hardened localhost server (`serve-offline.py`).
4. **Closed-Form Preprocessing & Interval Algebra Microtools — Shipped:**
   - **`moonwater.seq-trim` ([seq-trim-v1](specs/tools/seq-trim-v1.md)):** Explicit, deterministic fixed-length cropping, exact full/partial-suffix 3' adapter cutting, `tail_threshold` and full right-to-left global argmax `mott` quality trimming, and `minLength` filtering—zero hidden heuristics, full `--threads` parity.
   - **`moonwater.bed-complement` ([bed-complement-v1](specs/tools/bed-complement-v1.md)) & `moonwater.bed-slop` ([bed-slop-v1](specs/tools/bed-slop-v1.md)):** Exact 2-input interval algebra against an explicit `.chrom.sizes` / `.fa.fai` `genome` port via `moonwater-abi-v2`, failing closed on contig-naming mismatches, unknown contigs, invalid strands, or out-of-bounds coordinates.

---

### `v0.4.0` — Variant Precision, Multi-Port Recipes, Gene Annotations, & Formal Verification Pilot (Shipped)

Focused on exact clinical-grade variant normalization/concordance, lifting recipe composition from single-input trees to multi-port acyclic DAG workflows, shipping a zero-dependency GFF3/GTF annotation core, and piloting machine-checked Lean 4 specification proofs:

1. **`moonwater.vcf-normalize` ([vcf-normalize-v1](specs/tools/vcf-normalize-v1.md)) — Shipped:**
   - Deterministic Tan, Abecasis & Kang (2015) Algorithm 1 joint parsimony and left-alignment of indels/MNPs against an explicit reference FASTA (`moonwater-abi-v2`), with explicit `refMismatchPolicy` (`reject`/`skip`) and `chromMismatchPolicy` guardrails, verified differentially against `bcftools norm 1.19`.
2. **`moonwater.vcf-concordance` ([vcf-concordance-v1](specs/tools/vcf-concordance-v1.md)) — Shipped:**
   - Exact site-level (`site_pos`) and allele-level (`exact_allele`) variant concordance (`TP`/`FP`/`FN`, exact `u128` 6-decimal round-half-to-even `precision`/`recall`/`f1`, per-chromosome `byChrom`, optional single-sample `genotypeStats` with `phaseSensitive`) plus silent contig-naming mismatch rejection—explicitly scoped as exact key comparison rather than haplotype-graph benchmarking (`hap.py`/`rtg vcfeval`).
3. **Multi-Port Recipe Wiring & Acyclic DAG Execution ([ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md)) — Shipped:**
   - Extended recipe execution across CLI, browser WASM, Python SDK, and ADR-0008 receipts so multi-input `moonwater-abi-v2` microtools wire directly inside recipes via `inputs[]` and `edges[].toPort`, shipping two curated multi-port DAGs (`recipes/clinical-panel-vcf-qc.json` and `recipes/gff-exon-panel-vcf-stats.json`).
4. **Gene Annotation Core (`moonwater-gffio`, `moonwater.gff-stats`, `moonwater.gff-to-bed`) — Shipped:**
   - Zero-dependency streaming GFF3/GTF parser (`crates/gffio`) with strict 1-based closed coordinate/attribute validation and `##FASTA` termination, exact annotation summary statistics ([gff-stats-v1](specs/tools/gff-stats-v1.md)), and exact streaming BED3/BED6 projection ([gff-to-bed-v1](specs/tools/gff-to-bed-v1.md)).
5. **Lean 4 Formal Verification Pilot ([Formal Verification](formal-verification.md)) — Shipped:**
   - Zero-dependency, zero-`sorry`, zero-custom-axiom Lean 4 (`v4.36.0`) proof suite under `formal/lean/` auditing **20 machine-checked Tier 2a theorems** across `IntervalAlgebra` (`bed-merge`, `bed-complement`, `bed-slop`), `VcfNormalize` (Tan et al. Algorithm 1), `ParallelMonoid` (ADR-0006 `--threads` determinism for `seq-stats`), and `RecipeDag` (ADR-0011 multi-port DAG acyclicity, deadlock freedom & termination), published with inspectable proof sources on `moonwater.dev`.

---

### `v0.5.0` — Real-World Corpus Scale, Browser Composer, & Optional Adapters (Shipped)

Focused on proving robustness against large public genomics corpora, visual offline workflow authoring, and carefully gated format boundaries without adding a single new external crate to `Cargo.lock`:

1. **Public Real-Data Differential Corpus — Shipped:**
   - Reproducible download + differential characterization scripts (`validation/differential/fetch_public_corpus.py`, `validation/differential/run_real_corpus.py`) covering public real genomics slices (GIAB, ClinVar, GENCODE, public reads) and multi-megabyte scale stress workloads alongside synthetic fixtures, with updated agreement/divergence tables published at `/about/validation/differential`.
2. **Offline Visual Recipe Composer on `moonwater.dev` — Shipped:**
   - Client-side node-graph editor (`/recipes/composer`) that connects microtools visually into linear, fan-out (ADR-0009), and multi-port DAG (ADR-0011) workflows, runs live port and semantic-contract compatibility checks in browser memory, executes directly in Chrome WASM on local files, and exports canonical recipe JSON + ready-to-run `moonwater run-recipe` CLI commands (100% offline, zero accounts, zero uploads).
3. **Article-10-Gated Optional Format Adapters ([ADR-0012 (Accepted)](decisions/0012-optional-format-adapters-evaluation.md)) — Shipped (0 New External Crates):**
   - Strictly isolated pure-Rust boundary adapters reusing the ADR-0004 `flate2` (`miniz_oxide` + `crc32fast`) backend under `#![forbid(unsafe_code)]`, keeping all scientific-core crates at 0 external dependencies:
     - **`moonwater.bgzf-compress` ([bgzf-compress-v1](specs/tools/bgzf-compress-v1.md), ADR-0012 Option 1A):** deterministic SAMv1 §4.1 BGZF (`65,280`-byte chunking + 28-byte EOF marker) and single-member RFC 1952 gzip compression (`MTIME=0`, `OS=255`).
     - **`moonwater.bam-stats` ([bam-stats-v1](specs/tools/bam-stats-v1.md), ADR-0012 Option 2A):** single-pass $O(n_{\text{ref}})$-memory streaming read-only SAMv1 §4.2 BAM alignment summary with exact `samtools 1.19.2` `flagstat` and `idxstats` parity, header metadata, read lengths, MAPQ, and all 9 CIGAR ops (including `CG:B,I` long CIGARs) across native CLI, WASI, and zero-upload Chrome WASM.

---

### `v0.6.0` — Real Pipeline Completeness (Shipped)

Focused on closing the remaining deterministic preprocessing and alignment-summarization gaps required to run end-to-end real genomics workflows—from raw nanopore modification-tagged BAMs to probe-level classification tables and clinical targeted-panel QC—with **zero new external crates** (reusing `moonwater-bedio` and the pure-Rust ADR-0004/ADR-0012 `flate2` boundary):

1. **Shared Read-Only SAMv1 BAM Foundation (`moonwater-bamio`) — Shipped:**
   - Extracts the streaming, `#![forbid(unsafe_code)]` SAMv1 §4.2 BAM reader (including header parsing, CIGAR/long-CIGAR `CG:B,I` decoding, and auxiliary tag parsing such as `MM`/`ML` base-modification tags) into a shared internal workspace crate (`crates/bamio`) powering `bam-stats`, `bam-mod-pileup`, and `bam-depth` without adding any external dependency.
2. **Four Approved Zero-New-Crate Microtools (24 → 28 Tools Across 7 Domains) — Shipped:**
   - **`moonwater.bed-map` ([bed-map-v1](specs/tools/bed-map-v1.md)):** 2-input `moonwater-abi-v2` interval value mapping (`targets` × `values`) supporting exact `count`, `sum`, `mean`, `median`, `min`, `max`, and exact rational `threshold_call` (`sum / count >= callThreshold`) via scaled base-10 decimal arithmetic (zero IEEE 754 float drift), verbatim BED3+ target passthrough, `dropEmpty`, and fail-closed `chromMismatchPolicy` guardrails.
   - **`moonwater.bed-sample` ([bed-sample-v1](specs/tools/bed-sample-v1.md)):** deterministic, seed-pinned single-pass BED3+ reservoir sampler (Algorithm R + `SplitMix64` + Lemire unbiased `u128` rejection, `order: "input" | "shuffled"`, `whenFewer: "keep_all" | "reject"`, verbatim BED3+ column passthrough) preserving reproducibility across native CLI, WASI, and browser WASM.
   - **`moonwater.bam-mod-pileup` ([bam-mod-pileup-v1](specs/tools/bam-mod-pileup-v1.md)):** streaming read-only SAMv1 §1.7 BAM base-modification (`MM`/`ML` and legacy `Mm`/`Ml` tags) pileup into exact 8-column BED3+ TSV (`modFraction`, `validCov`, `modCount`, `unmodCount`, `strand`) composable directly with `moonwater.bed-map`, reusing `moonwater-bamio` with exact integer probability thresholds and zero new external crates.
   - **`moonwater.bam-depth` ([bam-depth-v1](specs/tools/bam-depth-v1.md)):** 2-input `moonwater-abi-v2` streaming read-only SAMv1 §4.2 BAM per-base target coverage depth (`alignments` × `targets`) emitting exact `meanDepth`/`minDepth`/`maxDepth`, configurable `depthThresholds`, `countDeletions` (`samtools depth -J` parity), and fail-closed `chromMismatchPolicy` guardrails without requiring a `.bai` index.
3. **Two End-to-End Showcase Multi-Port DAG Recipes (8 → 10 Curated Recipes, `scientificValidation: "not-provided"`) — Shipped:**
   - **`nanopore-methylation-probe-prep`:** composes `bam-mod-pileup` → `bed-map` (with `threshold_call` and `dropEmpty: true` over ±25 bp probe windows) to perform deterministic, self-certifying upstream data preparation compatible with public nanopore methylation classifiers—keeping classifier model weights and biological/clinical validation strictly separate (Constitution Articles 2 & 7).
   - **`clinical-panel-bam-vcf-qc`:** multi-port DAG combining `bam-stats`, `bam-depth`, `bed-merge`, `vcf-filter`, `vcf-bed-intersect`, and `vcf-stats` into one offline, PHI-safe, single-receipt clinical panel QC bundle.

---

### `v0.7.0` — Multi-Modal Nanopore & Cytogenetics Prep (Shipped)

Focused on closing the remaining deterministic windowing, sequence-composition, allele-balance, and cross-build contig-harmonization seams needed for end-to-end multi-modal nanopore and cytogenetics preparation pipelines—with **zero new external crates** in `Cargo.lock` (pure Rust `std` / `moonwater-bedio` / `moonwater-seqio` / `moonwater-vcfio` + ADR-0004/ADR-0012 `moonwater-bamio`):

1. **Four Approved Zero-New-Crate Microtools (28 → 32 Tools Across 8 Domains) — Shipped:**
   - **`moonwater.bed-windows` ([bed-windows-v1](specs/tools/bed-windows-v1.md)):** exact deterministic genome window partitioner from UCSC `.chrom.sizes` or SAMtools `.fa.fai` tables supporting contiguous tiling, sliding windows with Approved Decision 1A terminal clamping (stopping immediately when `end == chrom_len` without redundant proper-subset trailing windows), gapped windows, `minWindowSize` tail filtering, and BED4 `{chrom}_{idx}` naming (`emitName: true`), with analytical `max_output_bytes` pre-checks and zero external crates.
   - **`moonwater.bed-nuc` ([bed-nuc-v1](specs/tools/bed-nuc-v1.md)):** 2-input `moonwater-abi-v2` (`intervals` × `reference`) exact per-interval nucleotide composition profiler emitting headerless BED3+ TSV (Decision 2A) with 10 appended columns (`atFraction`, `gcFraction`, `aCount`, `cCount`, `gCount`, `tCount`, `nCount`, `otherCount`, soft-masked lowercase `maskedCount`, `seqLen`) using exact `u128` 6-decimal `round-half-to-even` arithmetic (zero IEEE 754 float drift) and fail-closed `chrom_naming_mismatch`, `unknown_chrom`, and `out_of_bounds` guardrails.
   - **`moonwater.bam-allele-counts` ([bam-allele-counts-v1](specs/tools/bam-allele-counts-v1.md)):** 2-input `moonwater-abi-v2` (`alignments` × `sites`) streaming read-only SAMv1 §4.2 BAM per-site allele counter at plain-text VCF 4.x biallelic SNP sites (no `.bai` index required) emitting exact `a`/`c`/`g`/`t`/`n`/`del`, `depth`, `refCount`/`altCount`/`otherCount`, and exact `u128` 6-decimal `altFraction`/`maf` (preserving `null` at zero biallelic depth), with fail-closed `nonSnpPolicy` and `chromMismatchPolicy` guardrails and zero new external crates.
   - **`moonwater.chrom-rename` ([chrom-rename-v1](specs/tools/chrom-rename-v1.md)):** pure-`std` 2-input `moonwater-abi-v2` (`input` × `aliases`) deterministic contig renamer across explicit plain-text `bed`, `vcf` (rewriting `##contig=<...,ID=OLD,...>` headers), `gff` (rewriting `##sequence-region` directives and terminating cleanly at `##FASTA`), and `chrom_sizes` (2-col `.chrom.sizes` and 5-col `.fa.fai`, rejecting `duplicate_output_chrom`), with Approved Decision 4A format-resolved semantic port typing across `check-recipe`, `run-recipe`, and the Visual Recipe Composer.
2. **Expanded Curated Multi-Port DAG Recipes (10 → 12 Curated Recipes, `scientificValidation: "not-provided"`) & 32-Tool Full-Stack Parity — Shipped:**
   - Adds two multi-modal nanopore/cytogenetics prep DAG recipes composing `chrom-rename`, `bed-windows`, `bed-nuc`, `bam-depth`, and `bam-allele-counts` under one self-certifying ADR-0008 receipt.
   - Brings the `moonwater` CLI (`v0.7.0`), typed Python SDK (`python/moonwater` v0.7.0), benchmark harness (`benchmarks/run_benchmarks.py`), differential characterization suite, and browser ADR-0008 receipts to full 32-tool parity.

---

### `v0.8.0` — Streaming Browser WASM (`moonwater-stream-v1`) & Environment-Aware Execution (Shipped)

Lifts the `16 MiB` contiguous `mw_alloc` linear-memory allocation ceiling and the `64 MiB` single-shot BAM/gzip decompression ceiling in Chrome so real clinical-scale multi-gigabyte FASTQ, VCF, BED, and Nanopore BAM files stream directly from disk via `File.slice()` in `O(1)` RAM per record—while keeping scientific outputs 100% bit-for-bit identical across every device, browser, and chunk size (Constitution Articles 4 & 5):

1. **Additive Zero-Host-Import Streaming WASM ABI ([ADR-0013](decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [moonwater-stream-v1](specs/types/moonwater-stream-v1.md)) — Shipped:**
   - Adds 6 additive zero-host-import exports (`mw_stream_abi_version`, `mw_stream_port_order`, `mw_stream_begin`, `mw_stream_push`, `mw_stream_end_port`, `mw_stream_finish`) alongside untouched `moonwater-abi-v1`/`v2` (`mw_execute`), backed by `#![forbid(unsafe_code)]` push decoders (`moonwater_bamio::push::PushBamDecoder` and `moonwater_seqio::push::PushSeqDecoder`) with zero new external crates.
2. **17 Streaming WASM Microtools — Shipped:**
   - All 4 clinical BAM microtools (`bam-stats`, `bam-depth`, `bam-allele-counts`, `bam-mod-pileup` with default `4 GiB` streaming `maxDecompressedBytes`) plus 13 high-volume FASTQ/FASTA, VCF, BED, contig, and gzip microtools (`seq-stats`, `seq-filter`, `seq-qual`, `seq-revcomp`, `seq-trim`, `seq-kmer`, `vcf-filter`, `vcf-stats`, `vcf-bed-intersect`, `chrom-rename`, `bed-map`, `bed-sample`, `gzip-decompress`) emitting incremental chunked output during `push()` on transforms.
3. **Environment-Aware Browser & Multi-Port DAG Recipe Streaming — Shipped:**
   - Resolves chunk size from `navigator.deviceMemory` (`<=2 GiB -> 1 MiB`, `4 GiB -> 2 MiB`, `>=8 GiB -> 4 MiB`, fallback `4 GiB`) strictly as an execution setting (Constitution Article 5), computes CLI-identical ADR-0008 receipts via zero-dependency `IncrementalSha256` (safe `>4 GiB`), and streams zero-copy `File`/`Blob` handles through both single-tool runs and multi-port fan-out DAG recipes (verified in Chrome Playwright E2E with `>17 MiB` FASTQ single-tool and 4-step fan-out DAG runs).

---

### `v0.9.0` — Embeddable `@moonwater/wasm` SDK, BYO-WASM Steps & Tier B Generic Inference Runner (Shipped)

Closes the final platform gap for scientists building zero-upload, browser-runnable genomic classification and analysis portals on Moonwater—with **0 new external crates** in `Cargo.lock` and **33 microtools across 9 domains** (**18 streaming `moonwater-stream-v1` WASM modules**) + **13 curated recipes** ([ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)):

1. **Zero-Dependency Embeddable `@moonwater/wasm` JS/TS SDK (Option 1A) — Shipped:** Pure TypeScript ESM package (`packages/moonwater-wasm/`, `0` runtime deps, browser + Node 22+) exposing `inspectMoonwaterModule`, `runMoonwaterTool`, `runMoonwaterRecipe`, `IncrementalSha256`, `resolveBrowserExecutionProfile`, and ADR-0008 receipts, consumed directly by `web/` as a single source of truth.
2. **Bring-Your-Own WASM Steps in the Visual Recipe Composer (Option 2A) — Shipped:** Fail-closed zero-host-import `.wasm` inspector, unmistakable `User-supplied WASM · unverified` UI badges, `customArtifact` JSON export/import with SHA-256 verification on re-attachment, and mixed catalog + BYO-WASM local Chrome execution emitting `provenance: "browser-byo-wasm"` custom run reports while reserving catalog ADR-0008 CLI receipts strictly for sealed tools.
3. **Tier B Generic Frozen-Model Inference Runner (`moonwater.mlp-infer`, [mlp-infer-v1](specs/tools/mlp-infer-v1.md), Option 3A) — Shipped:** Pure `#![forbid(unsafe_code)]`, zero-dependency deterministic `f64` inference over HuggingFace `safetensors` (`F32`/`F64`) supporting `Linear`, `LayerNorm`, `BatchNorm`, `ReLU`/`GELU`/`GELU_tanh`/`Sigmoid`/`Tanh`, `Softmax`/`Sigmoid`/`none`, `tsv` and `bed_values` inputs (`["model","features"]` streaming WASM), embedded `modelSha256`, and a 13th showcase recipe (`recipes/nanopore-methylation-to-mlp-infer.json`) piping Nanopore BAM methylation calls straight into deterministic classifier predictions—keeping model training, weights, and clinical validation strictly owned by the scientist/lab (`scientificValidation: "not-provided"`).

---

### `v1.0.0` — Frozen Contracts, Adversarial Robustness & Ecosystem Publication (Shipped)

Ships [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), freezing Moonwater's Tier A scientific contracts and platform ABIs at `1.0.0` while preserving `scientificValidation: "not-provided"` everywhere:

1. **Frozen `1.0.0` Tool, Recipe & Platform Contracts — Shipped:** Graduated all **32 Tier A microtools** across 8 domains, **12 curated recipes**, `moonwater-abi-v1`/`v2`, `moonwater-stream-v1`, ADR-0008 provenance receipts, ADR-0010 Error Contract v2, ADR-0011 multi-port DAG recipes, unified `moonwater` CLI, `python/moonwater`, and `@moonwater/wasm` from `experimental` to **`released` (`1.0.0`)** with strict Constitution Article 12 SemVer guarantees. Kept Tier B `moonwater.mlp-infer` and `moonwater.nanopore-methylation-to-mlp-infer` explicitly at **`0.1.0` (`experimental`)**.
2. **Adversarial Parser Fuzzing, 18-Tool Streaming Chunk Invariance & Tier 2b Conformance Harness — Shipped:** Added adversarial boundary test suites (`crates/cli/tests/adversarial_parsers.rs`, `crates/bamio/tests/adversarial_bamio.rs`), 18-tool streaming chunk-size invariance verification (`packages/moonwater-wasm/test/streaming_invariance.test.mjs`), PHI-safe diagnostics hardening in `moonwater.mlp-infer`, and the executable Tier 2b conformance harness (`validation/tier2b/run_conformance.py`).
3. **Ecosystem Publication, Browser Starter & Official `v1.0.0` Release Catalog — Shipped:** Added OIDC npm Trusted Publishing (`.github/workflows/publish-npm.yml`, zero static `NPM_TOKEN`) for `@moonwater/wasm` alongside PyPI Trusted Publishing (`.github/workflows/publish-python.yml`), kept `crates/*` at `publish = false` (`moonwater vendor` / pinned git dependencies), shipped the copy-pasteable `@moonwater/wasm` browser portal starter (`examples/browser-pipeline-starter/`), and promoted `moonwater.dev` (`web/public/catalog/`) to official release snapshot **`v1.0.0`**.

---

### `v1.1.0` — Placement-Aware Recipe Execution, `dataFlow` Profiles & Visual Flow Simulator (Shipped)

Ships [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md) backwards-compatibly while keeping all 32 Tier A microtool & 12 recipe contracts frozen at `1.0.0` (`scientificValidation: "not-provided"`):

1. **Formal `WavePlan` Guarantees (24 Lean 4 Theorems) & 33-Tool `dataFlow` Contracts — Shipped:** Proved `WavePlan` StageCut ordering, stream single-fan-in, and acyclicity theorems in Lean 4 (`formal/lean/Moonwater/RecipeDag.lean`), sealed `documentation.dataFlow` profiles onto all 33 tool manifests, added `//! Data-flow:` copyable provenance headers, and surfaced placement metadata through `moonwater list --json`, `moonwater describe`, and tool Contract views.
2. **Native 256 KiB Wave Executor & WASM Lockstep Streaming — Shipped:** Upgraded native pipe/reader buffers (`256 KiB`), batched SHA-256 hashing, chunk recycling fan-out, and `BedMapStream`; eliminated per-chunk linear-memory allocations across `wasm-abi`, `gzip-decompress`, and all 18 `*-wasm` streaming modules; and shipped lockstep multi-instance wave execution with Worker `WebAssembly.Module` LRU caching across `@moonwater/wasm` and the browser workbench.
3. **Visual Recipe Composer Wave Overlays & Byte-Packet Flow Simulator — Shipped:** Added placement-aware `W{n}` wave badges, port role pills, solid stream vs. dashed `StageCut` wires, interactive step/play byte-packet simulation (`Simulated flow · structural preview` vs. `Live execution telemetry`), and read-only wave plans on recipe pages.

---

### `v1.2.0` — Browser-Edge Streaming, Pure-Rust BAM Transforms, Parallel BGZF, Indexing & Real-World Hardening (Shipped — [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md))

Delivers the five-pillar `v1.2.0` roadmap incrementally with **0 new external crates in `Cargo.lock`**, keeping all 32 frozen Tier A contracts intact and shipping new tools at `0.1.0` (`experimental`, `scientificValidation: "not-provided"`):

1. **Public Discoverability, Signed OCI Images & Workflow Modules — Shipped (`PR #107`, `PR #108`):** Surfaced GitHub repository, Releases, CI, npm, PyPI, shared-crate, and Lean 4 proof links across `moonwater.dev` and `/llms.txt`; published multi-arch `musl` `FROM scratch` and `workflow` OCI targets with SLSA attestation plus Nextflow, Snakemake, and WDL starter modules (`examples/workflows/`).
2. **Pillar 3 — Real-World Ugly-Data Gauntlet, Ecosystem Comparison & PyPI Beta Framing — Shipped (`PR #109`):** Published [Ecosystem Comparison](ecosystem-comparison.md) (`biowasm`/`Aioli`, `noodles`, `htslib`), switched PyPI to `Development Status :: 4 - Beta`, and shipped the 28-case live differential gauntlet (`validation/differential/ugly_data_gauntlet.py`, [Ugly-Data Gauntlet](ugly-data-gauntlet.md)).
3. **Pillar 1 — Browser-Edge Streaming Completeness & Per-Port Lockstep `.gz`/BGZF — Shipped (`PR #110`):** Added `moonwater-stream-v1` to `moonwater.redact` and `moonwater.fastq-pair-check` (18 → 20 streaming WASMs), true $O(1)$-RAM lockstep per-port `.gz`/BGZF streaming decompression in `@moonwater/wasm` and `moonwater.dev`, and repeatable `--decompress-port <port>=gzip` with backwards-compatible ADR-0008 per-port receipts in `moonwater` CLI.
4. **Pillar 2 — Pure-Rust Streaming BGZF BAM Writer, `moonwater.bam-redact@0.1.0` & `moonwater.bam-filter@0.1.0` — Shipped (Wave 3C):** Extended `moonwater-bamio` with `#![forbid(unsafe_code)]` streaming `BgzfWriter` / `BamWriter`, optional SAM header text retention, and zero-copy `AuxRawIter`; shipped `moonwater.bam-redact@0.1.0` (`experimental`, scrubbing `@RG`/`@PG`/`@CO`/`QNAME`/`SEQ`/non-structural tags while preserving mate linkage in $O(1)$ RAM) and `moonwater.bam-filter@0.1.0` (`experimental`, flags/MAPQ/length/regions/tags differentially verified vs. `samtools view`), lifting the catalog to **35 microtools (22 streaming WASMs)**.
5. **Pillar 4 — Deterministic Parallel BGZF (`--threads <N>`) & Additive `seq-trim` Chemistry — Shipped (Wave 3D):** Multi-threaded deterministic BGZF block inflation/deflation (`1T == NT` bit-for-bit, 0 new external crates, `#![forbid(unsafe_code)]`, no `Send` bounds on `Read`/`Write`) in `moonwater-bamio` (accelerating `bam-stats`, `bam-depth`, `bam-mod-pileup`, `bam-allele-counts`, `bam-redact`, `bam-filter`, `bam-chimeric`) and `moonwater.bgzf-compress`, wired across standalone CLIs, unified `moonwater` CLI (`is_parallel_capable_tool` wave thread budgeting), and ADR-0008 receipts; plus backwards-compatible `moonwater.seq-trim@1.0.0` two-color **poly-G tail trimming** (`polyGMinLen`, `polyGMaxMismatches`) and pure-Rust `u64` **Myers bit-vector approximate 3' adapter matching** (`adapterMaxEdits`, verified exhaustively against an independent 2D Levenshtein DP oracle up to 64 bp).
6. **Pillar 5 — Pure-Rust `.fai` / `.bai` / `.tbi` / `.csi` Random-Access Indexing — Shipped (Wave 3E):** Pure-Rust `#![forbid(unsafe_code)]` SAMtools `.fai` index (`moonwater-seqio::fai`) with `--reference-fai` GRCh38-safe $O(\text{window})$/$O(1)$-RAM reference loading for `vcf-normalize` & `bed-nuc` (identical outputs & ADR-0008 receipts), pure-Rust SAMv1 §5.2 `.bai`, Tabix `.tbi`, and CSIv1 `.csi` virtual-offset readers + BGZF region slicers (`moonwater-bamio::index`, `moonwater slice`, `moonwater faidx`, Python SDK `slice_region`/`faidx`), zero-dependency `Blob.slice()` random-access slicers in `@moonwater/wasm`, and live `samtools`/`tabix` differential verification ([genomic-index-v1](specs/types/genomic-index-v1.md), `validation/indexing/verify_reference.py`).

---

### Oncology Track — Real-Time Nanopore Classification, Chimeric Fusions & Somatic Panel Hardening (Shipped — [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md))

Prioritized directly after Wave 3C (ahead of or interleaved with ADR-0017 Waves 3D–3E), focusing on deterministic post-alignment microtools and reproducible reference benchmarks for real LMIC clinical oncology assays (`STURGEON` / `TUCAN` / `LAMPREY` / `OPTiC`-style methylation, RNA / `NASVar` chimeric fusions, and targeted FFPE somatic panels — keeping Dorado, `minimap2`/`STAR`, and statistical callers upstream, and keeping `scientificValidation: "not-provided"` and zero clinical model weights shipped):

1. **Phase 1 — Real-Time Intraoperative Nanopore Methylation Loop & Reference Benchmark Harness — Shipped (`ADR-0018` Phase 1):**
   - **Monoidal incremental pileup accumulator (`moonwater.mod-pileup-merge@0.1.0`, `experimental`, 0 external deps):** Exact commutative monoid merging of 8-column `bam-mod-pileup` count tables (`moonwater-abi-v2` + `moonwater-stream-v1 ["left", "right"]`, lifting the catalog to **36 microtools / 23 streaming WASMs / 14 curated recipes**) so 1–5 minute MinION/PromethION BAM chunks accumulate bit-for-bit identically to an end-of-run BAM across a ~45-minute intraoperative biopsy timeline.
   - **`moonwater.mlp-infer@0.1.0` classifier ergonomics (additive, backwards-compatible):** Added optional `featureEncoding: "bipolar_threshold"` (`{-1, 0, +1}` sparse CpG encoding), calibrated softmax `temperature`, multi-submodel `ensembleModels` (`mean_probabilities` / `mean_logits`), and an explicit **abstention gate** (`minCoveredFeatures`, `minConfidence`, `minMargin` → `coveredFeatureCount`, `confidence`, `topMargin`, `abstained`, `abstentionReasons`).
   - **Curated recipe & reproducible reference benchmark harness:** Added `recipes/nanopore-intraoperative-methylation-step.json` and `validation/oncology/benchmark_intraoperative_methylation.py` verifying monoid equivalence, `< 1e-6` numerical parity against an independent Python reference oracle, abstention trajectory, and measured per-tick latency/RSS across a simulated 5 → 45 minute intraoperative run.
2. **Phase 2 — Deterministic Chimeric / Gene-Fusion Extraction (RNA Fusions & `NASVar` Fusions/ITDs) — Shipped (`ADR-0018` Phase 2):**
   - **`moonwater.bam-chimeric@0.1.0` (`experimental`, reusing `moonwater-bamio` + `moonwater-bedio`, 0 new external crates):** Pure-Rust streaming SAMv1 `SA:Z:` split-alignment breakpoint extractor (`moonwater-abi-v2` + `moonwater-stream-v1 ["genes", "alignments"]`, lifting the catalog to **37 microtools / 24 streaming WASMs / 15 curated recipes**) with strand-exact 5'→3' query projection, reverse-complement canonicalization (`forwardReads` / `reverseReads`), order-independent connected-component breakpoint clustering (`L_inf <= clusterDistance`), 1-bp aligned anchor gene annotation (`BCR::ABL1`, `EML4::ALK`, `FLT3::FLT3` `same_gene_itd`), and silent chromosome-mismatch guardrails (`validation/bam-chimeric/verify_reference.py`).
   - **Curated gene-pair fusion recipe:** Added `recipes/rna-chimeric-fusion-candidates.json` (`moonwater.rna-chimeric-fusion-candidates@0.1.0`, `experimental`) composing `moonwater.gff-to-bed` (`featureType: "gene"`, `bedColumns: 6`) → `moonwater.bam-chimeric`.
3. **Phase 3 — Targeted Somatic Panel & FFPE Hardening — Shipped (`ADR-0018` Phase 3):**
   - **`bam-allele-counts` additive strand split:** Optional `includeStrandCounts: bool` (default `false`, preserving `1.0.0` output byte-for-byte) emitting exact forward/reverse counts (`aForward`/`aReverse`, `cForward`/`cReverse`, `gForward`/`gReverse`, `tForward`/`tReverse`, `refForward`/`refReverse`, `altForward`/`altReverse`, `altForwardFraction`) to expose FFPE `C>T` / `8-oxoG` strand artifacts.
   - **`bam-depth` additive panel QC:** Optional `includePanelQc: bool` (default `false`) + `dropoutDepth: u64` (default `0`, preserving `1.0.0` output byte-for-byte) emitting `eligibleMappedReads`, `onTargetReads`, `onTargetReadFraction`, `dropoutDepth`, `dropoutTargetCount`, and `dropoutTargets`.
   - **`vcf-filter` additive somatic `FORMAT/AF` & `FORMAT/AD` filtering:** Optional `sampleIndex`, `minVaf`, `maxVaf`, `minAltReads`, and `missingFormatPolicy` using exact zero-float base-10 decimal comparison and `u128` rational `FORMAT/AD` fallback (`max(alt_ad) / (ref_ad + sum(alt_ad))`) for `QUAL=.` somatic VCFs (`Mutect2`, `Strelka2`, `LoFreq`, `VarDict`, `ClairS`) with full `1T == NT` parallel and streaming parity.
   - **Zero-dependency Tumor–Normal identity concordance (`moonwater.allele-concordance@0.1.0`, `experimental`, 0 external deps) & 16th curated recipe (`recipes/somatic-panel-tumor-normal-qc.json`):** LOH-aware biallelic SNP fingerprinting reducer (`moonwater-abi-v2` + `moonwater-stream-v1 ["sampleA", "sampleB"]`, lifting the catalog to **38 microtools / 25 streaming WASMs / 16 curated recipes**) distinguishing opposite-homozygote sample swaps (`swapped_or_unrelated`) from somatic Loss of Heterozygosity (`matched`), composed in a 4-step dual-sink DAG with `bam-depth` and `bam-allele-counts` (`validation/allele-concordance/verify_reference.py`).

---

## Explicit Non-Goals

To keep Moonwater focused, auditable, and respectful of the broader bioinformatics ecosystem, we deliberately do **not** plan to build:

- **Drive-by rewrites of empirically calibrated aligners or variant callers** (`BWA-MEM`, `Minimap2`, `GATK HaplotypeCaller`, `Mutect2`, `DeepVariant`) without dedicated biological validation ownership or upstream collaboration.
- **Hosted cloud SaaS backends, user accounts, telemetry, or remote execution servers**—Moonwater runs locally by construction (Constitution Article 3).
- **General-purpose cluster/workflow orchestrators** (replacing Nextflow, Snakemake, WDL, or SLURM)—Moonwater produces small, deterministic, self-certifying building blocks that drop cleanly *inside* those orchestrators or run standalone without them.
- **Claims of clinical or diagnostic validation**—clinical fitness for any assay always belongs to the laboratory or study.

---

## Roadmap Status Summary

| Initiative | ADR / Spec | Status | Target |
| --- | --- | --- | --- |
| Core License, Copyable Source & `seq-stats` | [ADR-0001](decisions/0001-licensing-source-model-and-first-tool.md), [ADR-0002](decisions/0002-seq-stats-and-wasm-abi-v1.md) | **Shipped** | `v0.1.0` |
| Static Catalog UI & Browser WASM Workbench | [ADR-0003](decisions/0003-catalog-ui-shadcn.md) | **Shipped** | `v0.1.0` |
| Opt-In Gzip/BGZF Decompression Boundary | [ADR-0004](decisions/0004-gzip-decompression-adapter-dependency.md) | **Shipped** | `v0.1.0` |
| Layer 1 Bounded Streaming Edge Pipes | [ADR-0005](decisions/0005-bounded-edge-pipes-and-backpressure.md) | **Shipped** | `v0.1.0` |
| Layer 2 Deterministic `--threads <N>` (8 tools) | [ADR-0006](decisions/0006-deterministic-intra-tool-parallelism.md) | **Shipped** | `v0.1.0` – `v0.3.0` |
| Multi-Input `moonwater-abi-v2` & `bed-intersect` | [ADR-0007](decisions/0007-multi-input-contracts-and-wasm-abi-v2.md) | **Shipped** | `v0.2.0` |
| Self-Certifying Provenance Receipts (CLI + Browser) | [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) | **Shipped** | `v0.2.0` |
| Clinical/Panel `vcf-bed-intersect` + Contig Guardrail | [vcf-bed-intersect-v1](specs/tools/vcf-bed-intersect-v1.md) | **Shipped** | `v0.2.0` |
| Paired-End `fastq-pair-check` Pre-Flight Auditor | [fastq-pair-check-v1](specs/tools/fastq-pair-check-v1.md) | **Shipped** | `v0.2.0` |
| Single-Pass Fan-Out ("Tee") Recipes (`fastq-qc-bundle`) | [ADR-0009](decisions/0009-single-pass-fanout-recipes.md) | **Shipped** | `v0.2.0` |
| Public Constitution, Roadmap & Decisions on `moonwater.dev` | [CONSTITUTION.md](../CONSTITUTION.md), [Decisions](decisions/) | **Shipped** | `v0.2.0` |
| Real-Tool Differential Characterization (`seqkit`/`bedtools`/`bcftools`/`samtools`/`bgzip`) | [Differential Characterization](differential-characterization.md) | **Shipped** | `v0.2.0` – `v0.7.0` |
| Error Contract v2 (`port`/`step`/`tool`/`hint`, `--error-format`, PHI-safe) | [ADR-0010](decisions/0010-error-contract-v2.md) | **Shipped** | `v0.3.0` |
| PHI-Safe Grammar-Preserving Anonymizer (`moonwater.redact`) | [redact-v1](specs/tools/redact-v1.md) | **Shipped** | `v0.3.0` |
| PyPI, Homebrew & LMIC Offline Air-Gapped Bundles | [distribution.md](distribution.md) | **Shipped** | `v0.3.0` |
| `seq-trim`, `bed-complement` & `bed-slop` | [seq-trim-v1](specs/tools/seq-trim-v1.md), [bed-complement-v1](specs/tools/bed-complement-v1.md), [bed-slop-v1](specs/tools/bed-slop-v1.md) | **Shipped** | `v0.3.0` |
| `vcf-normalize` & `vcf-concordance` | [vcf-normalize-v1](specs/tools/vcf-normalize-v1.md), [vcf-concordance-v1](specs/tools/vcf-concordance-v1.md) | **Shipped** | `v0.4.0` |
| Multi-Port Recipes (`toPort` & Acyclic DAG Execution) | [ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md) | **Shipped** | `v0.4.0` |
| `moonwater-gffio`, `gff-stats` & `gff-to-bed` | [gff-stats-v1](specs/tools/gff-stats-v1.md), [gff-to-bed-v1](specs/tools/gff-to-bed-v1.md) | **Shipped** | `v0.4.0` |
| Lean 4 Formal Verification Pilot (20 Tier 2a Theorems + Proof UI) | [Formal Verification](formal-verification.md) | **Shipped** | `v0.4.0` |
| Public Real-Data Differential Corpus & Offline Visual Recipe Composer | [Differential Characterization](differential-characterization.md), `/recipes/composer` | **Shipped** | `v0.5.0` |
| Optional Format Adapters (`bgzf-compress` & `bam-stats`, 0 new external crates) | [ADR-0012 (Accepted)](decisions/0012-optional-format-adapters-evaluation.md), [bgzf-compress-v1](specs/tools/bgzf-compress-v1.md), [bam-stats-v1](specs/tools/bam-stats-v1.md) | **Shipped** | `v0.5.0` |
| Real Pipeline Completeness (`moonwater-bamio`, `bed-map`, `bed-sample`, `bam-mod-pileup`, `bam-depth`) | [bed-map-v1](specs/tools/bed-map-v1.md), [bed-sample-v1](specs/tools/bed-sample-v1.md), [bam-mod-pileup-v1](specs/tools/bam-mod-pileup-v1.md), [bam-depth-v1](specs/tools/bam-depth-v1.md), [ADR-0012](decisions/0012-optional-format-adapters-evaluation.md) | **Shipped** | `v0.6.0` |
| Showcase End-to-End Recipes (`nanopore-methylation-probe-prep`, `clinical-panel-bam-vcf-qc`) | [ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md) | **Shipped** | `v0.6.0` |
| Multi-Modal Nanopore & Cytogenetics Prep (`bed-windows`, `bed-nuc`, `bam-allele-counts`, `chrom-rename`, Decision 4A port typing, 12 curated recipes) | [bed-windows-v1](specs/tools/bed-windows-v1.md), [bed-nuc-v1](specs/tools/bed-nuc-v1.md), [bam-allele-counts-v1](specs/tools/bam-allele-counts-v1.md), [chrom-rename-v1](specs/tools/chrom-rename-v1.md) | **Shipped** | `v0.7.0` |
| Streaming Browser WASM (`moonwater-stream-v1`, 17 streaming microtools, environment-aware `File.slice()` & DAG recipe streaming) | [ADR-0013](decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [moonwater-stream-v1](specs/types/moonwater-stream-v1.md) | **Shipped** | `v0.8.0` |
| Embeddable `@moonwater/wasm` SDK, BYO-WASM Recipe Steps & Tier B `mlp-infer` | [ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md), [mlp-infer-v1](specs/tools/mlp-infer-v1.md) | **Shipped** | `v0.9.0` |
| Frozen `1.0.0` Tier A Contracts (32 tools + 12 recipes), Adversarial Fuzzing, Tier 2b Harness, Browser Starter, npm Trusted Publishing & Official `v1.0.0` Catalog | [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md) | **Shipped** | `v1.0.0` |
| Placement-Aware Wave Scheduling, 33-Tool `dataFlow` Profiles, Lockstep WASM Fusion, 4 `WavePlan` Lean 4 Proofs & Visual Flow Simulator | [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md) | **Shipped** | `v1.1.0` |
| Public Repo/Package Discoverability, Signed `FROM scratch`/Workflow OCI Images & Nextflow/Snakemake/WDL Modules | `PR #107`, `PR #108`, `examples/workflows/` | **Shipped** | `v1.2.0` |
| Real-World Ugly-Data Gauntlet (28 cases), Ecosystem Comparison & PyPI `4 - Beta` | [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) Pillar 3, [Ugly-Data Gauntlet](ugly-data-gauntlet.md), [Ecosystem Comparison](ecosystem-comparison.md) | **Shipped** | `v1.2.0` |
| Browser-Edge Streaming (`redact` & `fastq-pair-check`) & Per-Port Lockstep `.gz`/BGZF (`--decompress-port`) | [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) Pillar 1 | **Shipped** | `v1.2.0` |
| Pure-Rust Streaming BGZF BAM Writer, `moonwater.bam-redact@0.1.0` & `moonwater.bam-filter@0.1.0` (35 tools / 22 streaming WASMs) | [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) Pillar 2, [bam-redact-v1](specs/tools/bam-redact-v1.md), [bam-filter-v1](specs/tools/bam-filter-v1.md) | **Shipped** | `v1.2.0` |
| Oncology Phase 1 — Real-Time Intraoperative Methylation Loop (`moonwater.mod-pileup-merge@0.1.0`, `mlp-infer` bipolar/temperature/ensemble/abstention, 14th recipe & 5 → 45 min benchmark harness; 36 tools / 23 streaming WASMs) | [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) Phase 1, [mod-pileup-merge-v1](specs/tools/mod-pileup-merge-v1.md), [mlp-infer-v1](specs/tools/mlp-infer-v1.md) | **Shipped** | `v1.2.0` |
| Oncology Phase 2 — Deterministic Chimeric `SA:Z:` Fusions (`moonwater.bam-chimeric@0.1.0` + 15th curated `gff-to-bed` → `bam-chimeric` fusion/ITD recipe; 37 tools / 24 streaming WASMs) | [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) Phase 2, [bam-chimeric-v1](specs/tools/bam-chimeric-v1.md) | **Shipped** | `v1.2.0` |
| Oncology Phase 3 — Targeted Somatic Panel & FFPE Hardening (strand-split `bam-allele-counts`, on-target/drop-out `bam-depth`, somatic `FORMAT/AF`/`AD` `vcf-filter`, zero-dep `moonwater.allele-concordance@0.1.0` + 16th curated recipe; 38 tools / 25 streaming WASMs) | [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) Phase 3, [allele-concordance-v1](specs/tools/allele-concordance-v1.md) | **Shipped** | `v1.2.0` |
| Deterministic Parallel BGZF (`--threads <N>`) & `seq-trim` Poly-G / Myers 3' Adapter Matching | [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) Pillar 4 | **Shipped** | `v1.2.0` |
| Pure-Rust `.fai` / `.bai` / `.tbi` / `.csi` Random-Access Indexing & GRCh38-Safe Reference Streaming | [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) Pillar 5, [genomic-index-v1](specs/types/genomic-index-v1.md) | **Shipped** | `v1.2.0` |
| Browser Workbench `.bai`/`.tbi`/`.csi`/`.fai` Slicing UI & Turnkey Oncology Pre-Flight Portal | `PR #120`, `examples/oncology-preflight-portal/` | **Shipped** | `v1.3.0-dev` |
| Clinical & Cohort Plumbing Phase 2A — Zero-Dep UCSC `.chain` Liftover (`moonwater.bed-liftover@0.1.0`, 39 tools / 26 streaming WASMs) | [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md) Phase 2A, [bed-liftover-v1](specs/tools/bed-liftover-v1.md) | **Shipped** | `v1.3.0-dev` |
| Clinical & Cohort Plumbing Phases 2B–2D — UMI Extraction & `bam-umi-stats`, Pure-Rust BCF2 (`bcf-to-vcf`/`vcf-to-bcf`), Opt-In SV/BND Intervals | [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md) Phases 2B–2D | **Approved / In Progress** | `v1.3.0` |
| LMIC Memory Hardening (`seq-stats` Hybrid Histogram, `vcf-concordance` `assumeSorted`, `vcf-normalize`/`bed-nuc` Streaming WASMs & `.fai` Runner, `@moonwater/wasm` Streaming Sinks & OPFS `StageCut` Checkpoints — 32 Streaming WASMs) | [ADR-0020](decisions/0020-streaming-memory-hardening-and-opfs-sinks.md) | **Shipped** | `v1.3.0` |

---

## Constitutional Guardrails

Every roadmap milestone remains bound by [CONSTITUTION.md](../CONSTITUTION.md):

- **Zero external dependencies by default** in shipped scientific-core crates (Article 10), enforced automatically by `scripts/ci/check-deps.py`.
- **`#![forbid(unsafe_code)]`** in all scientific-core crates and CLI modules; any new unsafe boundary requires written safety review and maintainer approval (Article 11).
- **Honest evidence before claims** (Article 2): receipts, benchmarks, differential tables, and structural recipe checks prove performance, determinism, and contract compatibility—never biological or clinical validity.
- **Offline-first & private by construction** (Article 3): no telemetry, no silent network fetches, no PHI echoed in errors, and no ambient environment defaults altering scientific output (Article 4).

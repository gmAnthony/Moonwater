# Project Moonwater Roadmap

> **Status & Honest Validation Boundary ([Constitution Article 2](../CONSTITUTION.md#article-2-evidence-before-claims)):** As of `v1.3.0-dev` on `main`, Project Moonwater ships **42 microtools across 9 domains** (**32 `released` Tier A tools frozen at `1.0.0`** under [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md) + **10 `experimental` tools at `0.1.0`**), **32 zero-host-import streaming WebAssembly modules** (`moonwater-stream-v1`), **16 curated recipes** (12 `released` `1.0.0` + 4 `experimental` `0.1.0`), and **40 machine-checked Lean 4 specification theorems**. Passing component conformance goldens, Lean 4 proofs, differential characterization suites, and structural DAG checks (`composition: "compatible"`) do **not** constitute biological or clinical assay validation: every tool and recipe retains `scientificValidation: "not-provided"`.

## North Star & Strategic Posture

Project Moonwater exists to make **auditable, deterministic bioinformatics pipelines effortless to inspect, verify, and run anywhere**—without requiring multi-gigabyte container images, opaque dependency trees, or remote uploads of sensitive biological data.

Everything we build serves three concrete, underserved realities in genomics:

1. **Privacy-constrained clinical & PHI edge workflows:** Sensitive patient and study files (FASTQ, BAM, VCF/BCF, BED panels) run 100% locally—in a zero-upload browser session at [moonwater.dev](https://moonwater.dev), inside an embedded [`@moonwater/wasm`](../packages/moonwater-wasm/README.md) portal, or on an air-gapped workstation—with zero network capability, zero WASM host imports, zero telemetry, and PHI-safe error diagnostics ([Constitution Article 3](../CONSTITUTION.md#article-3-privacy-and-execution-boundaries)).
2. **Low-to-middle income country (LMIC) & resource-bounded laboratories:** Heavy Docker/Conda/JVM stacks, unstable multi-gigabyte downloads, and cloud egress fees should never be prerequisites for rigorous genomics QC and preprocessing. Small static binaries, `O(1)`-RAM `File.slice()` browser streaming, self-verifying air-gapped bundles, and `shadcn/ui`-style zero-dependency copyable Rust source keep reproducible computation accessible on modest laptops.
3. **AI-agent-assembled bioinformatics pipelines:** Agents require machine-readable schema discovery (`list --json`, `describe --json`, [`/llms.txt`](/llms.txt)), typed JSON configuration, structured machine-actionable errors ([ADR-0010](decisions/0010-error-contract-v2.md)), and cryptographic provenance receipts ([ADR-0008](decisions/0008-self-certifying-provenance-receipts.md))—not brittle flag-guessing over ad hoc shell pipes.

### Strategic Pivot: Last-Mile Usefulness Over Tool Sprawl

Across `v0.1.0` through `v1.2.0` and the active `v1.3.0` clinical/cohort wave ([ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md)), Moonwater has already built nearly the entire deterministic genomics plumbing layer: FASTA/FASTQ (+ `.fai`), BED3+ (+ `.chain` liftover), VCF 4.x (+ normalization, concordance, SV/BND intervals) and binary BCF2 (in flight), GFF3/GTF, gzip/parallel BGZF, SAMv1 BAM (+ `.bai`/`.tbi`/`.csi` slicing, `MM`/`ML` methylation, `SA:Z:` fusions, UMI stats, PHI redaction), placement-aware multi-port streaming DAGs, and frozen-model MLP inference.

**The biggest risk now is horizontal tool sprawl; the biggest opportunity is immediate day-to-day usefulness.** Once the two in-flight `v1.3.0` pull requests land (pure-Rust BCF2 and LMIC browser/RAM memory hardening), Moonwater enters an **intentional freeze on new microtool domains** to focus `v1.4.0` and `v1.5.0` on three adoption outcomes:

- **Zero-upload browser utility in seconds:** Task-first pre-flight QC and local PHI redaction workflows on [moonwater.dev](https://moonwater.dev) that solve real lab problems before a single byte is uploaded to cloud storage or HPC.
- **True 1-command installation (`< 60 seconds` to first verified result):** Self-contained `pip install moonwater` wheels that bundle the native binary, an official Homebrew tap, and prebuilt Windows `x86_64` + Linux `aarch64` binaries alongside Linux `x86_64` and macOS `arm64`.
- **Real-world corpus burn-in & `0.1.0 → 1.0.0` graduation:** Hardening existing `0.1.0` (`experimental`) clinical, oncology, and cohort primitives against messy public datasets rather than chasing tool #50.

---

## Usable Today: High-Impact Workflows Ready Right Now

You do not need to wait for future releases to use Moonwater on real local files. Five end-to-end capabilities are live today across [moonwater.dev](https://moonwater.dev), the native `moonwater` CLI, `@moonwater/wasm`, Python, and signed OCI images:

| Workflow Wedge | What You Can Do Right Now | Entry Points |
| --- | --- | --- |
| **1. Zero-Upload Pre-Flight Sequencing, Alignment & Panel QC** | Catch truncated `.gz`/BGZF streams, swapped or truncated paired-end FASTQ mates (`fastq-pair-check`), two-color poly-G tails (`seq-trim`), silent `chr1` vs `1` contig mismatches (`vcf-bed-intersect`, `bam-depth`, `chrom-rename`), and low-coverage panel targets **locally in Chrome (`File.slice()` `O(1)` RAM)** before spending hours uploading multi-GB files. | [Browse Tools](https://moonwater.dev) · `recipes/fastq-qc-bundle.json` · `recipes/clinical-panel-bam-vcf-qc.json` |
| **2. Local PHI Bug-Reproducer Redaction** | *"Keep the grammar, remove the biology"*: deterministically scrub sequence bases, read names, sample IDs, coordinates, and BAM `@RG`/`@PG`/`@CO` headers + aux tags with an explicit `SplitMix64` seed so clinical engineers can share structural bug reproducers without leaking patient sequences. | [`moonwater.redact`](specs/tools/redact-v1.md) (`1.0.0`) · [`moonwater.bam-redact`](specs/tools/bam-redact-v1.md) (`0.1.0`) |
| **3. Visual Multi-Port DAG Authoring & Cryptographic Receipts** | Wire linear, 1→N single-pass fan-out ([ADR-0009](decisions/0009-single-pass-fanout-recipes.md)), and multi-port DAG ([ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md)) pipelines visually in the browser, slice indexed BAM/VCF/FASTA regions via `.bai`/`.tbi`/`.csi`/`.fai`, and emit byte-identical NIST FIPS 180-4 SHA-256 provenance receipts ([ADR-0008](decisions/0008-self-certifying-provenance-receipts.md)). | `/recipes/composer` · `moonwater run-recipe --receipt` · `moonwater verify-receipt` |
| **4. Oncology & Nanopore Edge Pre-Flight (`experimental`)** | Run targeted somatic panel exon drop-out & FFPE strand-bias checks, LOH-aware Tumor–Normal swap detection (`allele-concordance`), `SA:Z:` chimeric fusion/ITD candidate extraction (`bam-chimeric`), and incremental Nanopore methylation → `safetensors` MLP inference (`mod-pileup-merge` → `mlp-infer` with abstention gates; zero clinical weights shipped). | [`examples/oncology-preflight-portal/`](../examples/oncology-preflight-portal/README.md) · [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) |
| **5. Copyable Rust Source, Signed OCI & Air-Gapped LMIC Bundles** | Copy or vendor any zero-dependency Rust microtool directly into your codebase (`moonwater vendor`), run signed `FROM scratch` containers in Nextflow/Snakemake/WDL, or deploy a self-verifying air-gapped bundle (`moonwater` CLI + full offline `moonwater.dev` WASM catalog) on an offline lab machine. | [distribution.md](distribution.md) · [`examples/workflows/`](../examples/workflows/README.md) · [`/llms.txt`](/llms.txt) |

---

## Scope, Verification Philosophy & Ecosystem Stewardship

### Complete Within Our Lane, Not Lookalike Monoliths

Moonwater aims to be **cohesive and complete across the deterministic genomics plumbing layer**—format parsing, exact QC, preprocessing, interval algebra, coordinate liftover, variant normalization, concordance auditing, PHI-safe redaction, and single-receipt DAG composition. If one missing deterministic glue step forces a clinical portal, LMIC workstation, or AI agent back into a multi-gigabyte container image, Moonwater's core guarantees (zero-upload browser execution, compact static binaries, and single-receipt provenance) break at that seam.

At the same time, Moonwater does **not** build drive-by rewrites of empirically calibrated aligners, basecallers, or statistical variant callers (`BWA-MEM`, `Minimap2`, `STAR`, `Dorado`, `GATK HaplotypeCaller`, `Mutect2`, `DeepVariant`). Around those domain engines, Moonwater provides the auditable, zero-dependency pre-flight gates, post-alignment reducers, and provenance primitives that researchers and clinical engineers compose cleanly.

### Three-Tier Rewrite Policy & Four-Gate Anti-Drift Filter

Every proposed capability—especially ideas generated across exploratory brainstorming sessions—is evaluated against three explicit scope tiers:

| Tier | Scope & Examples | Policy |
| --- | --- | --- |
| **Tier A: Closed-form & deployment-painful plumbing** | Unambiguous contracts where independent implementations *must* agree, plus legacy QC/preprocessing glue trapped in heavy C/JVM/Perl/Conda stacks (parsers, exact QC, `bed-merge`/`bed-map`/`bed-liftover`, [`vcf-normalize`](specs/tools/vcf-normalize-v1.md)/`vcf-concordance`/`bcf-to-vcf`, `bam-stats`/`bam-depth`/`bam-filter`/`bam-umi-stats`, `.fai`/`.bai`/`.tbi`/`.csi` slicing, SHA-256 receipts, [`moonwater.redact`](specs/tools/redact-v1.md)/`bam-redact`). | **Core lane (nearing completion in `v1.3.0`).** Backed by differential characterization against incumbent reference tools with explicit agreement and divergence tables. |
| **Tier B: Algorithmic tools with clear specs & owned benchmarks** | Deterministic operations beyond pure format plumbing, such as frozen-model tabular inference (`moonwater.mlp-infer` under [Constitution Article 7](../CONSTITUTION.md#article-7-scientific-configuration-and-models)). | **Selective, high bar.** Permitted only when Moonwater's zero-upload WASM or air-gapped footprint unlocks a workflow incumbents cannot serve *and* Moonwater maintains an explicit benchmark and numerical equivalence suite. |
| **Tier C: Empirically calibrated biological monoliths** | Aligners, assemblers, basecallers, germline/somatic statistical callers, and haplotype-graph comparators encoding years of sequencing-physics heuristics and clinical paralog edge cases. | **Out of scope** without dedicated biological/clinical validation ownership or direct collaboration with upstream domain authors. |

Before any new idea enters the active roadmap, it must pass **four sequential anti-drift gates**:

1. **Last-Mile Priority Gate:** Does building this create more immediate user value than removing installation friction, improving task-first UX, or graduating our existing `0.1.0` tools? *(During `v1.4.0`–`v1.5.0`, new tool proposals fail this gate by default unless they fix a blocking defect in an existing workflow.)*
2. **Seam & Deployment ROI Gate:** Does it eliminate an opaque container/Conda dependency, unlock zero-upload browser execution, or keep an end-to-end workflow under one [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) provenance receipt?
3. **Honest Oracle Gate:** Do we have a closed-form mathematical specification + live differential oracle against an established reference tool (Tier A), or a reproducible public benchmark suite with explicit numerical tolerances (Tier B)?
4. **Constitutional Zero-Bloat Gate:** Can it ship with `#![forbid(unsafe_code)]`, zero WASM host imports, and zero new external Rust crates under [Constitution Article 10](../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions) (enforced in CI by `scripts/ci/check-deps.py`)?

### The Three-Tier Evidence Ladder

A green test suite is evidence; it is never clinical absolution. Moonwater separates three distinct claims across CLI output, documentation, and [moonwater.dev](https://moonwater.dev):

| Tier | Question Answered | Where Evidence Lives |
| --- | --- | --- |
| **1. Benchmarked** | How fast and how much memory on a specific workload, thread count, and machine? | `benchmarks/run_benchmarks.py` & per-tool **Benchmarks** tab (median, IQR, peak RSS / WASM linear memory, artifact bytes) |
| **2. Component-Verified** | Does the implementation obey its written contract across edge cases, chunk sizes, thread counts (`1T == NT`), and native/WASI/browser targets? | `validation/` reference oracles, 40 Lean 4 proofs ([Formal Verification](formal-verification.md)), 28-case [Ugly-Data Gauntlet](ugly-data-gauntlet.md), Tier 2b IQ/OQ harness, and live [Differential Characterization](differential-characterization.md) |
| **3. Clinically / Scientifically Validated** | Is the complete assay and pipeline fit for a specific biological or clinical decision on patient samples? | **Strictly owned by the laboratory or study.** Every Moonwater record states `scientificValidation: "not-provided"` |

### Ecosystem Stewardship

Moonwater complements established open-source bioinformatics ecosystems (`htslib`/`samtools`/`bcftools`, `bedtools`, `seqkit`, `biowasm`/Aioli, `noodles`, and Fulcrum Genomics' `fgumi`). See the [Ecosystem Comparison](ecosystem-comparison.md) for an honest architectural breakdown of when to choose Moonwater (`@moonwater/wasm` / CLI) versus `biowasm`, `noodles`, or `htslib` on HPC servers.

---

## Release Horizons: Now, Next & Later

Our forward roadmap is organized by concrete user outcomes and exit criteria rather than speculative feature lists.

| Horizon | Target Release | Primary Theme | Tool-Sprawl Policy |
| --- | --- | --- | --- |
| **Now** | **`v1.3.0`** *(Active)* | Finish in-flight clinical/cohort plumbing (BCF2, liftover, UMI QC, SV/BND) & eliminate browser/LMIC RAM cliffs (OPFS sinks, `.fai` WASM streaming) | Land open `PR #125` & `PR #127`, then **freeze new domain additions** |
| **Next (1)** | **`v1.4.0`** | Zero-friction 1-command installation (`pip` bundled wheels, `brew` tap, Windows/ARM binaries) & task-first browser/CLI UX (`< 60s` to first result) | **0 new microtools** — 100% adoption, packaging & UX |
| **Next (2)** | **`v1.5.0`** | Real-world public corpus burn-in, `0.1.0 → 1.0.0` experimental tool graduation, PyPI `Production/Stable`, & workflow/IQ-OQ kits | **0 new domains** — harden & graduate existing `0.1.0` tools |
| **Later** | **`v1.6+`** *(Implemented)* | Local recipe compilation (`moonwater compile-recipe`, Constitution Art. 13 Phase D), offline MCP server (`moonwater mcp`), & 12-task deterministic MCP protocol/policy benchmark ([ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)) | **0 new microtools** — 0 new external crates; freeze remains active |

---

### Now — `v1.3.0`: Cohort Plumbing Completion, LMIC Memory Hardening & Sprawl Freeze *(Active)*

**User outcome:** Close the last four deterministic clinical/cohort format gaps identified by external bioinformatics review ([ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md)) *and* remove the remaining browser JS-heap / whole-genome FASTA memory ceilings on 2–4 GiB LMIC clinic laptops—with **0 new external crates in `Cargo.lock`**.

1. **Merged on `main` (`v1.3.0-dev` — 42 Tools / 32 Streaming WASMs / 40 Lean 4 Proofs):**
   - **Expanded Formal Proof Suite (`PR #121`):** Lifted machine-checked Lean 4 (`v4.36.0`) theorems from 24 to **40 zero-`sorry` theorems** adding `ModPileupMonoid` (intraoperative methylation accumulation), `GenomicIndex` (`.bai`/`.csi` `VirtualOffset` & `reg2bins` query soundness), and `ParallelBgzf` (`1T == NT` ordered block framing).
   - **Browser Indexed Region Slicing UI & Turnkey Oncology Portal (`PR #120`, `PR #123`):** Added local `.bai`/`.tbi`/`.csi`/`.fai` `File.slice()` locus pre-slicing directly in the `moonwater.dev` tool workbench, shipped [`examples/oncology-preflight-portal/`](../examples/oncology-preflight-portal/README.md), and recorded live oncology burn-in & parallel BGZF benchmarks.
   - **Zero-Dependency Coordinate Liftover ([ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md) Phase 2A, `PR #122`):** Shipped `moonwater.bed-liftover@0.1.0` (`experimental`, `moonwater-abi-v2` + `moonwater-stream-v1`) supporting UCSC `.chain` `hg19/GRCh37 ↔ hg38/GRCh38` liftover with exact `u128` base-10 `minMatch`, BED6 strand flipping on minus chains, and explicit ambiguity/contig guardrails.
   - **UMI Extraction & BAM Family-Size QC ([ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md) Phase 2B, `PR #124`):** Added backwards-compatible inline 5'/3' UMI header extraction to `moonwater.seq-trim@1.0.0` (`umiLength`, `umiSkip`, `umiReadEnd`) and shipped `moonwater.bam-umi-stats@0.1.0` (`experimental`, `moonwater-stream-v1`, `--threads <N>`) for `RX:Z:`/`MI:Z:` singleton, duplex, and family-size histograms.
   - **Opt-In Structural Variant & Breakend Intervals ([ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md) Phase 2D, `PR #126`):** Added default-off `useSvEnd: true` symbolic `INFO/END` (`[POS - 1, END)`) and bracketed `BND` mate projection across `moonwater.vcf-bed-intersect@1.0.0` and `moonwater.vcf-stats@1.0.0`.
   - **Pure-Rust GA4GH BCFv2.2 Codec ([ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md) Phase 2C, `PR #125`):** Shipped internal `moonwater-bcfio` (reusing ADR-0004 pure-Rust `flate2`) plus streaming `moonwater.bcf-to-vcf@0.1.0` and `moonwater.vcf-to-bcf@0.1.0` (`--threads <N>`, `moonwater-stream-v1`, 88/88 bidirectional `bcftools 1.19` checks), bringing the catalog to **42 microtools**.
   - **LMIC Browser/RAM Memory Hardening & OPFS Checkpoints ([ADR-0020](decisions/0020-streaming-memory-hardening-and-opfs-sinks.md), `PR #127`):** Replaced `seq-stats` `O(R)` length vector with an exact hybrid dense+sparse histogram (`<= 512 KiB` dense buckets + sparse long-read tail); added opt-in `assumeSorted` `O(1)`-site merge-join and `moonwater-stream-v1` to `vcf-concordance`; added `moonwater-stream-v1` + `.fai` `Blob.slice()` GRCh38 browser runners (`O(single contig)` RAM) to `vcf-normalize` and `bed-nuc` (lifting streaming WASM coverage to **32 modules**); and shipped streaming output sinks + crash-resumable Origin Private File System (OPFS) `StageCut` checkpoints in `@moonwater/wasm`.
2. **`v1.3.0` Release Exit Criteria:**
   - Pass full native, `wasm32-wasip1`, Playwright Chrome E2E, and Tier 2b conformance gates on the unified 42-tool / 32-streaming-WASM catalog; publish `v1.3.0` release artifacts across GitHub Releases, GHCR, PyPI, npm, and `moonwater.dev`.
   - **Activate the post-`v1.3.0` new-tool freeze.**

---

### Next — `v1.4.0`: Zero-Friction Installation & Task-First UX ("First Result in < 60 Seconds")

**User outcome:** A bioinformatician, clinician-researcher, student in an LMIC lab, or coding agent can go from discovering Moonwater to running a verified pre-flight check or PHI redaction on **their own local files in under 60 seconds**—without manually hunting down CLI tarballs, writing raw JSON config strings by hand, or scanning a 42-row alphabetical table to figure out where to start.

1. **Self-Contained `pip install moonwater` Platform Wheels *(Ready for `v1.4.0` tag — [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md))*:**
   - `.github/workflows/publish-python.yml` builds, ABI-checks (`--verify-linux-abi`), venv-smoke-tests, and publishes self-contained platform wheels using static zero-glibc Linux musl binaries (`manylinux_2_28_x86_64.musllinux_1_2_x86_64`, `manylinux_2_28_aarch64.musllinux_1_2_aarch64`, `macosx_11_0_arm64`, `win_amd64`) via zero-dependency `scripts/packaging/build-python-wheel.py`, bundling `moonwater/_bin/moonwater[.exe]`, `[project.scripts]` (`moonwater`), `python -m moonwater`, and `Moonwater.doctor()` with console-script anti-recursion and 0 `Requires-Dist` (preserving the pure-Python `sdist` fallback).
2. **1-Command Native Installers & Expanded Clinic OS/Arch Coverage *(Ready for `v1.4.0` tag — [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md))*:**
   - `.github/workflows/release.yml` covers prebuilt binaries and self-verifying LMIC air-gapped offline bundles for **`x86_64-pc-windows-msvc`** (`.zip` + `verify-offline.ps1`) and **`aarch64-unknown-linux-gnu`** (`.tar.gz`), alongside `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin`.
   - `scripts/packaging/render-homebrew.py` supports multi-arch Linux (`--require-linux-arm64`), `release.yml` adds secret-gated `HOMEBREW_TAP_TOKEN` sync to `gmAnthony/homebrew-tap` (`brew install gmanthony/tap/moonwater`), and zero-telemetry fail-closed installers (`scripts/packaging/install.sh` / `install.ps1`) verify `SHA256SUMS.txt` strictly before extraction.
3. **Task-First Workflow Launchers & Human-Readable QC Cards on `moonwater.dev` *(Implemented — [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md))*:**
   - Task-oriented **"Start with a Workflow"** entry points live on `moonwater.dev` (`PR #128`) for launching pre-flight QC, PHI redaction, the Visual Composer, and oncology edge workflows.
   - `moonwater.dev` workbench wires ACK-paced worker streaming output sinks (`"Stream output to disk"` via `window.showSaveFilePicker`) directly to disk without retaining transformed output blobs in JS heap RAM, aborting partial streams cleanly on error/cancel/timeout.
   - Canonical JSON outputs and [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) receipts are paired with live copy-paste CLI command snippets (`<CliCommandSnippet />`) and a printable local QC summary card (`<QcSummaryCard />`, strictly contract-reported fields & verdicts with zero invented thresholds and `scientificValidation: "not-provided"`).
4. **Human-Friendly CLI Ergonomics Over Strict Agent Contracts *(Implemented — [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md))*:**
   - Canonical `--config <JSON>`, `--input-port`, and JSON stderr ([ADR-0010](decisions/0010-error-contract-v2.md)) remain 100% intact for agents and reproducible scripts, paired with `--version`/`-V`/`version`, offline privacy-safe `moonwater doctor [--json]`, `--echo-config` on `stderr`, trailing positional `[FILE]` on single-input `run`, and 6 explicit zero-guessing shortcuts (`seq-stats --format`, `bam-stats`, `vcf-stats`, `bed-stats`, `gff-stats --format`, `seq-detect`).
5. **`v1.4.0` Exit Criteria:**
   - Clean-room install test (`pip install moonwater` and native binary install) succeeds in `< 60 seconds` with zero manual PATH plumbing across Linux `x86_64`, Linux `arm64`, macOS `arm64`, and Windows `x86_64` on the `v1.4.0` tagged release run.
   - Browser workbench streams a `> 1 GiB` compressed local `.fastq.gz` / `.bam` transform directly to a local file sink in Chrome with bounded memory and a verified [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) receipt.

---

### Next — `v1.5.0`: Real-World Corpus Burn-In & `0.1.0 → 1.0.0` Contract Graduation

**User outcome:** Clinical engineers and pipeline authors gain frozen `1.0.0` (`released`) stability guarantees across Moonwater's newer BAM transformation, liftover, BCF2, UMI, and oncology primitives—backed by transparent real-data burn-in evidence rather than synthetic fixtures alone.

1. **Public Clinical & Cohort Real-Data Burn-In Suite v2 *(Offline harness & corpus entries implemented; external multi-GB/C-tool runs optional)*:**
   - Extended `validation/differential/public_corpus.json` with UCSC `hg19ToHg38`/`hg38ToHs1` `.chain`, 1000 Genomes BCFv2.2, and UMI BAM benchmark entries.
   - Shipped self-contained offline burn-in & adversarial suites (`validation/differential/run_v150_cohort_burnin.py`, `validation/differential/run_v150_graduation_audit.py`, and `crates/cli/tests/adversarial_v150_experimental.rs` — which surfaced and fixed raw header/POS PHI error leaks in `moonwater-bcfio` / `moonwater-vcf-to-bcf`).
   - Current six-gate readiness evidence across all 10 `0.1.0` tools and 4 `0.1.0` recipes is published in [v150-graduation-readiness.md](v150-graduation-readiness.md) (honestly noting 3 minor spec-section gaps, absent external `samtools`/`bcftools`/`liftOver` live runs on the headless VM, and `AWAITING_MAINTAINER_APPROVAL` for Gate 6).
2. **Objective Six-Gate `0.1.0 → 1.0.0` Graduation Wave:**
   - Every `0.1.0` (`experimental`) microtool and curated recipe must clear six objective gates before a maintainer ADR promotes it to `1.0.0` (`released`):

| Graduation Gate | Requirement Before `1.0.0` Freeze |
| --- | --- |
| **1. Contract & Tie-Break Completeness** | Versioned `specs/tools/<tool>-v1.md` specifying all inputs, edge cases, tie-breakers, error kinds, and memory complexity with zero unresolved `TBD`s. |
| **2. Cross-Target & Streaming Parity** | Bit-for-bit identical output (or declared numerical profile) verified across native CLI, `wasm32-wasip1`, and browser `moonwater-stream-v1` (`1 B` / `7 B` / `64 KiB` chunk invariance) + `1T == NT` thread parity where parallelized. |
| **3. Adversarial & PHI-Safe Robustness** | Zero panics/traps under malformed/truncated fuzz inputs and mechanically tested PHI-safe error diagnostics ([ADR-0010](decisions/0010-error-contract-v2.md)). |
| **4. Incumbent Differential or Independent Oracle** | Live differential characterization against an established reference (`samtools`, `bcftools`, `bedtools`, UCSC `liftOver`, PyTorch) + independent stdlib Python oracle in `validation/<tool>/verify_reference.py`. |
| **5. Real-World Public Corpus Burn-In** | Executed cleanly on representative public real-world genomics files in `validation/differential/` with all deliberate contract divergences documented. |
| **6. Maintainer Graduation ADR** | Explicit human approval under [Constitution Article 12](../CONSTITUTION.md#article-12-versioning-human-authority-and-release) confirming the schema is ready for strict SemVer `1.0.0` freeze (`scientificValidation` remains `"not-provided"`). |

3. **Workflow-Engine Subworkflows & PyPI `Production/Stable` Promotion:**
   - **Pre-Flight QC subworkflows & IQ/OQ report templates *(Implemented — [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md))*:** Drop-in Pre-Flight QC subworkflows live under [`examples/workflows/`](../examples/workflows/README.md) for Nextflow (`nf-core` conventions), Snakemake 8+, and WDL 1.1 (verified natively via `examples/workflows/test_workflows.py --cli-bin`), paired with the 42-tool / 16-recipe AMP/CAP/ISO 20397-2 IQ/OQ/PQ traceability matrix and recipe verification matrix in `validation/tier2b/run_conformance.py --report-md`.
   - Promote PyPI package metadata from `Development Status :: 4 - Beta` to `5 - Production/Stable` once self-contained binary wheels (`v1.4.0`) publish cleanly and the Tier A `1.0.0` graduation wave completes.

---

### Later — `v1.6+`: Demand-Gated Platform Extensions

Both `v1.6+` platform extensions are now **implemented under [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)** with **0 new microtools**, **0 new external dependencies**, and the post-`v1.3.0` new-tool freeze preserved (42 tools total; 10 `0.1.0` tools remain `experimental` pending human Gate 6 graduation; `scientificValidation: "not-provided"`). Hosted cloud builders, CRAM, heuristic UMI consensus calling, general ML frameworks, and Tier C callers remain explicitly parked/non-goals:

1. **Local Compiled Recipe Artifacts (`moonwater compile-recipe`, [Constitution Article 13](../CONSTITUTION.md#article-13-compiled-recipes-and-the-evidence-catalog) Phase D — Implemented, [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)):**
   - Validates a version-pinned `recipe.json` and emits an inspectable standalone Cargo workspace plus `COMPILED_RECIPE_MANIFEST.json`.
   - Supports `--target native|wasm32-unknown-unknown|wasm32-wasip1`, `--profile release|dev`, `--emit-only`, `--offline` (default), `--verify-input`/`--verify-input-port` reference-equivalence checks, and diagnostic `--inspect-intermediates <DIR>` on the compiled binary.
   - Explicitly distinguishes intra-wave `StreamEdge` bounded-pipe streaming from `StageCut` buffers required by sorting, global reductions, incompatible layouts, or branching ([ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md), Constitution Article 13 — no claim of universal zero-overhead fusion).
   - Pure-`std` recipes compile 100% air-gapped with zero external crates; ADR-0004 `flate2`-backed recipes (`gzip-decompress`, `bgzf-compress`, `bam-*`, `bcf-to-vcf`, `vcf-to-bcf`) require only the 6 pre-approved pure-Rust crates (`adler2`, `cfg-if`, `crc32fast`, `flate2`, `miniz_oxide`, `simd-adler32`) in local cache.
2. **Official Offline MCP Server & Deterministic Protocol Benchmark (`moonwater mcp` & `benchmarks/agent_eval/run_agent_benchmark.py` — Implemented, [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)):**
   - Zero-dependency, `#![forbid(unsafe_code)]`, strictly offline JSON-RPC 2.0 stdio server supporting both newline-delimited and `Content-Length:` framing, `--root <DIR>` path sandboxing, `--read-only`, and `--max-inline-bytes <BYTES>`, exposing **4 resources** (`moonwater://catalog/tools`, `moonwater://catalog/recipes`, `moonwater://catalog/tool/<id>`, `moonwater://recipes/<id-or-slug>`) and **10 tools** (`moonwater_doctor`, `moonwater_list_tools`, `moonwater_describe_tool`, `moonwater_check_recipe`, `moonwater_run_tool`, `moonwater_run_recipe`, `moonwater_verify_receipt`, `moonwater_redact_reproducer`, `moonwater_vendor_tool`, `moonwater_compile_recipe`).
   - Paired with `benchmarks/agent_eval/run_agent_benchmark.py`, a 12-task deterministic stdlib Python MCP protocol & policy benchmark (pipeline assembly & port typing, 5 silent-bug detections vs naive shell baseline, PHI-safe error recovery & scrubbing, receipt tamper detection & compiled-recipe equivalence) — explicitly **not** an LLM reasoning benchmark or clinical validation.

---

## Explicit Non-Goals

Saying **no** clearly is how Moonwater stays inspectable, trustworthy, and useful. We distinguish permanent constitutional boundaries from session ideas that are deliberately parked so they do not distract from `v1.3.0`–`v1.5.0`.

### Permanent Constitutional Non-Goals

- **No drive-by rewrites of empirically calibrated Tier C engines:** We do not plan to reimplement `BWA-MEM`, `Minimap2`, `STAR`, `Dorado`, `GATK HaplotypeCaller`, `Mutect2`, `DeepVariant`, or haplotype-graph truth comparators (`hap.py` / `rtg vcfeval`) without dedicated biological validation ownership or upstream author collaboration.
- **No hosted biological-data SaaS, user accounts, or telemetry:** Researcher and patient files never leave the user's chosen execution boundary ([Constitution Article 3](../CONSTITUTION.md#article-3-privacy-and-execution-boundaries)).
- **No replacement for cluster workflow schedulers:** Moonwater builds deterministic microtools and single-node/browser DAGs that drop cleanly *inside* Nextflow, Snakemake, WDL, and SLURM—never a competing distributed cluster scheduler.
- **No blanket clinical or diagnostic validation claims:** Component verification proves software conformance to a mathematical contract; assay and clinical Performance Qualification (PQ) always belong to the laboratory (`scientificValidation: "not-provided"`).

### Deliberately Parked Ideas from Exploratory Sessions

| Discussed Idea | Disposition | Why It Is Parked (Anti-Drift Rationale) |
| --- | --- | --- |
| **CRAM 3.0 / 3.1 Codec** | **Deferred ([ADR-0012](decisions/0012-optional-format-adapters-evaluation.md))** | Full CRAM requires multi-codec decompression (`bzip2`, `lzma`, `rans`) and external reference-sequence resolution caches that conflict with zero-dependency copyability and zero-import WASM. Convert CRAM→BAM at the server boundary (`samtools view -b`). |
| **Heuristic UMI Duplex / Simplex Consensus Calling** | **Deferred (`fgumi` / `fgbio` boundary)** | Moonwater covers deterministic inline UMI extraction (`seq-trim`) and BAM family-size QC (`bam-umi-stats`). Empirical base-quality error modeling and duplex consensus calling remain upstream unless a dedicated Tier B validation benchmark is owned. |
| **General ML Framework / Additional Model Runners (ONNX, GBDT, CNNs)** | **Deferred ([Constitution Article 7](../CONSTITUTION.md#article-7-scientific-configuration-and-models))** | Moonwater is not a universal model framework. `moonwater.mlp-infer` covers deterministic tabular `safetensors` MLPs, and custom zero-import models can plug into the Visual Composer via BYO-WASM ([ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)). |
| **Hosted Cloud Recipe Build Service** | **Deferred ([Constitution Article 13](../CONSTITUTION.md#article-13-compiled-recipes-and-the-evidence-catalog))** | Local compilation (`moonwater vendor` and `moonwater compile-recipe` under [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)) provides zero server attack surface, zero metadata disclosure, and offline reproducibility. |
| **Publishing 80+ Internal Workspace Crates to `crates.io`** | **Deferred ([ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md))** | Avoids squatting dozens of micro-crate names while preserving `shadcn/ui`-style single-command source vendoring (`moonwater vendor`) and pinned Git dependencies. Selected shared format crates (`seqio`, `bedio`, `vcfio`, `gffio`) may be evaluated later on external Rust demand. |

---

## Shipped Foundations & Milestone Ledger (`v0.1.0` – `v1.3.0-dev`)

Everything below is shipped on `main` with `#![forbid(unsafe_code)]` across all scientific-core crates and **0 external dependencies** in the shipped scientific core (only pure-Rust `flate2` / `miniz_oxide` / `crc32fast` isolated to the [ADR-0004](decisions/0004-gzip-decompression-adapter-dependency.md) / [ADR-0012](decisions/0012-optional-format-adapters-evaluation.md) compression and BAM adapters, mechanically enforced by `scripts/ci/check-deps.py`). Granular per-release PR notes live in [CHANGELOG.md](../CHANGELOG.md).

### Current Platform Inventory (`main`)

| Layer | Shipped on `main` Today | Governing Specs & ADRs |
| --- | --- | --- |
| **Shared Format Crates & Indexing** | Zero-dep `moonwater-seqio` (FASTA/FASTQ + `.fai`), `moonwater-bedio` (BED3+ & genome tables), `moonwater-vcfio` (VCF 4.x), `moonwater-gffio` (GFF3/GTF); plus pure-Rust `moonwater-bamio` (SAMv1 BAM reader/writer, parallel BGZF `--threads`, `.bai`/`.tbi`/`.csi` slicers, `CG:B,I`, `MM`/`ML`, `SA:Z:`, `RX`/`MI`) | `crates/{seqio,bedio,vcfio,gffio,bamio}`, [ADR-0004](decisions/0004-gzip-decompression-adapter-dependency.md), [ADR-0012](decisions/0012-optional-format-adapters-evaluation.md), [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) |
| **42 Microtools Across 9 Domains** | **32 `released` (`1.0.0`):** `seq-detect`, `seq-filter`, `seq-kmer`, `seq-qual`, `seq-revcomp`, `seq-stats`, `seq-trim`, `fastq-pair-check`, `bed-complement`, `bed-intersect`, `bed-map`, `bed-merge`, `bed-nuc`, `bed-sample`, `bed-slop`, `bed-stats`, `bed-windows`, `vcf-bed-intersect`, `vcf-concordance`, [`vcf-filter`](specs/tools/vcf-filter-v1.md), [`vcf-normalize`](specs/tools/vcf-normalize-v1.md), `vcf-stats`, `gff-stats`, `gff-to-bed`, [`moonwater.redact`](specs/tools/redact-v1.md), `chrom-rename`, `gzip-decompress`, `bgzf-compress`, `bam-allele-counts`, `bam-depth`, `bam-mod-pileup`, `bam-stats`. **10 `experimental` (`0.1.0`):** `allele-concordance`, `bam-chimeric`, `bam-filter`, `bam-redact`, `bam-umi-stats`, `bcf-to-vcf`, `bed-liftover`, `mlp-infer`, `mod-pileup-merge`, `vcf-to-bcf` | [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md) |
| **16 Curated DAG & Fan-Out Recipes** | **12 `released` (`1.0.0`):** `filter-and-stats`, `filter-revcomp-stats`, `filter-and-kmer`, `fastq-qc-bundle`, `bed-merge-and-stats`, `vcf-filter-and-stats`, `clinical-panel-vcf-qc`, `gff-exon-panel-vcf-stats`, `nanopore-methylation-probe-prep`, `clinical-panel-bam-vcf-qc`, `nanopore-multimodal-bam-prep`, `harmonized-window-gc-profile`. **4 `experimental` (`0.1.0`):** `nanopore-methylation-to-mlp-infer`, `nanopore-intraoperative-methylation-step`, `rna-chimeric-fusion-candidates`, `somatic-panel-tumor-normal-qc` | `recipes/*.json`, [ADR-0009](decisions/0009-single-pass-fanout-recipes.md), [ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md) |
| **Browser WASM, `@moonwater/wasm` & Visual Composer** | **32 `moonwater-stream-v1` streaming WASM modules** (`0` host imports, `File.slice()` `O(1)` RAM, per-port `.gz`/BGZF lockstep decompression, `Blob.slice()` `.fai`/`.bai`/`.tbi`/`.csi` region slicing, ACK-paced disk-sink downloads), 17 two-input `moonwater-abi-v2` modules, Visual Recipe Composer (`/recipes/composer`) with wave flow simulator & fail-closed BYO-WASM steps, live CLI snippets, printable QC summary cards, and 2 turnkey browser portal starters | [ADR-0007](decisions/0007-multi-input-contracts-and-wasm-abi-v2.md), [ADR-0013](decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md), [ADR-0020](decisions/0020-streaming-memory-hardening-and-opfs-sinks.md), [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md) |
| **Concurrency, Receipts & PHI-Safe Errors** | Placement-aware `WavePlan` 256 KiB bounded streaming pipes, deterministic `--threads <N>` (`1T == NT` bit-for-bit across 17 tools), NIST FIPS 180-4 SHA-256 receipts ([ADR-0008](decisions/0008-self-certifying-provenance-receipts.md)), and PHI-safe Error Contract v2 ([ADR-0010](decisions/0010-error-contract-v2.md)) | [ADR-0005](decisions/0005-bounded-edge-pipes-and-backpressure.md), [ADR-0006](decisions/0006-deterministic-intra-tool-parallelism.md), [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md), [ADR-0010](decisions/0010-error-contract-v2.md) |
| **Formal, Differential & IQ/OQ Verification** | **40 Lean 4 theorems** (0 `sorry`), 28-case Real-World Ugly-Data Gauntlet, live differential characterization & 510-case seeded fuzzing vs. `seqkit`/`bedtools`/`bcftools`/`samtools`/`bgzip`/`tabix`, PyTorch `mlp-infer` equivalence, and 42-tool / 16-recipe AMP/CAP/ISO 20397-2 Lab IQ/OQ/PQ generator (`validation/tier2b/run_conformance.py --report-md`) | [Formal Verification](formal-verification.md), [Differential Characterization](differential-characterization.md), [Ugly-Data Gauntlet](ugly-data-gauntlet.md), [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md) |
| **Multi-Channel Distribution** | 4-target prebuilt binaries & LMIC offline bundles (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc` `.zip`), `install.sh` / `install.ps1` checksum-verifying installers, signed multi-arch `FROM scratch` & workflow OCI images (`ghcr.io/gmanthony/moonwater`), Nextflow (`nf-core`)/Snakemake/WDL Pre-Flight QC subworkflows, PyPI bundled wheels (`moonwater`, `4 - Beta`) & npm (`@moonwater/wasm`) OIDC Trusted Publishing, and multi-arch `Formula/moonwater.rb` | [distribution.md](distribution.md), [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md) |

### Release History & Forward Schedule Summary

| Release | Milestone Summary | Governing ADRs | Status |
| --- | --- | --- | --- |
| `v0.1.0` – `v0.2.0` | Core license, `seqio`/`bedio`/`vcfio`, browser WASM workbench, opt-in gzip boundary, bounded pipes, `--threads`, `moonwater-abi-v2`, SHA-256 receipts, fan-out recipes | [ADR-0001](decisions/0001-licensing-source-model-and-first-tool.md) – [ADR-0009](decisions/0009-single-pass-fanout-recipes.md) | **Shipped** |
| `v0.3.0` – `v0.4.0` | Error Contract v2, `moonwater.redact`, PyPI/Homebrew/LMIC bundles, `seq-trim`/`bed-complement`/`bed-slop`, `vcf-normalize`/`vcf-concordance`, multi-port DAGs, `gffio`, Lean 4 pilot (20 proofs) | [ADR-0010](decisions/0010-error-contract-v2.md), [ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md) | **Shipped** |
| `v0.5.0` – `v0.7.0` | Public real-data differential corpus, Visual Recipe Composer, `bgzf-compress` & `moonwater-bamio` (`bam-stats`/`bam-mod-pileup`/`bam-depth`/`bam-allele-counts`), `bed-map`/`bed-sample`/`bed-windows`/`bed-nuc`/`chrom-rename` (32 tools, 12 recipes) | [ADR-0012](decisions/0012-optional-format-adapters-evaluation.md) | **Shipped** |
| `v0.8.0` – `v0.9.0` | `moonwater-stream-v1` `O(1)`-RAM browser `File.slice()` streaming, `@moonwater/wasm` SDK, fail-closed BYO-WASM composer steps, Tier B `moonwater.mlp-infer@0.1.0` | [ADR-0013](decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md) | **Shipped** |
| `v1.0.0` – `v1.1.0` | Frozen `1.0.0` contracts across 32 Tier A tools & 12 recipes, adversarial parser fuzzing, Tier 2b IQ/OQ harness, npm OIDC publishing, `WavePlan` placement-aware streaming & flow simulator | [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md) | **Shipped** |
| `v1.2.0` | Signed OCI images & Nextflow/Snakemake/WDL modules, 28-case Ugly-Data Gauntlet, per-port `.gz` lockstep streaming, BGZF BAM writer (`bam-redact`, `bam-filter`), parallel BGZF, `.fai`/`.bai`/`.tbi`/`.csi` indexing, Oncology Track (`mod-pileup-merge`, `bam-chimeric`, FFPE/drop-out/somatic VAF, `allele-concordance`) | [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) | **Shipped** |
| `v1.3.0` | 40 Lean 4 proofs, workbench index slicing UI & oncology portal, `bed-liftover`, `seq-trim` UMI & `bam-umi-stats`, SV/BND intervals, pure-Rust BCF2 (`bcf-to-vcf`/`vcf-to-bcf`, `PR #125`), and LMIC memory/OPFS hardening + `.fai` GRCh38 WASM runners (`PR #127`, 42 tools / 32 streaming WASMs) → **new-tool freeze** | [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0020](decisions/0020-streaming-memory-hardening-and-opfs-sinks.md) | **Now (Merged on `main`, Release Tagging)** |
| `v1.4.0` | Self-contained 4-target `pip` wheels, Windows `x86_64` & Linux `arm64` releases/bundles, `install.sh`/`install.ps1`, multi-arch Homebrew tap sync, `moonwater doctor` & explicit shortcuts, browser streaming disk sinks, live CLI snippets, printable QC summary cards | [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md) | **Implemented (Awaiting Release Tag & E2E)** |
| `v1.5.0` | Public clinical/cohort real-data burn-in v2, six-gate `0.1.0 → 1.0.0` graduation wave, `nf-core`/Snakemake/WDL Pre-Flight QC subworkflows & AMP/CAP/ISO 20397-2 IQ/OQ templates (implemented, [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md)), PyPI `5 - Production/Stable` | [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md) + Planned Graduation ADR | **Next** |
| `v1.6+` | Local compiled recipe artifacts (`moonwater compile-recipe`, Constitution Art. 13 Phase D), zero-dependency offline MCP stdio server (`moonwater mcp`), & 12-task deterministic stdlib Python MCP protocol/policy benchmark (`benchmarks/agent_eval/`) | [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md) | **Implemented** |

---

## Constitutional Guardrails

Every roadmap horizon remains strictly bound by [CONSTITUTION.md](../CONSTITUTION.md):

- **Zero external dependencies by default** in shipped scientific-core crates (Article 10), enforced on every PR by `scripts/ci/check-deps.py`.
- **`#![forbid(unsafe_code)]`** across all scientific-core crates and CLI modules (Article 11).
- **Evidence before claims** (Article 2): benchmarks, differential characterization, formal proofs, and structural DAG checks never imply clinical or biological validation (`scientificValidation: "not-provided"`).
- **Private & deterministic by construction** (Articles 3 & 4): zero network access during execution, zero WASM host imports, PHI-safe error messages, and zero ambient environment variables, timestamps, or thread counts altering scientific outputs.

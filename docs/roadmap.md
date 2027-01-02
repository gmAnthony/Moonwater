# Project Moonwater Roadmap

> **Status & Honest Validation Boundary ([Constitution Article 2](../CONSTITUTION.md#article-2-evidence-before-claims)):** As of **`v1.8.0`**, Project Moonwater ships **58 microtools across 9 domains** (**44 `released` frozen at `1.0.0`** under [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md), and [ADR-0035](decisions/0035-v1-8-0-bam-cat-and-bam-index-1-0-0-graduation.md) + **14 `experimental` at `0.1.0`** across Goal 5 Waves A–C and Goal 6 Phases 6.1–6.2 under [ADR-0033](decisions/0033-goal-5-wave-a-indexing-and-interval-vcf-glue.md), [ADR-0036](decisions/0036-goal-5-wave-b-longread-and-phasing-qc.md), [ADR-0037](decisions/0037-goal-6-edge-oncology-workbench-and-additive-byow.md), [ADR-0038](decisions/0038-goal-5-wave-c-bam-merge-and-bounded-spill-bam-sort.md), and [ADR-0039](decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md)) and **19 curated recipes** (**17 `released` at `1.0.0`** + **2 `experimental` at `0.1.0`**), **48 zero-host-import streaming WebAssembly modules** (`45` `moonwater-stream-v1` + `3` variadic `moonwater-stream-v2`), default-on Phase E fused compiled recipes ([ADR-0025](decisions/0025-phase-e-bioinformatics-fusion-compiler.md)), an embedded `2.82 KiB` zero-import WASM SHA-256 helper ([ADR-0030](decisions/0030-standalone-wasm-sha256-helper.md)), a 5-case Biological Null-Control Gauntlet & 10-parameter `0.5× / 2.0×` [Constant-Sensitivity Ledger](constant-sensitivity-ledger.md), and **123 machine-checked Lean 4 specification theorems** covering `58/58` tools. Passing component conformance goldens, Lean 4 proofs, differential characterization suites, null controls, and structural DAG checks (`composition: "compatible"`) do **not** constitute biological or clinical assay validation: every tool and recipe retains `scientificValidation: "not-provided"`.

## North Star & Strategic Posture

Project Moonwater exists to make **auditable, deterministic bioinformatics pipelines effortless to inspect, verify, and run anywhere**—without requiring multi-gigabyte container images, opaque dependency trees, or remote uploads of sensitive biological data.

Everything we build serves three concrete, underserved realities in genomics:

1. **Privacy-constrained clinical & PHI edge workflows:** Sensitive patient and study files (FASTQ, BAM, VCF/BCF, BED panels) run 100% locally—in a zero-upload browser session at [moonwater.dev](https://moonwater.dev), inside an embedded [`@moonwater/wasm`](../packages/moonwater-wasm/README.md) portal, or on an air-gapped workstation—with zero network capability, zero WASM host imports, zero telemetry, and PHI-safe error diagnostics ([Constitution Article 3](../CONSTITUTION.md#article-3-privacy-and-execution-boundaries)).
2. **Low-to-middle income country (LMIC) & resource-bounded laboratories:** Heavy Docker/Conda/JVM stacks, unstable multi-gigabyte downloads, and cloud egress fees should never be prerequisites for rigorous genomics QC and preprocessing. Small static binaries, `O(1)`-RAM `File.slice()` browser streaming, self-verifying air-gapped bundles, and `shadcn/ui`-style zero-dependency copyable Rust source keep reproducible computation accessible on modest laptops.
3. **AI-agent-assembled bioinformatics pipelines:** Agents require machine-readable schema discovery (`list --json`, `describe --json`, [`/llms.txt`](/llms.txt)), typed JSON configuration, structured machine-actionable errors ([ADR-0010](decisions/0010-error-contract-v2.md)), an offline sandboxed MCP server (`moonwater mcp` + [`examples/mcp/`](../examples/mcp/README.md)), a zero-third-party composite GitHub Action ([`action.yml`](../action.yml)), and cryptographic provenance receipts ([ADR-0008](decisions/0008-self-certifying-provenance-receipts.md))—not brittle flag-guessing over ad hoc shell pipes.

### Strategic Pivot: Last-Mile Usefulness Over Tool Sprawl

Across `v0.1.0` through `v1.8.0` ([ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md)–[ADR-0039](decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md)), Moonwater has built the deterministic genomics plumbing layer: FASTA/FASTQ (+ `.fai`), BED3+ (+ subtraction & `.chain` liftover), VCF 4.x (+ normalization, concordance, query/concat, phase stats, `.tbi`/`.csi` indexing, SV/BND intervals) and pure-Rust binary BCF2, GFF3/GTF, gzip/parallel BGZF, SAMv1 BAM (+ `.bai`/`.csi` slicing, `MM`/`ML` methylation & probe projection, `SA:Z:` fusions, UMI stats, cfDNA binning, real-time slicing, long-read QC, k-way merge, bounded-spill external sort + browser OPFS spill driver, PHI redaction), placement-aware multi-port streaming DAGs, local recipe compilation with default-on Phase E fusion (`moonwater compile-recipe`), crash-resumable opt-in OPFS `StageCut` + disk-sink Recipe Runner, an offline MCP server (`moonwater mcp` + `examples/mcp/`), a zero-third-party composite GitHub Action (`action.yml`), and frozen-model BYOW inference (`mlp-infer@1.0.0`, `linear-infer@0.1.0`, `tree-infer@0.1.0`, zero clinical weights shipped).

**The post-`v1.3.0` domain-sprawl freeze remains active; only ADR-gated Goal 5/6 seam tools were added.** All **44 baseline microtools** and **17 curated recipes** are frozen at **`1.0.0` (`released`)** under [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md) and [ADR-0035](decisions/0035-v1-8-0-bam-cat-and-bam-index-1-0-0-graduation.md), joined by **14 `experimental` (`0.1.0`)** Goal 5 Waves A–C & Goal 6 Phases 6.1–6.2 tools and **2 `experimental` (`0.1.0`)** recipes (**58 tools** and **19 recipes** total), keeping ongoing focus on:

- **Zero-upload browser utility in seconds:** Task-first pre-flight QC, local PHI redaction, crash-resumable OPFS `StageCut` + disk-sink Recipe Runner, OPFS external BAM sort/merge, route code-splitting, and Visual Composer `compile-recipe` export on [moonwater.dev](https://moonwater.dev).
- **True 1-command installation (`< 60 seconds` to first verified result):** Composite GitHub Action (`uses: gmAnthony/Moonwater@v1.8.0`), self-contained `pip install moonwater` wheels (`Development Status :: 5 - Production/Stable`), multi-arch Homebrew tap sync, `install.sh`/`install.ps1`, and 4-target prebuilt binaries & LMIC offline bundles.
- **Public corpus verification & stability:** Maintaining `1.0.0` SemVer stability, `benchmarks/results/`, live reference differential checks, and cohort burn-in toward `1.0.0` graduation for `0.1.0` tools.
- **Measured, constitution-preserving performance:** Real-scale benchmarks first, then specialization-driven fast paths and fused compiled recipes. See [Active Goals](#active-goals).

---

## Usable Today: High-Impact Workflows Ready Right Now

You do not need to wait for future releases to use Moonwater on real local files. Five end-to-end capabilities are live today across [moonwater.dev](https://moonwater.dev), the native `moonwater` CLI (`v1.8.0`), `@moonwater/wasm`, Python (`5 - Production/Stable`), GitHub Actions (`action.yml`), and signed OCI images:

| Workflow Wedge | What You Can Do Right Now | Entry Points |
| --- | --- | --- |
| **1. Zero-Upload Pre-Flight Sequencing, Alignment & Panel QC** | Catch truncated `.gz`/BGZF streams, swapped or truncated paired-end FASTQ mates (`fastq-pair-check`), two-color poly-G tails (`seq-trim`), silent `chr1` vs `1` contig mismatches (`vcf-bed-intersect`, `bam-depth`, `chrom-rename`), and low-coverage panel targets **locally in Chrome (`File.slice()` `O(1)` RAM)** with crash-resumable OPFS `StageCut` checkpoints and disk sinks before spending hours uploading multi-GB files. | [Browse Tools](https://moonwater.dev) · `recipes/fastq-qc-bundle.json` · `recipes/clinical-panel-bam-vcf-qc.json` |
| **2. Local PHI Bug-Reproducer Redaction** | *"Keep the grammar, remove the biology"*: deterministically scrub sequence bases, read names, sample IDs, coordinates, and BAM `@RG`/`@PG`/`@CO` headers + aux tags with an explicit `SplitMix64` seed so clinical engineers can share structural bug reproducers without leaking patient sequences. | [`moonwater.redact`](specs/tools/redact-v1.md) (`1.0.0`) · [`moonwater.bam-redact`](specs/tools/bam-redact-v1.md) (`1.0.0`) |
| **3. Visual Multi-Port DAG Composer, Compiled Recipes & Cryptographic Receipts** | Wire linear, 1→N single-pass fan-out ([ADR-0009](decisions/0009-single-pass-fanout-recipes.md)), and multi-port DAG ([ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md)) pipelines visually in the browser, export `moonwater compile-recipe` commands (native, WASI, and streaming browser WASM `moonwater-stream-v1` + `abi-v2`), slice indexed BAM/VCF/FASTA regions via `.bai`/`.tbi`/`.csi`/`.fai`, and emit byte-identical NIST FIPS 180-4 SHA-256 provenance receipts ([ADR-0008](decisions/0008-self-certifying-provenance-receipts.md)). | `/recipes/composer` · `moonwater compile-recipe` · `moonwater run-recipe --receipt` · `moonwater verify-receipt` |
| **4. Oncology & Nanopore Edge Pre-Flight (`1.0.0` + Goal 5/6 Track)** | Run `1.0.0` targeted somatic panel exon drop-out & FFPE strand-bias checks, LOH-aware Tumor–Normal swap detection (`allele-concordance@1.0.0`), `SA:Z:` chimeric fusion/ITD candidate extraction (`bam-chimeric@1.0.0`), `mod-pileup-merge@1.0.0` accumulation, real-time long-read/cfDNA QC (`bam-time-slice`, `bam-longread-qc`, `bam-bin-counts`, `vcf-phase-stats`), and BYOW frozen inference (`mlp-infer@1.0.0`, `linear-infer@0.1.0`, `tree-infer@0.1.0`) with abstention gates (zero clinical weights shipped). | [`examples/oncology-preflight-portal/`](../examples/oncology-preflight-portal/README.md) · [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) · [ADR-0036](decisions/0036-goal-5-wave-b-longread-and-phasing-qc.md) – [ADR-0039](decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md) |
| **5. Copyable Rust Source, Offline MCP, GitHub Action, Signed OCI & Air-Gapped LMIC Bundles** | Copy or vendor any zero-dependency Rust microtool directly into your codebase (`moonwater vendor`), connect AI agents offline via `moonwater mcp` + [`examples/mcp/`](../examples/mcp/README.md), install/verify in CI with `uses: gmAnthony/Moonwater@v1.8.0` ([`action.yml`](../action.yml)), run signed `FROM scratch` containers in Nextflow/Snakemake/WDL, or deploy a self-verifying air-gapped bundle (`moonwater` CLI + full offline `moonwater.dev` WASM catalog). | [distribution.md](distribution.md) · [`action.yml`](../action.yml) · [`examples/mcp/`](../examples/mcp/README.md) · [`examples/workflows/`](../examples/workflows/README.md) · [`/llms.txt`](/llms.txt) |

---

## Scope, Verification Philosophy & Ecosystem Stewardship

### Complete Within Our Lane, Not Lookalike Monoliths

Moonwater aims to be **cohesive and complete across the deterministic genomics plumbing layer**—format parsing, exact QC, preprocessing, interval algebra, coordinate liftover, variant normalization, concordance auditing, PHI-safe redaction, and single-receipt DAG composition. If one missing deterministic glue step forces a clinical portal, LMIC workstation, or AI agent back into a multi-gigabyte container image, Moonwater's core guarantees (zero-upload browser execution, compact static binaries, and single-receipt provenance) break at that seam.

At the same time, Moonwater does **not** build drive-by rewrites of empirically calibrated aligners, basecallers, or statistical variant callers (`BWA-MEM`, `Minimap2`, `STAR`, `Dorado`, `GATK HaplotypeCaller`, `Mutect2`, `DeepVariant`). Around those domain engines, Moonwater provides the auditable, zero-dependency pre-flight gates, post-alignment reducers, and provenance primitives that researchers and clinical engineers compose cleanly.

### Three-Tier Rewrite Policy & Four-Gate Anti-Drift Filter

Every proposed capability—especially ideas generated across exploratory brainstorming sessions—is evaluated against three explicit scope tiers:

| Tier | Scope & Examples | Policy |
| --- | --- | --- |
| **Tier A: Closed-form & deployment-painful plumbing** | Unambiguous contracts where independent implementations *must* agree, plus legacy QC/preprocessing glue trapped in heavy C/JVM/Perl/Conda stacks (parsers, exact QC, `bed-merge`/`bed-subtract`/`bed-map`/`bed-liftover`, [`vcf-normalize`](specs/tools/vcf-normalize-v1.md)/`vcf-concordance`/`bcf-to-vcf`/`vcf-concat`/`vcf-query`, `bam-stats`/`bam-depth`/`bam-filter`/`bam-umi-stats`/`bam-cat`/`bam-index`/`bam-merge`/`bam-sort`, `.fai`/`.bai`/`.tbi`/`.csi` indexing & slicing, SHA-256 receipts, [`moonwater.redact`](specs/tools/redact-v1.md)/`bam-redact`). | **Core lane (43 Tier A tools frozen at `1.0.0` under [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md), and [ADR-0035](decisions/0035-v1-8-0-bam-cat-and-bam-index-1-0-0-graduation.md); 12 Goal 5/6 Tier A tools at `0.1.0`).** Backed by differential characterization against incumbent reference tools with explicit agreement and divergence tables. |
| **Tier B: Algorithmic tools with clear specs & owned benchmarks** | Deterministic operations beyond pure format plumbing, such as frozen-model tabular inference (`mlp-infer@1.0.0`, `linear-infer@0.1.0`, `tree-infer@0.1.0` under [Constitution Article 7](../CONSTITUTION.md#article-7-scientific-configuration-and-models)). | **`mlp-infer` graduated to `1.0.0` (`released`, [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md)); `linear-infer` and `tree-infer` at `0.1.0` ([ADR-0037](decisions/0037-goal-6-edge-oncology-workbench-and-additive-byow.md), [ADR-0039](decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md)).** Zero clinical weights shipped, `scientificValidation: "not-provided"`. |
| **Tier C: Empirically calibrated biological monoliths** | Aligners, assemblers, basecallers, germline/somatic statistical callers, and haplotype-graph comparators encoding years of sequencing-physics heuristics and clinical paralog edge cases. | **Out of scope** without dedicated biological/clinical validation ownership or direct collaboration with upstream domain authors. |

Before any new idea enters the active roadmap, it must pass **four sequential anti-drift gates**:

1. **Last-Mile Priority Gate:** Does building this create more immediate user value than removing installation friction, improving task-first UX, or burning in our existing tools? *(New tool proposals fail this gate by default unless they fix a blocking defect in an existing workflow.)*
2. **Seam & Deployment ROI Gate:** Does it eliminate an opaque container/Conda dependency, unlock zero-upload browser execution, or keep an end-to-end workflow under one [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) provenance receipt?
3. **Honest Oracle Gate:** Do we have a closed-form mathematical specification + live differential oracle against an established reference tool (Tier A), or a reproducible public benchmark suite with explicit numerical tolerances (Tier B)?
4. **Constitutional Zero-Bloat Gate:** Can it ship with `#![forbid(unsafe_code)]`, zero WASM host imports, and zero new external Rust crates under [Constitution Article 10](../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions) (enforced in CI by `scripts/ci/check-deps.py`)?

### The Three-Tier Evidence Ladder

A green test suite is evidence; it is never clinical absolution. Moonwater separates three distinct claims across CLI output, documentation, and [moonwater.dev](https://moonwater.dev):

| Tier | Question Answered | Where Evidence Lives |
| --- | --- | --- |
| **1. Benchmarked** | How fast and how much memory on a specific workload, thread count, and machine? | `benchmarks/run_benchmarks.py`, `benchmarks/results/v1.7.0-cohort-and-compiled-quick.md`, `benchmarks/results/v1.8.0-goal5-goal6-experimental-standard.md`, & per-tool **Benchmarks** tab (median, IQR, peak RSS / WASM linear memory, artifact bytes) |
| **2. Component-Verified** | Does the implementation obey its written contract across edge cases, chunk sizes, thread counts (`1T == NT`), and native/WASI/browser targets? | `validation/` reference oracles, 123 Lean 4 proofs ([Formal Verification](formal-verification.md)), 38-case [Ugly-Data Gauntlet](ugly-data-gauntlet.md), 5-case Null-Control Gauntlet, Tier 2b IQ/OQ harness, and live [Differential Characterization](differential-characterization.md) |
| **3. Clinically / Scientifically Validated** | Is the complete assay and pipeline fit for a specific biological or clinical decision on patient samples? | **Strictly owned by the laboratory or study.** Every Moonwater record states `scientificValidation: "not-provided"` |

### Ecosystem Stewardship

Moonwater complements established open-source bioinformatics ecosystems (`htslib`/`samtools`/`bcftools`, `bedtools`, `seqkit`, `biowasm`/Aioli, `noodles`, and Fulcrum Genomics' `fgumi`). See the [Ecosystem Comparison](ecosystem-comparison.md) for an honest architectural breakdown of when to choose Moonwater (`@moonwater/wasm` / CLI) versus `biowasm`, `noodles`, or `htslib` on HPC servers.

---

## How We Track Work: Goals Here, Tasks in GitHub Issues

This roadmap records **direction**: the North Star, scope boundaries, and a small set of active goals with measurable exit criteria. It deliberately does **not** list individual tasks or per-release feature inventories.

- **Work items** live in [GitHub Issues](https://github.com/gmAnthony/Moonwater/issues). Each active goal maps to a [GitHub milestone](https://github.com/gmAnthony/Moonwater/milestones).
- **Labels** classify the kind of work: `perf`, `benchmark`, `wasm`, `research-spike` (time-boxed investigation that produces evidence or a design note, not a commitment), `needs-decision` (requires a recorded maintainer decision under [Constitution Articles 10 & 12](../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions) before implementation), and `protected-change` (touches frozen contracts, goldens, receipts, tolerances, or CI gates).
- **Shipped history** lives in [CHANGELOG.md](../CHANGELOG.md) and the [Architecture Decision Records](decisions/); this page keeps only a one-line-per-release summary.
- **New goals** must pass the four anti-drift gates above before they are added here.

---

## Active Goals

The `v1.7.0` freeze completed the deterministic plumbing surface (42 / 42 `1.0.0` tools and 16 / 16 `1.0.0` recipes, plus 2 `0.1.0` ONT BAM tools and 1 recipe under [ADR-0026](decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)). This cycle focused on making Moonwater measurably fast **without** giving up the properties that make it trustworthy: zero dependencies, `#![forbid(unsafe_code)]`, byte-identical output across native / WASI / browser, `1T == NT` determinism, and honest evidence.

> **Honest performance record:** All three goals below now have `>= 100 MiB` reference-paired measurements in [`benchmarks/results/v1.7.0-large.md`](../benchmarks/results/v1.7.0-large.md), [`benchmarks/results/v1.7.0-per-stage-breakdown.md`](../benchmarks/results/v1.7.0-per-stage-breakdown.md), [`benchmarks/results/v1.7.0-bgzf-level-sweep-139.md`](../benchmarks/results/v1.7.0-bgzf-level-sweep-139.md), [`benchmarks/results/v1.7.0-wasm-sha256-profile.md`](../benchmarks/results/v1.7.0-wasm-sha256-profile.md), and [`benchmarks/results/v1.7.0-phase-e-large-fusion.md`](../benchmarks/results/v1.7.0-phase-e-large-fusion.md). Where pure-Rust `miniz_oxide` DEFLATE/INFLATE remains slower than C `libdeflate`/`zlib` in `samtools` (default level 6), those gaps are reported plainly alongside opt-in `--compression-level 1` (BAM) / `3` (BCF) guidance ([ADR-0029](decisions/0029-bgzf-default-compression-level-policy.md)).

### Goal 1 — Evidence-Grade Performance at Real Scale

**Milestone:** [Goal 1: Evidence-grade performance at real scale](https://github.com/gmAnthony/Moonwater/milestone/1) — **Exit criteria met**

**User outcome:** Researchers, clinical engineers, and LMIC labs can see, for every `1.0.0` tool, how Moonwater compares with its incumbent reference on realistic file sizes, on one and many cores, including where Moonwater is slower.

**Completed evidence:**

- Large-input (`>= 100 MiB`) benchmarks at `--threads 1` and `--threads auto` against live `samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, `seqkit v2.3.0`, `bgzip 1.19`, and `gzip 1.12` with peak RSS and full provenance ([`benchmarks/results/v1.7.0-large.md`](../benchmarks/results/v1.7.0-large.md)), plus the BYO multi-GB benchmarker (`benchmarks/run_byo_large_bench.py`).
- Per-stage 1T timing breakdown (`bgzf_inflate`, `crc32`, `record_parse_validate`, `tool_logic`, `bgzf_deflate`, `sha256`, `file I/O`) in [`benchmarks/results/v1.7.0-per-stage-breakdown.md`](../benchmarks/results/v1.7.0-per-stage-breakdown.md), BAM thread scaling ([`v1.7.0-bam-threads-scaling-137.md`](../benchmarks/results/v1.7.0-bam-threads-scaling-137.md)), and pre-approved host profiling rules ([ADR-0028](decisions/0028-host-profiling-and-non-core-dependencies.md)).

### Goal 2 — Specialization-Driven Speed Within the Constitution

**Milestone:** [Goal 2: Specialization-driven speed within the Constitution](https://github.com/gmAnthony/Moonwater/milestone/2) — **Exit criteria met**

**User outcome:** Because each microtool serves a single, known use case, it can skip work a general-purpose library must do. Users get faster pre-flight QC on modest laptops, 1-vCPU CI runners, and in the browser, with the same bytes out and the same receipts.

**Completed work (zero new external crates, zero `unsafe {}` in scientific core, bit-identical outputs & receipts):**

- **SWAR/SIMD-friendly text scanning & zero-copy parsing:** Safe 64-byte/SWAR newline and delimiter scanning across `vcfio` (+16–20%), `seqio` / `seq-stats` / `seq-qual` / `seq-filter` (`2.8×–5.0×` native, `2.5×` WASM), `bedio`, and `gffio`.
- **Byte-identical BCF codec speedups & BGZF policy:** `2.44×` faster `vcf-to-bcf` non-DEFLATE codec (`-32%` 1T core), `1.58×` faster byte-identical `bcf-to-vcf` 1T formatting (now beating `bcftools view -O v` at both 1T and 4T), and [ADR-0029](decisions/0029-bgzf-default-compression-level-policy.md) keeping `1.0.0` default BGZF level `6` frozen while documenting fast opt-in `--compression-level 1` (BAM) / `3` (BCF).
- **WASM `opt-level = 3` & standalone WASM SHA-256:** Switched catalog and compiled WASM builds to `opt-level = 3` (`1.18×–1.79×` faster, smaller raw `.wasm` total) and shipped the embedded `2.82 KiB` zero-import `moonwater-sha256-wasm` helper ([ADR-0030](decisions/0030-standalone-wasm-sha256-helper.md)) accelerating `IncrementalSha256` in `@moonwater/wasm` and `moonwater.dev`.
- **Evidence-based drops:** Dropped browser `DecompressionStream` for BGZF (#143) and Tier 2 deferred BAM verification ([ADR-0027](decisions/0027-lazy-bam-record-view-spike.md)).

### Goal 3 — Fused Multi-Tool Execution

**Milestone:** [Goal 3: Fused multi-tool execution](https://github.com/gmAnthony/Moonwater/milestone/3) — **Exit criteria met**

**User outcome:** A multi-metric QC workflow that would otherwise re-inflate and re-parse the same BAM/VCF in every `samtools` + `bedtools` + `bcftools` step runs as one compiled Moonwater recipe that decodes each block once, under a single provenance receipt.

**Completed work ([ADR-0025](decisions/0025-phase-e-bioinformatics-fusion-compiler.md)):**

- Phase E.1–E.4 default-on fusion (`moonwater compile-recipe`, `--no-fuse` opt-out) fuses `BamFanout`, `SeqFilterFanout`, and `VcfPipeline` across native, `wasm32-wasip1`, and browser streaming `CompiledRecipeStream` (`moonwater-stream-v1`).
- Large-scale (`>= 100 MB`) benchmarks ([`benchmarks/results/v1.7.0-phase-e-large-fusion.md`](../benchmarks/results/v1.7.0-phase-e-large-fusion.md)) beat equivalent `samtools` + `bedtools` + `bcftools` pipelines by `2.45×–14.89×` wall-clock with bit-identical outputs and ADR-0008 receipts.

### Goal 4 — Full-Catalog Verification and Continuous Evidence

**Milestone:** [Goal 4: Full-catalog 1.0.0 verification & continuous evidence](https://github.com/gmAnthony/Moonwater/milestone/4) — **Exit criteria met (`v1.8.0`)**

**User outcome:** Every shipped baseline microtool—including the ADR-0026 variadic ONT BAM tools—carries `1.0.0` contract stability backed by independent oracles, scheduled live-incumbent differential/fuzz runs, real-browser benchmarks, and contract-safe speedups.

**Completed evidence:**

- `moonwater.bam-cat`, `moonwater.bam-index`, and `recipes/bam-cat-and-index.json` graduated to **`1.0.0` (`44/44` baseline tools and `17/17` recipes `released`)** under [ADR-0035](decisions/0035-v1-8-0-bam-cat-and-bam-index-1-0-0-graduation.md).
- Live differential characterization (`run_differential.py --require-all-refs`), multi-seed differential fuzzing (`fuzz_differential.py`), the Ugly-Data Gauntlet, and all auto-discovered `validation/*/verify_reference.py` oracles run continuously on scheduled CI (`.github/workflows/differential-verification.yml`).
- Systematic equivariance & invariance checks (BGZF compression-level invariance, read-name/read-order permutation invariance, reverse-complement symmetry) and automated real-browser Playwright Web Worker & OPFS benchmarks are published alongside native and `wasm32-wasip1` results.

### Goal 5 — Long-Read and Oncology Pipeline Plumbing Completeness

**Milestone:** [Goal 5: Long-read & oncology pipeline plumbing completeness](https://github.com/gmAnthony/Moonwater/milestone/5) — **Exit criteria met (`v1.8.0`)**

**User outcome:** Clinical, translational, and LMIC teams running long-read adaptive-sampling, liquid-biopsy (cfDNA), and somatic/germline workflows no longer fall back into multi-container `samtools`/`bcftools`/`bedtools`/`htslib` glue layers between upstream basecalling/alignment and downstream Tier C variant callers.

**Phased delivery waves (all Tier A closed-form contracts, `#![forbid(unsafe_code)]`, zero new external crates, zero WASM host imports):**

- **Wave A (Indexing & Interval/VCF Glue — Shipped under [ADR-0033](decisions/0033-goal-5-wave-a-indexing-and-interval-vcf-glue.md)):**
  - `moonwater.bed-subtract@0.1.0`, `moonwater.fasta-index@0.1.0`, `moonwater.tabix-index@0.1.0`, `moonwater.vcf-concat@0.1.0`, and `moonwater.vcf-query@0.1.0`.
- **Wave B (Real-Time Long-Read & Phasing QC Glue — Shipped under [ADR-0036](decisions/0036-goal-5-wave-b-longread-and-phasing-qc.md)):**
  - `moonwater.bam-time-slice@0.1.0`, `moonwater.bam-longread-qc@0.1.0`, and `moonwater.vcf-phase-stats@0.1.0`.
- **Wave C (External-Spill Alignment Glue — Shipped under [ADR-0038](decisions/0038-goal-5-wave-c-bam-merge-and-bounded-spill-bam-sort.md)):**
  - `moonwater.bam-merge@0.1.0` (k-way merge of coordinate/queryname-sorted BAMs with multi-pass contiguous-group fan-in invariance) and bounded-spill `moonwater.bam-sort@0.1.0` (native RAII `FsSpillStore` + zero-host-import browser OPFS spill-sort / demand-paged merge driver in `@moonwater/wasm`), removing the final `samtools` seam after read alignment ([ADR-0026](decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md) §3).
- **Workflow Integration (Shipped):** Audited drop-in Nextflow (`nf-core` DSL2), Snakemake 8+, and WDL 1.0 modules under [`examples/workflows/`](../examples/workflows/README.md) demonstrating how Moonwater replaces multi-tool container glue steps while bracketing external Tier C basecallers, aligners, and empirical callers (`Dorado`/`minimap2`/`DeepVariant`/`Mutect2`) under ADR-0008 provenance receipts.

### Goal 6 — Zero-Upload Edge Oncology Workbench and Additive BYOW Inference

**Milestone:** [Goal 6: Zero-upload edge oncology workbench & additive BYOW inference](https://github.com/gmAnthony/Moonwater/milestone/6) — **Exit criteria met (`v1.8.0`; strictly `scientificValidation: "not-provided"`, zero clinical weights shipped)**

**User outcome:** Researchers and clinical-research labs can run end-to-end local methylation projection, shallow-WGS/cfDNA read-count binning, and multi-model bring-your-own-weights (BYOW) inference completely offline in a browser or single static binary with full cryptographic provenance and abstention gates.

**Shipped in Phases 6.1–6.2 ([ADR-0037](decisions/0037-goal-6-edge-oncology-workbench-and-additive-byow.md), [ADR-0039](decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md)):**

- **Deterministic Methylation Projection & Additive BYOW Inference:** Shipped `moonwater.mod-pileup-to-features@0.1.0` (exact `u64`/`u128` coverage-weighted CpG/probe feature projection with explicit missing-site masks) paired with `moonwater.linear-infer@0.1.0` (masked linear/logistic/softmax and Lawson–Hanson active-set NNLS deconvolution + [`examples/byow-linear-export/`](../examples/byow-linear-export/README.md)) and `moonwater.tree-infer@0.1.0` (zero-dependency frozen axis-aligned GBDT / random-forest evaluator supporting `.safetensors` + canonical JSON, `le`/`lt`/`per_node` splits, `default_left` missing routing, scalar/vector leaves, all 5 non-error abstention gates, and [`examples/byow-tree-export/`](../examples/byow-tree-export/README.md)) alongside `moonwater.mlp-infer@1.0.0` (zero clinical weights shipped).
- **Shallow-WGS & cfDNA Pre-Flight Pack & Curated Recipes:** Shipped `moonwater.bam-bin-counts@0.1.0` (closed-form fixed-window read counts, proper-pair fragment midpoint binning, and cfDNA short/long fragment summaries), OPFS crash-resumable live-progress and abstention-gate workbench views on [moonwater.dev](https://moonwater.dev), and two curated `0.1.0` experimental recipes ([`recipes/longread-oncology-methylation-byow.json`](../recipes/longread-oncology-methylation-byow.json) and [`recipes/shallow-wgs-cfdna-preflight.json`](../recipes/shallow-wgs-cfdna-preflight.json)).
- **Null-Control Gauntlet, Constant-Sensitivity Ledger, Differential Fuzzing & Benchmarks:** Shipped the 5-case Biological Null-Control Gauntlet (`validation/null-controls/run_null_controls.py`), automated 10-parameter `0.5× / 2.0×` [Constant-Sensitivity Ledger](constant-sensitivity-ledger.md), randomized differential fuzzing (`validation/differential/fuzz_differential.py`), and `standard`-preset native + WASM benchmarks ([`benchmarks/results/v1.8.0-goal5-goal6-experimental-standard.md`](../benchmarks/results/v1.8.0-goal5-goal6-experimental-standard.md)).
- **Extended Phase E Single-Pass Fusion:** Extended `moonwater compile-recipe` `BamFanoutKernel` to fuse `bam-mod-pileup`, `bam-longread-qc`, and `bam-bin-counts` into one single-pass BGZF BAM decode loop across native CLI and browser streaming WASM under one ADR-0008 receipt.

---

## Explicit Non-Goals

Saying **no** clearly is how Moonwater stays inspectable, trustworthy, and useful. We distinguish permanent constitutional boundaries from session ideas that are deliberately parked so they do not distract from the active goals.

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
| **General ML Framework / Additional Model Runners (ONNX, CNNs, Training)** | **Deferred ([Constitution Article 7](../CONSTITUTION.md#article-7-scientific-configuration-and-models))** | Moonwater is not a universal ML framework. `moonwater.mlp-infer@1.0.0`, `moonwater.linear-infer@0.1.0`, and `moonwater.tree-infer@0.1.0` cover narrow, audited frozen tabular inference (zero clinical weights shipped), and custom zero-import models can plug into the Visual Composer via BYO-WASM ([ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md)). |
| **Hosted Cloud Recipe Build Service** | **Deferred ([Constitution Article 13](../CONSTITUTION.md#article-13-compiled-recipes-and-the-evidence-catalog))** | Local compilation (`moonwater vendor` and `moonwater compile-recipe` under [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)) provides zero server attack surface, zero metadata disclosure, and offline reproducibility. |
| **Publishing 80+ Internal Workspace Crates to `crates.io`** | **Deferred ([ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md))** | Avoids squatting dozens of micro-crate names while preserving `shadcn/ui`-style single-command source vendoring (`moonwater vendor`) and pinned Git dependencies. Selected shared format crates (`seqio`, `bedio`, `vcfio`, `gffio`) may be evaluated later on external Rust demand. |
| **SIMD `zlib-rs` / `libdeflate` Compression Backends** | **Parked ([Constitution Articles 10 & 11](../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions))** | Both require `unsafe` SIMD intrinsics or a C toolchain, which complicates static musl wheels and `wasm32-wasip1`, and compressors differ in output bytes. Revisit only if Goal 1 profiling shows inflate dominates **and** a maintainer records an Article 10 decision. |
| **Index-Free Partial-Header BGZF Block Skipping** | **Parked (correctness risk)** | BAM is sorted by alignment start, not end, so long reads in a skipped block can overlap a target, and skipped blocks never get CRC32 checks. Indexed slicing (`.bai`/`.csi`) already covers targeted access. |
| **Block-Merkle / BLAKE3 Receipts** | **Parked ([ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) compatibility)** | Breaks `sha256sum` / `shasum -a 256` verification for auditors and creates `1.0.0` SemVer churn. If users ask for it, it can only arrive as an additive receipt mode alongside SHA-256. |
| **Speculative Parallel Plain `.gz` Decoding (`rapidgzip`-style)** | **Research only** | High potential payoff on plain `.fastq.gz`, but it effectively requires an in-house DEFLATE decoder: specialized, high-risk machinery. Not committed to any goal. |

---

## Shipped History (`v0.1.0` – `v1.8.0`)

Detailed per-release notes live in [CHANGELOG.md](../CHANGELOG.md); governing decisions live in the [Architecture Decision Records](decisions/). The current tool and recipe inventory is published live on [moonwater.dev](https://moonwater.dev).

| Release | Milestone Summary | Governing ADRs | Status |
| --- | --- | --- | --- |
| `v0.1.0` – `v0.2.0` | Core license, `seqio`/`bedio`/`vcfio`, browser WASM workbench, opt-in gzip boundary, bounded pipes, `--threads`, `moonwater-abi-v2`, SHA-256 receipts, fan-out recipes | [ADR-0001](decisions/0001-licensing-source-model-and-first-tool.md) – [ADR-0009](decisions/0009-single-pass-fanout-recipes.md) | **Shipped** |
| `v0.3.0` – `v0.4.0` | Error Contract v2, `moonwater.redact`, PyPI/Homebrew/LMIC bundles, `seq-trim`/`bed-complement`/`bed-slop`, `vcf-normalize`/`vcf-concordance`, multi-port DAGs, `gffio`, Lean 4 pilot (20 proofs) | [ADR-0010](decisions/0010-error-contract-v2.md), [ADR-0011](decisions/0011-multi-port-recipes-and-dag-execution.md) | **Shipped** |
| `v0.5.0` – `v0.7.0` | Public real-data differential corpus, Visual Recipe Composer, `bgzf-compress` & `moonwater-bamio` (`bam-stats`/`bam-mod-pileup`/`bam-depth`/`bam-allele-counts`), `bed-map`/`bed-sample`/`bed-windows`/`bed-nuc`/`chrom-rename` (32 tools, 12 recipes) | [ADR-0012](decisions/0012-optional-format-adapters-evaluation.md) | **Shipped** |
| `v0.8.0` – `v0.9.0` | `moonwater-stream-v1` `O(1)`-RAM browser `File.slice()` streaming, `@moonwater/wasm` SDK, fail-closed BYO-WASM composer steps, Tier B `moonwater.mlp-infer@0.1.0` | [ADR-0013](decisions/0013-streaming-wasm-abi-and-environment-aware-execution.md), [ADR-0014](decisions/0014-embeddable-wasm-sdk-byo-wasm-and-frozen-model-inference.md) | **Shipped** |
| `v1.0.0` – `v1.1.0` | Frozen `1.0.0` contracts across 32 Tier A tools & 12 recipes, adversarial parser fuzzing, Tier 2b IQ/OQ harness, npm OIDC publishing, `WavePlan` placement-aware streaming & flow simulator | [ADR-0015](decisions/0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0016](decisions/0016-placement-aware-recipe-execution-and-dataflow-profiles.md) | **Shipped** |
| `v1.2.0` | Signed OCI images & Nextflow/Snakemake/WDL modules, 28-case Ugly-Data Gauntlet, per-port `.gz` lockstep streaming, BGZF BAM writer (`bam-redact`, `bam-filter`), parallel BGZF, `.fai`/`.bai`/`.tbi`/`.csi` indexing, Oncology Track (`mod-pileup-merge`, `bam-chimeric`, FFPE/drop-out/somatic VAF, `allele-concordance`) | [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) | **Shipped** |
| `v1.3.0` | 40 Lean 4 proofs, workbench index slicing UI & oncology portal, `bed-liftover`, `seq-trim` UMI & `bam-umi-stats`, SV/BND intervals, pure-Rust BCF2 (`bcf-to-vcf`/`vcf-to-bcf`), and LMIC memory/OPFS hardening + `.fai` GRCh38 WASM runners (42 tools / 32 streaming WASMs) → **new-tool freeze** | [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0020](decisions/0020-streaming-memory-hardening-and-opfs-sinks.md) | **Shipped** |
| `v1.4.0` | Self-contained 4-target `pip` wheels, Windows `x86_64` & Linux `arm64` releases/bundles, `install.sh`/`install.ps1`, multi-arch Homebrew tap sync, `moonwater doctor` & explicit shortcuts, browser streaming disk sinks, live CLI snippets, printable QC summary cards | [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md) | **Shipped** |
| `v1.5.0` | Six-gate Tier A `0.1.0 → 1.0.0` graduation (9 tools + `bcfio` + 2 recipes → 41/42 tools & 14/16 recipes at `1.0.0`), `nf-core`/Snakemake/WDL Pre-Flight QC subworkflows & AMP/CAP/ISO 20397-2 IQ/OQ templates, PyPI **`5 - Production/Stable`** | [ADR-0021](decisions/0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md), [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md) | **Shipped (`v1.6.0`)** |
| `v1.6.0` | Consolidated release: `moonwater compile-recipe` (Art. 13 Phase D + `ExtFanoutGroup` fan-out streaming + Visual Composer export), offline `moonwater mcp` stdio server, 12-task deterministic MCP protocol/policy benchmark, `wasm32-wasip1` WASI hub parity test, and release workflow smoke checks | [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md), [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md) | **Shipped** |
| `v1.7.0` | Consolidated release: baseline **`1.0.0` freeze** (42 tools & 16 recipes `released`) + `bam-cat`/`bam-index`/`bam-cat-and-index@0.1.0` (`44` tools, `17` recipes, `34` streaming WASMs), default-on Phase E recipe fusion, compiled browser WASM, OPFS `StageCut` + disk-sink Recipe Runner, embedded `2.82 KiB` WASM SHA-256, Constitution `v0.9`, `action.yml`, `examples/mcp/`, `examples/byow-mlp-export/`, Goal 1 `>= 100 MiB` benchmarks, and byte-identical parser/BCF/`bed-map`/`mlp-infer` speedups | [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md) – [ADR-0030](decisions/0030-standalone-wasm-sha256-helper.md) | **Shipped** |
| `v1.8.0` | Goals 4–6 complete: `bam-cat`/`bam-index`/`bam-cat-and-index` graduated to `1.0.0` (`44` released + `14` experimental = **`58` tools**, **`19` recipes**, **`48` streaming WASMs**), shared `moonwater-bgzf`, Goal 5 Waves A–C (`bed-subtract`, `fasta-index`, `tabix-index`, `vcf-concat`, `vcf-query`, `bam-time-slice`, `bam-longread-qc`, `vcf-phase-stats`, `bam-merge`, bounded-spill `bam-sort` + browser OPFS spill driver), Goal 6 Phases 6.1–6.2 (`mod-pileup-to-features`, `bam-bin-counts`, `linear-infer`, `tree-infer` + BYOW exporters), 5-case Null-Control Gauntlet & 10-parameter Constant-Sensitivity Ledger, Nextflow/Snakemake/WDL Goal 5/6 modules, and **123 Lean 4 proofs** (`58/58` tools) | [ADR-0031](decisions/0031-shared-bgzf-primitive-crate.md) – [ADR-0039](decisions/0039-goal-6-phase-6-2-frozen-tree-inference.md) | **Shipped** |

---

## Constitutional Guardrails

Every roadmap horizon remains strictly bound by [CONSTITUTION.md](../CONSTITUTION.md):

- **Zero external dependencies by default** in shipped scientific-core crates (Article 10), enforced on every PR by `scripts/ci/check-deps.py`.
- **`#![forbid(unsafe_code)]`** across all scientific-core crates and CLI modules (Article 11).
- **Evidence before claims** (Article 2): benchmarks, differential characterization, formal proofs, and structural DAG checks never imply clinical or biological validation (`scientificValidation: "not-provided"`).
- **Private & deterministic by construction** (Articles 3 & 4): zero network access during execution, zero WASM host imports, PHI-safe error messages, and zero ambient environment variables, timestamps, or thread counts altering scientific outputs.

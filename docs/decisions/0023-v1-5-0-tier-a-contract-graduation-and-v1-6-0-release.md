# ADR-0023: `v1.5.0` Tier A `0.1.0 → 1.0.0` Contract Graduation and Consolidated `v1.6.0` Release

- **Date:** 2026-12-20
- **Status:** Accepted (explicit human maintainer sign-off under Constitution Article 12 for Gate 6 graduation)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/{allele-concordance,bam-chimeric,bam-filter,bam-redact,bam-umi-stats,bcf-to-vcf,bed-liftover,mod-pileup-merge,vcf-to-bcf}{,-wasm}/`, `crates/bcfio/`, `recipes/{rna-chimeric-fusion-candidates,somatic-panel-tumor-normal-qc,nanopore-intraoperative-methylation-step}.json`, `crates/cli/`, `python/`, `web/`, `docs/{decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release,v150-graduation-readiness,roadmap,for-agents,distribution,ecosystem-comparison}.md`, `CHANGELOG.md`, `CONSTITUTION.md`, `README.md`, `skills/moonwater/SKILL.md`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 7 (Scientific Configuration and Models), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), 12 (Versioning & Human Authority), and 13 (Compiled Recipes and the Evidence Catalog)

## 1. Context

Following the `v1.0.0` contract freeze of the initial 32 Tier A microtools and 12 curated recipes ([ADR-0015](0015-v1-0-0-contract-freeze-and-ecosystem-publication.md)), Project Moonwater delivered:

- Alignment transformations, oncology pre-flight primitives, and clinical/cohort plumbing ([ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), [ADR-0018](0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md), [ADR-0019](0019-clinical-and-cohort-plumbing-primitives.md)), bringing the workspace to **42 microtools across 9 domains**, **32 zero-host-import `moonwater-stream-v1` WASM modules**, **16 curated recipes**, and **40 Lean 4 specification theorems**;
- LMIC browser/RAM memory hardening and opt-in OPFS `StageCut` checkpointing ([ADR-0020](0020-streaming-memory-hardening-and-opfs-sinks.md));
- Zero-friction 4-target distribution, static zero-glibc musl Linux `pip` wheels, CLI ergonomics, browser streaming disk sinks, Pre-Flight QC workflow subworkflows, and AMP/CAP/ISO 20397-2 IQ/OQ/PQ traceability templates ([ADR-0021](0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md));
- Local recipe compilation (`moonwater compile-recipe`, Article 13 Phase D), the zero-dependency offline MCP stdio server (`moonwater mcp`), and the 12-task deterministic stdlib Python MCP protocol & policy benchmark ([ADR-0022](0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)).

With the post-`v1.3.0` new-tool freeze active and the six-gate `v1.5.0` graduation framework in place ([docs/v150-graduation-readiness.md](../v150-graduation-readiness.md)), this ADR records:

1. Explicit human maintainer Gate 6 approval promoting **9 Tier A microtools** (plus internal `crates/bcfio` and matching `*-wasm` crates) and **2 Tier A curated recipes** from `0.1.0` (`experimental`) to **`1.0.0` (`released`)** under Constitution Article 12 SemVer guarantees.
2. Retention of Tier B `moonwater.mlp-infer@0.1.0` and its 2 Nanopore MLP recipes at `0.1.0` (`experimental`).
3. Consolidation into the **`v1.6.0`** release alongside PyPI `Development Status :: 5 - Production/Stable`, Visual Composer `compile-recipe` export, `ExtFanoutGroup` compiled external-input fan-out streaming, and `wasm32-wasip1` WASI hub parity testing.

## 2. Decisions

### 2.1 Graduated to `1.0.0` (`maturity: "released"`)

The following **9 Tier A microtools** (along with their `*-wasm` crates, provenance headers, manifests, CLI registry/vendor tables, and internal shared codec crate `crates/bcfio` `1.0.0`) are promoted from `0.1.0` (`experimental`) to **`1.0.0` (`released`)**:

| Microtool ID | Domain | Previous ADR | External Crate Policy | New Version & Maturity |
| --- | --- | --- | --- | --- |
| `moonwater.allele-concordance` | `variants` | [ADR-0018](0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) | 0 external deps | `1.0.0` (`released`) |
| `moonwater.bam-chimeric` | `alignments` | [ADR-0018](0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) | Reuses ADR-0004 `flate2` via `moonwater-bamio` | `1.0.0` (`released`) |
| `moonwater.bam-filter` | `alignments` | [ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) | Reuses ADR-0004 `flate2` via `moonwater-bamio` | `1.0.0` (`released`) |
| `moonwater.bam-redact` | `privacy` | [ADR-0017](0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) | Reuses ADR-0004 `flate2` via `moonwater-bamio` | `1.0.0` (`released`) |
| `moonwater.bam-umi-stats` | `alignments` | [ADR-0019](0019-clinical-and-cohort-plumbing-primitives.md) | Reuses ADR-0004 `flate2` via `moonwater-bamio` | `1.0.0` (`released`) |
| `moonwater.bcf-to-vcf` | `variants` | [ADR-0019](0019-clinical-and-cohort-plumbing-primitives.md) | Reuses ADR-0004 `flate2` via `moonwater-bcfio` (`1.0.0`) | `1.0.0` (`released`) |
| `moonwater.bed-liftover` | `intervals` | [ADR-0019](0019-clinical-and-cohort-plumbing-primitives.md) | 0 external deps | `1.0.0` (`released`) |
| `moonwater.mod-pileup-merge` | `alignments` | [ADR-0018](0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md) | 0 external deps | `1.0.0` (`released`) |
| `moonwater.vcf-to-bcf` | `variants` | [ADR-0019](0019-clinical-and-cohort-plumbing-primitives.md) | Reuses ADR-0004 `flate2` via `moonwater-bcfio` (`1.0.0`) | `1.0.0` (`released`) |

The following **2 Tier A curated recipes** are promoted from `0.1.0` (`experimental`) to **`1.0.0` (`released`)** with their step pins updated to `1.0.0`:

| Recipe ID | Manifest | Updated Component Pin(s) | New Version & Maturity |
| --- | --- | --- | --- |
| `moonwater.rna-chimeric-fusion-candidates` | `recipes/rna-chimeric-fusion-candidates.json` | `moonwater.bam-chimeric@1.0.0` | `1.0.0` (`released`) |
| `moonwater.somatic-panel-tumor-normal-qc` | `recipes/somatic-panel-tumor-normal-qc.json` | `moonwater.allele-concordance@1.0.0` | `1.0.0` (`released`) |

Combined with the 32 Tier A microtools and 12 curated recipes already frozen under [ADR-0015](0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), **41 of 42 microtools** and **14 of 16 curated recipes** are now frozen at **`1.0.0` (`released`)**. Breaking changes to any `1.0.0` scientific contract, config schema, output schema, or error contract now require a major version bump (`2.0.0`) and a recorded ADR under Constitution Article 12.

### 2.2 Retained at `0.1.0` (`maturity: "experimental"`)

The following Tier B microtool and its 2 dependent Nanopore MLP recipes remain at **`0.1.0` (`maturity: "experimental"`)**:

- `moonwater.mlp-infer@0.1.0` (`crates/mlp-infer`, `crates/mlp-infer-wasm`)
- `moonwater.nanopore-intraoperative-methylation-step@0.1.0` (`recipes/nanopore-intraoperative-methylation-step.json`) — its `merge_pileup` step pin advances from `moonwater.mod-pileup-merge@0.1.0` to **`moonwater.mod-pileup-merge@1.0.0`** while the recipe itself stays `0.1.0` (`experimental`) because it depends on `moonwater.mlp-infer@0.1.0`.
- `moonwater.nanopore-methylation-to-mlp-infer@0.1.0` (`recipes/nanopore-methylation-to-mlp-infer.json`)

**Rationale:** `moonwater.mlp-infer` currently covers a single-architecture 2-layer MLP `safetensors` inference profile with zero clinical weights shipped. Keeping `mlp-infer` and its two recipes at `0.1.0` (`experimental`) preserves room for broader clinical methylation classifier schema and calibration/abstention burn-in before freezing its contract at `1.0.0`.

### 2.3 Six-Gate Graduation Evidence Summary (Gates 1–6)

Graduation evidence across Gates 1–6 is tracked reproducibly via `validation/differential/run_v150_graduation_audit.py` and recorded in [docs/v150-graduation-readiness.md](../v150-graduation-readiness.md) and the release PR evidence report:

| Gate | Requirement | Summary & Evidence Source |
| --- | --- | --- |
| **1. Contract & Tie-Break Completeness** | Versioned `specs/tools/<tool>-v1.md` with complexity, error contract, and zero `TBD`s | The 3 specification-section gaps previously flagged (`allele-concordance` complexity, `bam-umi-stats` complexity & error contract, `vcf-to-bcf` error contract) are being closed alongside this release; exact Gate 1 status is recorded in `docs/v150-graduation-readiness.md`. |
| **2. Cross-Target & Streaming Parity** | Bit-for-bit or declared-profile parity across native CLI, `wasm32-wasip1`, `moonwater-stream-v1` chunk splits, and `1T == NT` | Previously passed 10/10 experimental tools across native, zero-import WASM, `1, 13, 4096` B streaming chunks, and `1T == 4T` where parallelized; re-verified after the `1.0.0` version bump in the PR evidence report. |
| **3. Adversarial & PHI-Safe Robustness** | Zero panics under malformed/truncated fuzzing; zero raw-token PHI leaks in Error Contract v2 | Rust `SplitMix64` adversarial fuzzing (`crates/cli/tests/adversarial_v150_experimental.rs`) and 11/11 PHI-baited cases passed after removing raw header `ID` and VCF `POS` token interpolation in `moonwater-bcfio` and `moonwater-vcf-to-bcf`. |
| **4. Incumbent Differential or Independent Oracle** | Reference verification against established binaries and/or independent stdlib Python oracles | External reference binaries installed on the verification host: **`samtools 1.19.2`** (`htslib 1.19`), **`bcftools 1.19`** (`htslib 1.19`), **`bedtools v2.31.1`**, **`seqkit v2.3.0`**, and **`tabix (htslib) 1.19`**. UCSC `liftOver` is not installed on this host, so `bed-liftover` relies on its independent pure-Python stdlib oracle (`validation/bed-liftover/verify_reference.py`) unless `liftOver` is supplied separately. Exact per-tool pass/skip counts are recorded in `docs/v150-graduation-readiness.md` and the PR evidence report. |
| **5. Real-World / Cohort Burn-In** | Self-contained cohort/oncology scenarios and live differential characterization where binaries exist | 9/9 Part A synthetic oncology/alignment scenarios previously passed (`PASS_SYNTHETIC_ONLY`), and live differential verification is executed against the installed reference binaries listed under Gate 4. Multi-GB public dataset downloads remain host-dependent checks; exact pass/skip counts are recorded in `docs/v150-graduation-readiness.md` and the PR evidence report. |
| **6. Maintainer Graduation ADR** | Explicit human approval under Constitution Article 12 | **Approved in this ADR (2026-12-20)** for the 9 Tier A tools and 2 Tier A recipes (`scientificValidation` stays `"not-provided"`). |

### 2.4 Consolidated `v1.6.0` Release Rationale

Rather than issuing fragmented tags across tightly coupled milestones, **`v1.6.0`** consolidates:

- **LMIC memory hardening & OPFS sinks ([ADR-0020](0020-streaming-memory-hardening-and-opfs-sinks.md)):** exact hybrid length histogram in `seq-stats`, opt-in `assumeSorted` merge-join and `moonwater-stream-v1` in `vcf-concordance`, `.fai`-sliced GRCh38 WASM execution for `vcf-normalize`/`bed-nuc` (32 streaming WASMs total), and `@moonwater/wasm` streaming output sinks + opt-in OPFS `StageCut` checkpoints.
- **`v1.4.0` distribution/UX & `v1.5.0` workflow/IQ-OQ packs ([ADR-0021](0021-v1-4-0-zero-friction-install-cli-ergonomics-and-workbench-ux.md)):** 4-target release matrix, static zero-glibc musl Linux `pip` wheels, `install.sh`/`install.ps1`, multi-arch Homebrew tap sync, `moonwater doctor`, `--version`, `--echo-config`, 6 explicit shortcuts, browser streaming disk sinks, live CLI snippets, printable contract-only QC cards, Nextflow/Snakemake/WDL Pre-Flight QC subworkflows, and the 42-tool / 16-recipe AMP/CAP/ISO 20397-2 IQ/OQ/PQ traceability matrix.
- **`v1.6+` local compiled recipes & offline MCP server ([ADR-0022](0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)):** `moonwater compile-recipe` (Constitution Article 13 Phase D), zero-dependency offline `moonwater mcp` stdio server (10 tools, 4 resources), and the 12-task deterministic stdlib Python MCP protocol & policy benchmark (`benchmarks/agent_eval/run_agent_benchmark.py`).
- **`v1.5.0` Tier A graduation & `v1.6.0` polish (this ADR):**
  - Promotion of 9 Tier A tools (`+ bcfio`) and 2 Tier A recipes to `1.0.0` (`released`) — **41/42 tools** and **14/16 recipes** frozen at `1.0.0`;
  - PyPI Trove classifier promotion from `Development Status :: 4 - Beta` to **`Development Status :: 5 - Production/Stable`**;
  - Visual Recipe Composer **`compile-recipe` export**;
  - **`ExtFanoutGroup` compiled external-input fan-out streaming** in generated compiled recipes;
  - **`wasm32-wasip1` WASI hub parity testing** and release workflow smoke checks.

### 2.5 Explicit Invariants

All constitutional invariants remain unchanged:

- **0 new external dependencies:** `Cargo.lock` adds zero crates (only the 6 pre-approved pure-Rust crates isolated to ADR-0004/ADR-0012/ADR-0019 compression, BAM, and BCF2 adapters); core parsers, `python/moonwater`, and `@moonwater/wasm` remain zero-dependency.
- **42 microtools (new-tool freeze active):** Zero new tools or domains added.
- **`#![forbid(unsafe_code)]`:** Enforced across all scientific-core crates and `moonwater-cli`.
- **0 WASM host imports:** All **32** `moonwater-stream-v1` (and 42 total) WebAssembly modules remain strictly import-free.
- **0 network capability:** No sockets, telemetry, update checks, or implicit downloads inside core execution, `compile-recipe`, or `moonwater mcp`.
- **40 Lean 4 (`v4.36.0`) theorems:** Zero `sorry`, zero custom axioms (Tier 2a specification proofs only).
- **`scientificValidation: "not-provided"`:** Preserved across every microtool, recipe, compiled artifact, catalog record, and IQ/OQ report.

## 3. Consequences & Honest Limits

- **Expanded `1.0.0` SemVer stability surface:** Researchers, clinical engineers, workflow authors, and AI agents can now pin **41 of 42 microtools** and **14 of 16 curated recipes** at `1.0.0` with strict Constitution Article 12 compatibility guarantees.
- **Copy-paste provenance headers updated:** Graduated microtool source files and manifests carry `1.0.0` provenance headers; downstream copies modified outside Moonwater lose upstream conformance evidence until re-validated.
- **Honest external-oracle boundary:** Differential verification on the release host runs against `samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, `seqkit v2.3.0`, and `tabix (htslib) 1.19`. Because UCSC `liftOver` is not installed on this host, `bed-liftover` is not claimed to have live `liftOver` binary parity in this release run—only independent pure-Python oracle parity unless `liftOver` is run separately.
- **No clinical or biological validation claim:** Graduating a contract to `1.0.0` freezes software semantics and schema stability; it does **not** constitute biological accuracy or clinical/assay Performance Qualification (PQ).

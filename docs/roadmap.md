# Project Moonwater Roadmap

> **Status note (Constitution Article 2):** This roadmap describes Project
> Moonwater's mission, scope boundaries, shipped `v0.1.0`/`v0.2.0` foundations,
> and upcoming priorities. Passing component conformance tests and recipe
> structural checks (`composition: "compatible"`) do **not** constitute
> biological or clinical validation (`scientificValidation: "not-provided"`).
> Every new tool or contract requires explicit maintainer approval before
> shipping.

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
   computational biology. Single-binary native tools, `O(1)`-memory streaming
   pipes, copy-pasteable zero-dependency Rust source (`shadcn/ui` style), and
   offline WebAssembly modules lower the barrier to reproducible analysis.

**Beyond legacy flag parity:** Moonwater does not merely clone decades-old CLI
conventions. Whenever a verifiable methodological or architectural improvement
exists—such as single-pass fan-out pipelines, self-certifying receipts,
explicit pre-flight concordance checks, or zero-upload client-side execution—we
leapfrog legacy workflows while keeping reference-compatible behaviors and
improved variants strictly explicit (Constitution Article 2).

---

## Scope, Verification Philosophy & Ecosystem Stewardship

### Moonwater's Role: Building Blocks, Not Lookalike Forks

Moonwater does **not** set out to write drive-by AI ports of empirically
calibrated aligners, variant callers, or UMI consensus engines (such as
`BWA-MEM`, `GATK HaplotypeCaller`, `Mutect2`, or `Picard MarkDuplicates`).
Moonwater builds the auditable, zero-dependency, copy-pasteable microtools,
contracts, and verification primitives that **others—including original domain
authors, clinical teams, LMIC labs, and AI agents—can inspect and compose to
build larger tools and trustworthy pipelines.**

### Testable Scope Criterion: Specification vs. Empirical Heuristics

We decide what belongs in Moonwater using two objective engineering criteria—not
lines of code or popularity:

1. **Closed-form specifiability:** Can we write a complete, unambiguous
   mathematical contract where two independent implementations *must* agree on
   every valid input? Format parsers, exact QC summaries, interval algebra,
   deterministic filters, concordance gates, bounded streaming backpressure,
   deterministic threading, SHA-256 receipts, and grammar-preserving
   anonymizers all meet this bar.
2. **Validation ownership:** Complex aligners and callers encode years of
   interacting empirical heuristics calibrated against real sequencing physics
   (soft-clipping vs. gap penalties, MAPQ calibration, active-region assembly,
   paralog handling such as `FLT3-ITD`, `SMN1`/`SMN2`, or `CYP2D6`). Crossing
   into empirical biological heuristics (`ReferenceCompatible` rather than
   `Exact`) requires real biological/clinical edge-case validation ownership
   or active collaboration with the domain authors—never a synthetic unit test
   suite alone.

### The Three-Tier Evidence Ladder

A green test suite is evidence; it is not absolution. Moonwater keeps three
distinct activities visibly separate across code, CLI output, and
[moonwater.dev](https://moonwater.dev):

| Tier | Question Answered | Where It Lives |
| --- | --- | --- |
| **1. Benchmarked** | How fast and how much memory on a specific workload and machine? | `benchmarks/run_benchmarks.py` & tool **Benchmarks** tab (same-machine provenance, median + IQR, warm-cache notes) |
| **2. Component-Verified** | Does the tool obey its explicit specification across versions, inputs, edge cases, thread counts, and native/WASM/WASI targets? | `validation/` oracles, property tests, `1T == NT` equivalence, and real-data differential characterization |
| **3. Clinically / Scientifically Validated** | Is the full assay and workflow fit for a specific biological or medical decision on real patient samples? | Owned by the laboratory or study; Moonwater marks components `scientificValidation: "not-provided"` unless explicit scoped clinical/scientific validation exists |

### Ecosystem Stewardship

Moonwater exists to complement—not fragment—the open-source bioinformatics
ecosystem. Established projects such as `htslib`/`bcftools`, `bedtools`,
`seqkit`, `noodles`, `rust-htslib`, and Fulcrum Genomics' `fgumi`, `bwa-mem3`,
and `Riker` carry years of deep domain maintenance. Where a workflow needs a
heavy domain engine, Moonwater's role is to provide clean pre-flight checks,
streaming plumbing, provenance receipts, and differential verification around
it—or to contribute improvements upstream—while clearly documenting both
agreements and deliberate divergences.

---

## Shipped Foundations (`v0.1.0` + `v0.2.0` Progress on `main`)

All items below are shipped on `main` with `#![forbid(unsafe_code)]` across all
scientific-core crates and zero external dependencies in the shipped scientific
core (only `flate2` + pure-Rust backend isolated to the ADR-0004 optional gzip
boundary adapter, enforced by `scripts/ci/check-deps.py`):

| Layer | Shipped Capability | Reference |
| --- | --- | --- |
| **Shared Format Crates** | `moonwater-seqio` (FASTA/FASTQ), `moonwater-bedio` (BED3+), `moonwater-vcfio` (VCF 4.x) — 0 external deps | `crates/{seqio,bedio,vcfio}` |
| **14 Microtools (4 Domains)** | Sequence (`seq-detect`, `seq-filter`, `seq-kmer`, `seq-qual`, `seq-revcomp`, `seq-stats`, `fastq-pair-check`), Intervals (`bed-merge`, `bed-stats`, `bed-intersect`), Variants (`vcf-filter`, `vcf-stats`, `vcf-bed-intersect`), Opt-in Compression (`gzip-decompress`) | `crates/*` |
| **6 Curated Recipes** | Linear (`filter-and-stats`, `filter-revcomp-stats`, `filter-and-kmer`, `bed-merge-and-stats`, `vcf-filter-and-stats`) and Single-Pass Fan-Out (`fastq-qc-bundle`) — all `scientificValidation: "not-provided"` | `recipes/*.json` |
| **Layer 1 Streaming & Fan-Out** | Concurrent linear bounded edge pipes (`1 MiB`/edge) and zero-copy `Arc` 1-to-N fan-out ("tee") trees with automatic backpressure and deterministic error precedence | [ADR-0005](decisions/0005-bounded-edge-pipes-and-backpressure.md), [ADR-0009](decisions/0009-single-pass-fanout-recipes.md) |
| **Layer 2 Deterministic Parallelism** | Explicit `--threads <N>` across 7 tools (`seq-kmer`, `seq-revcomp`, `seq-stats`, `seq-filter`, `seq-qual`, `vcf-filter`, `vcf-stats`) producing bit-for-bit identical output to `--threads 1` | [ADR-0006](decisions/0006-deterministic-intra-tool-parallelism.md) |
| **Opt-in Boundary Decompression** | Explicit `--decompress gzip` (RFC 1952 single/multi-member gzip & BGZF) with decompression-bomb `--max-output-bytes` guard | [ADR-0004](decisions/0004-gzip-decompression-adapter-dependency.md) |
| **Multi-Input Contracts & ABI v2** | Named `--input-port` CLI execution, multi-dep offline vendoring, and `moonwater-abi-v2` canonical multi-input WASM envelope (`bed-intersect`, `vcf-bed-intersect`, `fastq-pair-check`) | [ADR-0007](decisions/0007-multi-input-contracts-and-wasm-abi-v2.md) |
| **Self-Certifying Provenance Receipts** | Zero-dep FIPS 180-4 SHA-256 receipts (`--receipt`, `moonwater verify-receipt`) with byte-for-byte compatible **Download Receipt** and offline **Verify Receipt** in Chrome at `moonwater.dev` | [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) |
| **Adoption Interfaces** | Unified `moonwater` CLI, offline `moonwater vendor` / `moonwater copy`, typed zero-dep Python SDK (`python/moonwater`), and zero-upload catalog & WASM workbench (`moonwater.dev`) | `crates/cli`, `python/`, `web/` |

---

## Four Leapfrog Pillars & Next Priorities

### Pillar 1 — Single-Pass Fan-Out ("Tee") Recipes (`ADR-0009`) — **Shipped**
One streaming read (and one `--decompress gzip` pass) concurrently feeds `seq-stats`, `seq-qual`, and `seq-kmer` over zero-copy `Arc<Vec<u8>>` bounded edges (`recipes/fastq-qc-bundle.json`), eliminating redundant multi-gigabyte disk reads and fragile Bash `tee >(...)` process substitutions in both the native CLI and Chrome WASM.

### Pillar 2 — Self-Certifying Provenance Receipts (`ADR-0008`) — **Shipped**
Privacy-safe, deterministic SHA-256 receipts (zero timestamps, filenames, or hostnames; thread-count invariant across `--threads 1` and `--threads 4`) emitted and verified offline in both `moonwater` CLI and `moonwater.dev`.

### Pillar 3 — Pre-Flight Data & Cross-Format Concordance Gates — **Shipped (`vcf-bed-intersect`, `fastq-pair-check`)**
First-class 2-input `moonwater-abi-v2` guardrails catching silent genomics bugs before downstream compute is wasted:
- **`moonwater.vcf-bed-intersect`**: exact VCF 4.x `REF`-span overlap against BED panels with `chromMismatchPolicy: "reject"` catching silent `chr1` vs. `1` and `chrM` vs. `MT` mismatches with zero leaked output bytes.
- **`moonwater.fastq-pair-check`**: streaming `O(L_max)`-RAM paired-end R1/R2 lockstep auditor catching swapped mate suffixes (`/2` in R1, `/1` in R2), shifted reads, and truncated files.

### Pillar 4 — Zero-Upload Local Clinical / PHI Workflows at `moonwater.dev` — **Shipped & Expanding**
Client-side WebAssembly execution inside an isolated worker under strict CSP (`web/deploy-headers.txt`)—supporting single-input, multi-input (`moonwater-abi-v2`), opt-in local gzip/BGZF decompression, fan-out recipes, and local provenance receipt verification with zero bytes leaving the user's machine.

### Next Up (`v0.2.0` Polish → `v0.3.0`)

1. **Real-Data Differential Characterization Suite (`validation/differential/`):**
   - Run Moonwater microtools side-by-side against established community tools (`seqkit`, `bedtools`, `bcftools`) on real public slices (e.g., Genome in a Bottle challenging medically relevant genes, ClinVar VCF slices, real Illumina FASTQs).
   - Publish explicit **agreement** and **deliberate-divergence** tables (for example, `vcf-bed-intersect` rejecting `chr1`-vs-`1` where `bcftools view -R` silently returns empty) and surface known unsupported real-world constructs in each tool's **When Not to Use** documentation.
2. **PHI-Safe Grammar-Preserving Anonymizer (`moonwater.redact`):**
   - "Keep the grammar, remove the biology": a local CLI + browser WASM tool that deterministically scrambles sequence bases, sample IDs, INFO values, and coordinates while preserving exact syntax, line endings, read/indel lengths, `QUAL`/`FILTER` grammar, and edge-case shapes—enabling clinical teams to safely share real-world bug reproducers without leaking PHI or therapy targets.
3. **Final `v0.2.0` Parity & Distribution:**
   - Add `fastq_pair_check(...)` to `python/moonwater/`, add `fastq-pair-check` & `fastq-qc-bundle` to `benchmarks/run_benchmarks.py`, refresh unified Apple M1 benchmarks across all 14 tools, and publish `v0.2.0` prebuilt binaries + PyPI/Homebrew packaging.

---

## Roadmap Status Summary

| Initiative | ADR / Spec | Status | Target |
| --- | --- | --- | --- |
| Layer 1 Bounded Streaming Edge Pipes | [ADR-0005](decisions/0005-bounded-edge-pipes-and-backpressure.md) | **Shipped** | `v0.1.0` |
| Layer 2 Deterministic `--threads <N>` (7 tools) | [ADR-0006](decisions/0006-deterministic-intra-tool-parallelism.md) | **Shipped** | `v0.1.0` / `v0.2.0` |
| Multi-Input `moonwater-abi-v2` & `bed-intersect` | [ADR-0007](decisions/0007-multi-input-contracts-and-wasm-abi-v2.md) | **Shipped** | `v0.2.0` |
| Self-Certifying Provenance Receipts (CLI + Browser) | [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) | **Shipped** | `v0.2.0` |
| Clinical/Panel `vcf-bed-intersect` + Contig Guardrail | [vcf-bed-intersect-v1](specs/tools/vcf-bed-intersect-v1.md) | **Shipped** | `v0.2.0` |
| Paired-End `fastq-pair-check` Pre-Flight Auditor | [fastq-pair-check-v1](specs/tools/fastq-pair-check-v1.md) | **Shipped** | `v0.2.0` |
| Single-Pass Fan-Out ("Tee") Recipes (`fastq-qc-bundle`) | [ADR-0009](decisions/0009-single-pass-fanout-recipes.md) | **Shipped** | `v0.2.0` |
| Public Constitution, Roadmap & Decisions on `moonwater.dev` | [CONSTITUTION.md](../CONSTITUTION.md), [Decisions](decisions/) | **Shipped** | `v0.2.0` |
| Real-Tool Differential Characterization Suite (`seqkit`/`bedtools`/`bcftools`) | [Differential Characterization](differential-characterization.md) | **Shipped** | `v0.2.0` |
| PHI-Safe Grammar-Preserving Anonymizer (`moonwater.redact`) | Spec pending | **Planned** | `v0.3.0` |

---

## Constitutional Guardrails

Every roadmap milestone remains bound by [CONSTITUTION.md](../CONSTITUTION.md):

- **Zero external dependencies by default** in shipped scientific-core crates (Article 10), enforced automatically by `scripts/ci/check-deps.py`.
- **`#![forbid(unsafe_code)]`** in all scientific-core crates and CLI modules; any new unsafe boundary requires written safety review and maintainer approval (Article 11).
- **Honest evidence before claims** (Article 2): receipts, benchmarks, and structural recipe checks prove performance, determinism, and contract compatibility—never biological or clinical validity.
- **Offline-first & private by construction** (Article 3): no telemetry, no silent network fetches, and no ambient environment defaults altering scientific output (Article 4).

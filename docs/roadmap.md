# Project Moonwater Roadmap

> **Status note (Constitution Article 2):** This roadmap describes Project
> Moonwater's mission, shipped `v0.1.0` foundations, and `v0.2.0+` engineering
> trajectory. Passing component conformance tests and recipe structural checks
> (`composition: "compatible"`) do **not** constitute biological or clinical
> validation (`scientificValidation: "not-provided"`). Planned items are
> subject to explicit contracts and maintainer approval before shipping.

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
   workstation, air-gapped server, or zero-upload browser session—with zero
   network capability, telemetry, or filename/hostname leakage (Constitution
   Article 3).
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

## Shipped `v0.1.0` Foundations

All items below are shipped on `main` with `#![forbid(unsafe_code)]` across all
scientific-core crates and zero external dependencies in the shipped scientific
core (only `flate2` + pure-Rust backend isolated to the ADR-0004 optional gzip
boundary adapter):

| Layer | Shipped Capability | Reference |
| --- | --- | --- |
| **Shared Format Crates** | `moonwater-seqio` (FASTA/FASTQ), `moonwater-bedio` (BED3+), `moonwater-vcfio` (VCF 4.x) — 0 external deps | `crates/{seqio,bedio,vcfio}` |
| **12 Microtools** | `bed-intersect`, `bed-merge`, `bed-stats`, `gzip-decompress`, `seq-detect`, `seq-filter`, `seq-kmer`, `seq-qual`, `seq-revcomp`, `seq-stats`, `vcf-filter`, `vcf-stats` | `crates/*` |
| **5 Curated Recipes** | `bed-merge-and-stats`, `filter-and-kmer`, `filter-and-stats`, `filter-revcomp-stats`, `vcf-filter-and-stats` (`scientificValidation: "not-provided"`) | `recipes/*.json` |
| **Layer 1 Streaming Composition** | Concurrent in-process linear recipes over bounded edge pipes (`1 MiB` max in-flight per edge, automatic backpressure, deterministic error precedence) | [ADR-0005](decisions/0005-bounded-edge-pipes-and-backpressure.md) |
| **Layer 2 Deterministic Parallelism** | Opt-in `--threads <N>` (`seq-kmer`, `seq-revcomp`, `seq-stats`, `seq-filter`, `seq-qual`, `vcf-filter`, `vcf-stats`) producing bit-for-bit identical output to `--threads 1` | [ADR-0006](decisions/0006-deterministic-intra-tool-parallelism.md) |
| **Opt-in Boundary Decompression** | Explicit `--decompress gzip` (RFC 1952 single/multi-member gzip & BGZF) with decompression-bomb `--max-output-bytes` guard | [ADR-0004](decisions/0004-gzip-decompression-adapter-dependency.md) |
| **Multi-Input Contracts & ABI v2** | Named `--input-port` CLI execution and `moonwater-abi-v2` canonical multi-input WASM envelope (shipped in PR #40) | [ADR-0007](decisions/0007-multi-input-contracts-and-wasm-abi-v2.md) |
| **Adoption Interfaces** | Unified `moonwater` CLI, offline `moonwater vendor` / `moonwater copy`, Python SDK (`python/moonwater`), and zero-upload catalog & WASM workbench (`web/`) | `crates/cli`, `python/`, `web/` |

---

## `v0.2.0+` Roadmap: Four Leapfrog Pillars

### Pillar 1 — Single-Pass Fan-Out ("Tee") Recipes (`ADR-0009`)

- **Status:** Planned (`v0.2.x`)
- **Problem in legacy pipelines:** Computing multiple summaries or derived
  outputs from a single multi-gigabyte FASTQ/VCF file (e.g., running
  `seq-stats`, `seq-qual`, and `seq-kmer` on the same `.fq.gz` stream) forces
  either repeated disk reads and redundant gzip decompressions, or fragile Bash
  process substitution (`tee >(cmd1) >(cmd2)`) with broken exit-code
  propagation and unbounded buffering.
- **Moonwater leapfrog:** Extend the Layer 1 bounded edge-pipe engine
  (ADR-0005) with explicit fan-out ("tee") recipe nodes: one streaming read and
  one decompression feeding *N* concurrent analytical sinks over bounded edges,
  with deadlock-free tree topology checks, deterministic error reporting, and
  verified byte-for-byte equivalence to independent single-sink runs.

### Pillar 2 — Self-Certifying Provenance Receipts (`ADR-0008`)

- **Status:** Shipping now (`v0.2.0`)
- **Problem in legacy pipelines:** Reproducing a bioinformatics result months
  later—or auditing an AI agent's pipeline output—usually requires trusting
  mutable shell histories, unpinned environments, or bulky workflow engine logs
  that often leak local file paths and hostnames.
- **Moonwater leapfrog:** Pure-Rust, zero-dependency FIPS 180-4 SHA-256
  execution receipts via `moonwater run --receipt <PATH>` /
  `moonwater run-recipe --receipt <PATH>` and offline re-execution verification
  via `moonwater verify-receipt <RECEIPT_PATH>`.
  - Hashes raw input streams (including raw compressed bytes before
    `--decompress gzip`) and output streams on-the-fly in `O(1)` extra RAM.
  - Excludes non-scientific execution settings (`--threads`, memory limits) so
    a receipt generated at `--threads 1` verifies cleanly at `--threads 4` and
    across Linux, macOS, and WebAssembly (Constitution Article 5).
  - Contains **zero timestamps, hostnames, or file paths**, making receipts
    deterministic and safe to share alongside clinical or peer-reviewed
    artifacts without leaking PHI metadata (Constitution Articles 3 & 4).

### Pillar 3 — Pre-Flight Data & Cross-Format Concordance Gates

- **Status:** `moonwater.vcf-bed-intersect` shipping in parallel (`v0.2.0`);
  `moonwater.fastq-pair-check` planned (`v0.2.x`)
- **Problem in legacy pipelines:** Some of the costliest errors in genomics are
  silent zero-overlap or corrupted-pair failures: intersecting a `chr1`-named
  VCF against a `1`-named BED panel (or `chrM` vs `MT`) quietly emits 0
  variants, and desynchronized paired-end R1/R2 FASTQ files silently corrupt
  downstream alignment and variant calling.
- **Moonwater leapfrog:** First-class, zero-dependency concordance gates that
  detect and surface mismatches deterministically before expensive downstream
  compute runs:
  - **`moonwater.vcf-bed-intersect`** *(shipping in parallel)*: multi-input
    VCF × BED panel intersection with explicit contig naming diagnostics and
    zero silent chromosome-style coercion.
  - **`moonwater.fastq-pair-check`** *(planned)*: streaming multi-input R1/R2
    synchronization validator checking read-count parity, identifier pairing
    rules, and sequence/quality integrity in `O(L_max)` memory.

### Pillar 4 — Zero-Upload Local Clinical / PHI Workflows at `moonwater.dev`

- **Status:** `moonwater-abi-v2` shipped in PR #40; `vcf-bed-intersect`
  shipping in parallel (`v0.2.0`)
- **Problem in legacy pipelines:** Clinicians and researchers working with
  protected health information (PHI) often cannot upload patient files to web
  tools or third-party cloud portals, yet lack local CLI/container tooling on
  locked-down clinical workstations.
- **Moonwater leapfrog:** Multi-input browser workflows powered by
  `moonwater-abi-v2` (ADR-0007) executing 100% client-side in WebAssembly
  inside an isolated worker under strict Content Security Policy (zero
  third-party scripts, zero analytics, zero network egress during analysis).
  Users can drop a local patient `.vcf.gz` and gene-panel `.bed` directly into
  `moonwater.dev`, run exact deterministic intersection in-browser with zero
  bytes leaving the device, and verify identical results against the native CLI.

---

## Roadmap Status Summary

| Initiative | ADR / Spec | Status | Target |
| --- | --- | --- | --- |
| Self-Certifying Provenance Receipts (`--receipt`, `verify-receipt`) | [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) | **Shipping now** | `v0.2.0` |
| Multi-Input `moonwater-abi-v2` & Browser Workbench Support | [ADR-0007](decisions/0007-multi-input-contracts-and-wasm-abi-v2.md) | **Shipped (PR #40)** | `v0.2.0` |
| VCF × BED Panel Intersection & Contig Concordance (`vcf-bed-intersect`) | In parallel PR | **Shipping in parallel** | `v0.2.0` |
| Single-Pass Fan-Out ("Tee") Recipes | ADR-0009 (planned) | **Planned** | `v0.2.x` |
| Paired-End FASTQ Concordance Gate (`fastq-pair-check`) | Spec pending | **Planned** | `v0.2.x` |

---

## Constitutional Guardrails

Every roadmap milestone remains bound by [CONSTITUTION.md](../CONSTITUTION.md):

- **Zero external dependencies by default** in shipped scientific-core crates
  (Article 10), enforced automatically by `scripts/ci/check-deps.py`.
- **`#![forbid(unsafe_code)]`** in all scientific-core crates and CLI modules;
  any new unsafe boundary requires written safety review and maintainer
  approval (Article 11).
- **Honest evidence before claims** (Article 2): receipts and structural recipe
  checks prove deterministic execution and contract compatibility, never
  biological or clinical validity.
- **Offline-first & private by construction** (Article 3): no telemetry, no
  silent network fetches, and no ambient environment defaults altering
  scientific output (Article 4).

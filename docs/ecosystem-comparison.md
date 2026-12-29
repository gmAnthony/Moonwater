# Project Moonwater — Ecosystem Comparison

> **Core philosophy (Constitution Articles 1 & 10):** Project Moonwater exists
> to complement—not needlessly replace—established bioinformatics projects.
> Choosing the right tool for the execution boundary (backend HPC server vs.
> browser/clinic edge vs. embedded Rust library) matters far more than running
> one ecosystem everywhere.

---

## Quick Comparison Matrix

| Dimension | **Project Moonwater** (`@moonwater/wasm` + CLI) | **`biowasm` / Aioli** (Emscripten C ports) | **`noodles`** (Pure-Rust I/O library) | **`htslib` / `samtools` / `bcftools` / `bedtools` / `seqkit`** |
| --- | --- | --- | --- | --- |
| **Primary sweet spot** | Zero-upload browser & clinic-edge pre-flight QC, local PHI redaction, deterministic DAG plumbing, sandboxed AI-agent execution, air-gapped LMIC workstations | Running familiar legacy C CLI tools (`samtools`, `bcftools`, `bedtools`, `seqtk`) inside web apps | Building general-purpose Rust bioinformatics applications across BAM, CRAM, BCF, VCF, BED, GFF, CSI/BAI/TBI | High-throughput backend HPC/cloud production pipelines, alignment sorting/indexing, cohort WGS (`30x–100x` CRAM/BCF) |
| **Implementation & safety** | Pure Rust, `#![forbid(unsafe_code)]` across scientific core, `0` external deps in core parsers (`flate2` pure-Rust only in opt-in compression/BAM adapters) | C/C++ compiled via Emscripten to WASM + JS virtual filesystem runtime | Pure Rust (`MIT`, `#![forbid(unsafe_code)]` in core crates), modular multi-crate tree (~20–35+ transitive crates depending on features) | Battle-tested C / C++ / Go with SIMD & `libdeflate`/`zlib-ng` acceleration |
| **WASM footprint & imports** | **~48–384 KiB** per microtool; **0 host imports** (`WebAssembly.Module.imports(mod).length === 0`); stateless `moonwater-stream-v1` + variadic `moonwater-stream-v2` push ABI across 34 tools | Multi-megabyte WASM + JS glue + Emscripten POSIX/virtual-FS host imports | Library (requires custom app/WASM wrapper; larger binary when bundling full SAM/BAM/CRAM abstractions) | Native binaries / Biocontainers (not zero-import browser WASM) |
| **Browser streaming (`>1 GiB` local files)** | Native `File.slice()` chunked push streaming in $O(1)$ per-record RAM inside a network-denied Web Worker, plus zero-dep `Blob.slice()` `.fai`/`.bai`/`.tbi`/`.csi` region slicing and opt-in OPFS sinks / `StageCut` checkpoints ([ADR-0020](decisions/0020-streaming-memory-hardening-and-opfs-sinks.md)) | Emscripten `WORKERFS` / virtual FS mounting (works, heavier runtime & CLI stdout text parsing) | Custom application-defined streaming | Native OS pipes & random-access `.bai`/`.csi`/`.tbi`/`.crai` |
| **Machine-readable interface** | Canonical JSON outputs, typed JSON `configSchema`, ADR-0010 Error Contract v2, `/llms.txt`, self-certifying NIST FIPS 180-4 SHA-256 receipts | Legacy CLI flags & human-formatted text stdout | Typed Rust structs & traits | Legacy CLI flags & tab-delimited/text outputs |
| **Format breadth today** | FASTA (+ `.fai`), FASTQ, BED3+ (+ `.chain` liftover `1.0.0`), VCF 4.x, streaming BCF2.2 (`bcf-to-vcf`, `vcf-to-bcf` `1.0.0`, [ADR-0019](decisions/0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0023](decisions/0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)), GFF3/GTF, BGZF/gzip, SAMv1 BAM (streaming reader & writer + `.bai`/`.tbi`/`.csi` random-access slicing, [ADR-0017](decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md), plus `bam-cat`/`bam-index` `0.1.0` under [ADR-0026](decisions/0026-variadic-streaming-ports-bam-cat-and-bam-index.md)); **no CRAM** | Broad coverage of C tools ported to `biowasm` | Very broad (SAM/BAM/CRAM, VCF/BCF, FASTA/FASTQ, BED, GFF/GTF, BAI/CSI/TBI/CRAI) | Gold-standard reference breadth (SAM/BAM/CRAM 3.1, VCF/BCF2, bgzip, tabix/CSI, multi-threaded `libdeflate`) |
| **Throughput on 60 GB 30× human WGS BAM** | Pure-Rust `flate2` (`miniz_oxide`) with deterministic multi-threaded BGZF (`--threads <N>`, `1T == NT` bit-for-bit in `v1.2.0+`), still slower than C `libdeflate`/SIMD on 60 GB WGS; finishes in seconds on targeted clinical panels (`50 MB–2 GB`) | Single-threaded Emscripten WASM | Fast native Rust (optional `libdeflate`/`zlib-rs` backends) | **Fastest** (`libdeflate` + multi-threaded C + SIMD) |
| **Field burn-in & validation** | Formal Lean 4 proofs (40 theorems), NIST SHA-256 vectors, 28-case Ugly-Data Gauntlet & differential fuzzing against `samtools 1.19.2`/`bcftools 1.19`/`bedtools v2.31.1`/`seqkit v2.3.0`/`tabix (htslib) 1.19`; **44 microtools (42 `released` at `1.0.0` + 2 `experimental` at `0.1.0`) & 17 recipes (16 `released` + 1 `experimental`)** (`ADR-0015`/`ADR-0023`/`ADR-0024`/`ADR-0026`), **younger real-world corpus burn-in** (`scientificValidation: "not-provided"`) | Inherits decades of upstream C tool edge-case hardening | Mature, actively maintained Rust genomics ecosystem standard | 15+ years of global clinical & biobank production burn-in |

---

## Detailed Trade-Offs: When to Use What

### 1. Moonwater vs. `biowasm` (Aioli) in the Browser

`biowasm` (by Robert Aboukhalil) proved that browser-side bioinformatics via WebAssembly works and powers widely used web tools (such as `sandbox.bio`, `ribbon`, and `fastqc` web ports).

Moonwater takes a fundamentally different architectural approach for **clinical, PHI-constrained, and embeddable web portals**:

- **Zero host imports & fail-closed sandboxing:** Every Moonwater `.wasm` module exports `0` host imports—no Emscripten POSIX syscall layer, no virtual filesystem shim, no `eval`, and no ambient network primitives. Combined with a Web Worker that overrides `fetch`, `XMLHttpRequest`, and `WebSocket` plus strict CSP (`web/deploy-headers.txt`), security reviewers can audit the exact sandbox boundary in minutes.
- **~10× smaller embeddable modules & typed contracts:** Embedding `bam-stats` (218 KiB) or `fastq-pair-check` (73 KiB) via `@moonwater/wasm` returns deterministic canonical JSON directly—eliminating fragile regex parsing of CLI text output and multi-megabyte Emscripten runtimes over slow LMIC clinic connections.
- **Cross-environment provenance parity:** The exact same `#![forbid(unsafe_code)]` Rust code produces byte-for-byte identical outputs and ADR-0008 SHA-256 receipts in Chrome WASM, WASI, native Linux/macOS CLI, and OCI containers.

**Choose `biowasm` when** you need an existing C tool Moonwater intentionally does not reimplement (for example, `minimap2`, `bwa`, or `samtools sort/index`). **Choose Moonwater (`@moonwater/wasm`) when** you want lightweight, zero-import, typed pre-flight QC, PHI redaction, or deterministic reductions embedded directly in a web application.

### 2. Moonwater vs. `noodles` in Rust

Michael Macias's `zaeleus/noodles` is the flagship general-purpose Rust bioinformatics I/O suite and is explicitly evaluated in [ADR-0012](decisions/0012-optional-format-adapters-evaluation.md).

- **Choose `noodles` when** you are building a native Rust bioinformatics application that needs full CRAM 3.0/3.1, BCF2, SAM/BAM/VCF writer ecosystems, or deep format-library extensibility.
- **Choose Moonwater when** you want `shadcn/ui`-style **zero-external-dependency, single-file copy-pasteable microtools** (`moonwater vendor`), pre-wired CLI/Python/WASM/OCI interfaces with uniform JSON schemas and ADR-0008 receipts, or minimal `< 300 KiB` zero-import browser WASM modules without pulling 20–35+ transitive crates.

### 3. Moonwater vs. `samtools` / `bcftools` / `bedtools` / `seqkit` on Servers

On cloud or on-prem HPC clusters running Nextflow/Snakemake/WDL over `30×–100×` human WGS cohorts or biobank CRAM/BCF archives:

- **Keep `samtools`, `bcftools`, `bedtools`, `minimap2`, and `fastp` for heavy server-side alignment, sorting, CRAM/BCF processing, and cohort-scale compute.** Moonwater is not a crusade to rewrite battle-tested C/SIMD backend workhorses.
- **Use Moonwater where it complements them cleanly:**
  1. **Before upload (browser / clinic edge):** Catch corrupt gzip/BGZF streams, swapped R1/R2 mates, collapsed Phred quality, or `chr1` vs `1` contig mismatches *locally on the clinic laptop* before spending hours uploading doomed multi-GB files over metered or unstable links.
  2. **Across PHI boundaries:** Run `moonwater.redact` and `moonwater.bam-redact` locally in the clinic browser so engineers receive safe, grammar-preserving bug reproducers with zero patient sequences or headers exposed.
  3. **Inside AI-agent sandboxes & reproducible gates:** Strict JSON schemas, typed errors (`Error Contract v2`), zero-shell `FROM scratch` OCI images (`ghcr.io/gmanthony/moonwater`), and self-certifying SHA-256 receipts prevent silent truncation, ambient env drift, and shell-injection risks.
  4. **In air-gapped / low-resource LMIC workstations:** A single ~7.6 MB static `musl` binary or 5.5 MB offline bundle runs with zero Docker, Conda, C compiler, or internet requirements.

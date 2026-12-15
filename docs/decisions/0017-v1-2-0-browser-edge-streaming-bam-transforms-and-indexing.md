# ADR-0017: `v1.2.0` Browser-Edge Streaming, Pure-Rust BAM Transforms, Parallel BGZF, Genomic Indexing & Real-World Hardening

- **Date:** 2026-12-15
- **Status:** Accepted (Approved by maintainer)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `v1.2.0` five-pillar roadmap — browser-edge streaming completeness (`fastq-pair-check`, `redact`, per-port lockstep `.gz`/BGZF), pure-Rust streaming BGZF BAM writer + `moonwater.bam-redact` & `moonwater.bam-filter`, real-world ugly-data differential gauntlet + ecosystem comparison + PyPI Beta classifier, deterministic parallel BGZF (`--threads <N>`) + additive `seq-trim` chemistry options, and pure-Rust `.fai`/`.bai`/`.tbi`/`.csi` random-access indexing
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 9 (Measured Efficiency), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), and 12 (Versioning & Human Authority)

## 1. Context

Following `v1.1.0` ([ADR-0015](0015-v1-0-0-contract-freeze-and-ecosystem-publication.md), [ADR-0016](0016-placement-aware-recipe-execution-and-dataflow-profiles.md)), public repository/package discoverability (`PR #107`), and signed `FROM scratch` + workflow OCI container packaging (`PR #108`), independent senior bioinformatics reviews identified five concrete gaps between Moonwater's frozen `1.0.0` plumbing foundation and day-to-day clinical, LMIC browser-edge, and cohort genomics workflows:

1. **Browser-edge streaming & compressed input gaps:** `moonwater.fastq-pair-check` and `moonwater.redact` do not yet implement `moonwater-stream-v1`, and opt-in browser gzip decompression is disabled for multi-input tools—preventing $O(1)$-RAM browser pre-flight checks on multi-GB `.fastq.gz` mate pairs (`R1.fastq.gz` + `R2.fastq.gz`) and `.vcf.gz` clinical files.
2. **Read-only BAM & alignment-level PHI redaction:** All four BAM microtools (`bam-stats`, `bam-depth`, `bam-allele-counts`, `bam-mod-pileup`) are strictly read-only, while clinical PHI leaks most often inside BAM headers (`@RG` sample/library IDs, `@PG` command-line paths, `@CO` comments) and read names (`QNAME`).
3. **Real-world format burn-in & honest maturity signaling:** Senior bioinformaticians rightly distrust synthetic-only verification and premature `Production/Stable` labels before tools are stress-tested against messy real-world clinical files (CRLF exports, power-cut truncated BGZF blocks, Clair3/DRAGEN/GATK VCF quirks, Nanopore Dorado `MM`/`ML` edge cases) and honestly positioned against `biowasm` (Aioli), `noodles`, and `htslib`/`samtools`/`bcftools`/`bedtools`.
4. **Single-threaded BGZF throughput & modern sequencing chemistry:** Single-threaded pure-Rust `miniz_oxide` inflation limits native `bam-*` throughput (~94.5 MB/s on Apple M1) despite BGZF blocks being independently inflatable, and `seq-trim` lacks two-color chemistry poly-G tail trimming (Illumina NextSeq/NovaSeq, Element Aviti) and error-tolerant adapter matching.
5. **Random-access genomic indexing & GRCh38 FASTA memory:** `vcf-normalize` and `bed-nuc` materialize the entire plain-text FASTA reference in RAM (~3.1 GB for GRCh38, crowding wasm32's 4 GiB ceiling), and no tool consumes `.fai`, `.bai`, `.tbi`, or `.csi` indices for sub-second region slicing.

## 2. Decisions

### 2.1 Non-Negotiable Constitutional Invariants

Every pillar below MUST preserve:

- **Zero new external Rust crates in `Cargo.lock`:** All scientific-core crates remain at `0` external dependencies and `#![forbid(unsafe_code)]`; BAM writing, parallel BGZF, and `.bai`/`.tbi`/`.csi` readers reuse strictly the existing ADR-0004 pure-Rust `flate2` (`miniz_oxide` + `crc32fast`) boundary, enforced by `scripts/ci/check-deps.py`.
- **Frozen `1.0.0` backwards compatibility:** All 32 existing Tier A microtools keep their `1.0.0` contracts intact. Any additive configuration option (e.g., `seq-trim` poly-G / edit-distance tolerance) MUST default to exact `1.0.0` byte-for-byte behavior.
- **Explicit burn-in maturity policy for new tools:** New Tier A microtools introduced under this ADR (e.g., `moonwater.bam-redact`, `moonwater.bam-filter`, indexed slicers) ship initially at **`0.1.0` (`maturity: "experimental"`)** while undergoing real-world corpus burn-in, and graduate to `1.0.0` only via a subsequent maintainer graduation ADR. Every tool and recipe retains `scientificValidation: "not-provided"`.
- **Deliberately deferred (out of scope for `v1.2.0`):** CRAM 3.0/3.1 (deferred in [ADR-0012](0012-optional-format-adapters-evaluation.md)) and Tier B haplotype-graph variant comparison (`vcfeval`/`hap.py` style, which requires dedicated GIAB truth-set validation ownership).

### 2.2 Five Approved Pillars (Delivered Incrementally via Separate Verified PRs)

#### Pillar 1 — Browser-Edge Streaming Completeness & Per-Port Lockstep `.gz`/BGZF
- Add `moonwater-stream-v1` push streaming to **`moonwater.fastq-pair-check`** (two-port lockstep streaming `["r1", "r2"]` in $O(L_{\max})$ RAM) and **`moonwater.redact`** (streaming FASTA/FASTQ/BED3+/VCF 4.x redaction in $O(L_{\max})$ RAM), lifting streaming coverage from 18 to **20 WASM modules**.
- Add explicit per-port opt-in lockstep gzip/BGZF decompression across:
  - `@moonwater/wasm` and `web/` (streaming `moonwater.gzip-decompress` → consumer per port in $O(1)$ RAM, reusing ADR-0016 lockstep waves without embedding `flate2` in zero-dep core parsers).
  - Native CLI (`--decompress-port <port>=gzip` alongside existing `--decompress gzip`), preserving Constitution Article 4 (never auto-decompress silently) and ADR-0008 receipt fidelity (hashing raw pre-decompression input bytes + explicit decompress policy).

#### Pillar 2 — Pure-Rust Streaming BGZF BAM Writer, `moonwater.bam-redact` & `moonwater.bam-filter`
- Extend `crates/bamio` with a `#![forbid(unsafe_code)]`, 0-new-crate streaming SAMv1 §4.2 BAM + §4.1 BGZF writer (`BamWriter`) reusing ADR-0004 `flate2` (deterministic `MTIME=0`, `OS=255`, standard 65,280-byte BGZF blocks + 28-byte EOF marker).
- Ship **`moonwater.bam-redact@0.1.0` (`experimental`)** (dedicated approved spec `specs/tools/bam-redact-v1.md`): deterministic `SplitMix64` streaming BAM PHI anonymizer scrubbing `@RG` (`SM`/`LB`/`PU`/`ID`/`DS`/`CN`), `@PG` (`CL` command-line paths), `@CO` comments, read names (`QNAME`), and configurable tag/sequence scrubbing while emitting valid deterministic BGZF BAM across CLI, WASI, and `moonwater-stream-v1` browser WASM.
- Ship **`moonwater.bam-filter@0.1.0` (`experimental`)** (dedicated approved spec `specs/tools/bam-filter-v1.md`): streaming SAMv1 BAM record filter by SAM flags (`includeFlags`, `excludeFlags`), `minMapq`, optional target BED region filter, and tag strip/keep policy, verified differentially against `samtools view`.

#### Pillar 3 — Real-World Ugly-Data Gauntlet, Ecosystem Comparison & PyPI Beta Framing
- Ship `validation/differential/ugly_data_gauntlet.py` testing real-world clinic/field edge cases head-to-head against pinned reference tools (`samtools`, `bcftools`, `bedtools`, `bgzip`/`gzip`): Windows `\r\n` CRLF inputs, power-cut truncated BGZF/gzip streams, missing BGZF EOF markers, Clair3/DRAGEN/GATK-style VCF headers and spanning deletions (`*`, `<DEL>`, `<NON_REF>`, missing `QUAL`), Nanopore Dorado `MM`/`ML` & `CG:B,I` long-CIGAR BAMs, swapped/truncated paired-end FASTQ mates, and UTF-8 BOM / malformed whitespace rejection. Fix any parser defects uncovered without weakening fail-closed contracts.
- Publish [Ecosystem Comparison](../ecosystem-comparison.md) contrasting Moonwater honestly against `biowasm` (Aioli), `noodles`, and `htslib`/`samtools`/`bcftools`/`bedtools`/`seqkit`.
- Update `python/pyproject.toml` classifier from `Development Status :: 5 - Production/Stable` to `Development Status :: 4 - Beta` during real-world corpus burn-in while keeping `1.0.0` SemVer contract stability on frozen Tier A tools.

#### Pillar 4 — Deterministic Parallel BGZF (`--threads <N>`) & Additive `seq-trim` Chemistry
- Add ADR-0006 deterministic multi-threaded BGZF block inflation/deflation (`--threads <N>`, `1T == NT` bit-for-bit identical) to `moonwater-bamio` (accelerating `bam-stats`, `bam-depth`, `bam-mod-pileup`, `bam-allele-counts`, `bam-redact`, `bam-filter`) and `moonwater.bgzf-compress` with 0 new external crates and `#![forbid(unsafe_code)]`.
- Add backwards-compatible optional parameters to `moonwater.seq-trim` (defaults preserving `1.0.0` output bit-for-bit):
  - Two-color chemistry **poly-G tail trimming** (Illumina NextSeq/NovaSeq & Element Aviti dark-cycle `G` tails).
  - Pure-Rust `#![forbid(unsafe_code)]` **Myers bit-vector error-tolerant 3' adapter matching** (exact deterministic tie-breaking, up to 64 bp adapters in $O(L)$ integer ops).

#### Pillar 5 — Pure-Rust `.fai` / `.bai` / `.tbi` / `.csi` Random-Access Indexing
- Add `.fai`-backed contig-streaming / random-access reference loading for `vcf-normalize` and `bed-nuc` so GRCh38 (~3.1 GB FASTA) executes in $O(\max\text{contig})$ or $O(\text{window})$ RAM instead of materializing the whole genome.
- Add pure-Rust `#![forbid(unsafe_code)]`, 0-new-crate SAMv1 §5.2 `.bai`, Tabix `.tbi`, and CSIv1 `.csi` virtual-offset (`coffset << 16 | uoffset`) readers, enabling sub-second `File.slice()` region slicing of multi-gigabyte local BAM and `.vcf.gz` files in `@moonwater/wasm` and native CLI.

## 3. Consequences

- **Strongest wedge first:** Clinics and LMIC web platforms gain $O(1)$-RAM browser pre-flight validation on `.fastq.gz` mate pairs and `.vcf.gz` panels plus alignment-level BAM PHI redaction (`bam-redact`), backed by a documented ugly-data differential gauntlet.
- **Zero dependency bloat:** `Cargo.lock` stays at the exact 6 ADR-0004 pure-Rust crates across all five pillars, mechanically gated by `scripts/ci/check-deps.py`.
- **Clean incremental verification:** Each pillar ships in its own bounded PR with dedicated specs (`specs/tools/*`), independent reference verifiers (`validation/*`), native/WASI/WASM parity tests, and explicit PR evidence reports (`docs/agentic-development.md` §13).

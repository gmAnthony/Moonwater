# Changelog

All notable changes to Project Moonwater are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] — 2026-12-09

Expands Project Moonwater from 11 to **14 microtools** and 5 to **6 curated
recipes**, introduces multi-input `moonwater-abi-v2` contracts (ADR-0007),
self-certifying SHA-256 provenance receipts across CLI and browser (ADR-0008),
single-pass 1-to-N fan-out recipes (ADR-0009), expanded Layer-2 deterministic
`--threads` coverage across 7 microtools (ADR-0006), a live real-tool
differential characterization suite against `seqkit`/`bedtools`/`bcftools`,
unified Apple M1 benchmarks across all 14 tools, and public Constitution v0.5,
Roadmap, Decisions, and Differential pages on `moonwater.dev`. All individual
sealed microtool contracts remain backwards-compatible at `0.1.0`.

### Added

#### Multi-Input WebAssembly ABI & 3 New Multi-Input Microtools (ADR-0007)
- `moonwater-wasm-abi` (`crates/wasm-abi`): added canonical little-endian multi-input `moonwater-abi-v2` framing (`mw_abi_version() == 2`, zero host imports; [ADR-0007](docs/decisions/0007-multi-input-contracts-and-wasm-abi-v2.md)), alongside CLI `--input-port <name>=<path>` and browser `MoonwaterAbiV2Adapter`.
- `moonwater.bed-intersect` (`crates/bed-intersect`, `crates/bed-intersect-wasm`): deterministic 2-input (`a`, `b`) BED3+ interval intersection and overlap filter (`mode`: `intersect`, `keep-a`, `exclude-a`; `0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.vcf-bed-intersect` (`crates/vcf-bed-intersect`, `crates/vcf-bed-intersect-wasm`): streaming 2-input (`variants`, `regions`) VCF 4.x × BED3+ panel filter (`mode`: `keep`, `exclude`) with an explicit `chromMismatchPolicy` (`reject`/`ignore`) guardrail catching silent `chr1` vs `1` / `chrM` vs `MT` naming mismatches (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater.fastq-pair-check` (`crates/fastq-pair-check`, `crates/fastq-pair-check-wasm`): streaming $O(L_{\max})$-RAM 2-input (`r1`, `r2`) paired-end FASTQ lockstep synchronization auditor (`idMatching`: `illumina`/`exact`, `mismatchPolicy`: `report`/`reject`) detecting swapped mates, ID mismatches, and truncated files (`0` external crates, `#![forbid(unsafe_code)]`).

#### Single-Pass 1-to-N Fan-Out ("Tee") Recipes (ADR-0009)
- In-process bounded 1-to-N fan-out tee streaming in `moonwater run-recipe` and browser `recipeRunner` ([ADR-0009](docs/decisions/0009-single-pass-fanout-recipes.md)), emitting a deterministic canonical JSON bundle (`schemaVersion: "1"`) across all terminal sinks with zero intermediate temp files.
- 6th curated recipe: `recipes/fastq-qc-bundle.json` (`moonwater.fastq-qc-bundle`), streaming `seq-filter` concurrently into `seq-stats`, `seq-qual`, and `seq-kmer` in a single pass.

#### Self-Certifying Execution Provenance Receipts (ADR-0008)
- CLI `--receipt <FILE>` on `moonwater run` (single-input and multi-input `--input-port`) and `moonwater run-recipe`, plus offline `moonwater verify-receipt` ([ADR-0008](docs/decisions/0008-self-certifying-provenance-receipts.md)): emits privacy-safe canonical `schemaVersion: "1"` SHA-256 receipts with zero timestamps, hostnames, file paths, or execution settings (`--threads`/limits excluded, so receipts verify identically across thread counts).
- Browser workbench receipt download (`Download receipt (.json)`) and offline in-browser receipt verification panel (`Verify receipt`), byte-for-byte compatible with the `moonwater` CLI.

#### Expanded Layer-2 Deterministic Multi-Threading (ADR-0006)
- Expanded explicit `--threads <N>` deterministic intra-tool parallelism from 2 to **7 microtools** (`seq-kmer`, `seq-revcomp`, `seq-stats`, `seq-qual`, `seq-filter`, `vcf-stats`, `vcf-filter`), preserving bit-for-bit identical stdout and error precedence against `--threads 1` using pure Rust `std` under `#![forbid(unsafe_code)]`.

#### Differential Characterization, Python SDK, Benchmarks & Public Site Docs
- Real-tool differential characterization (`validation/differential/`, `docs/differential-characterization.md`): 24-case executable suite verified live against `seqkit v2.3.0`, `bedtools v2.31.1`, and `bcftools 1.19` (15 exact agreements, 9 explicitly documented deliberate divergences).
- Python SDK (`python/moonwater` v0.2.0): full 14-tool and 6-recipe parity including `run_multi`, `bed_intersect`, `vcf_bed_intersect`, `fastq_pair_check` (`FastqPairCheckResult`, `FastqFirstMismatch`), `receipt_path`, and `verify_receipt` (`ReceiptVerificationResult`, `StreamDigest`).
- Benchmark harness & unified Apple M1 measurements (`benchmarks/run_benchmarks.py`, `crates/*/moonwater-tool.json`): full 14-tool and 6-recipe coverage including `moonwater-abi-v2` multi-input WASM framing, 7-tool ADR-0006 `--threads` scaling sweeps, pure-Python stdlib baselines, ADR-0009 single-pass 1→3 fan-out vs. 3-pass sequential comparison, and 57 unified Apple M1 benchmark entries across all 14 microtools.
- Governance & public transparency on `moonwater.dev`: `CONSTITUTION.md` v0.5, `docs/roadmap.md`, all 9 Architecture Decision Records (`/about/decisions`), and the Differential Characterization report (`/about/validation/differential`) published directly on the site with zero private-repo dead links.

### Fixed
- Stabilized `moonwater-seq-kmer` `wasm32-wasip1` debug tests under Node V8 by using a compact synthetic input and `[1, 4]` thread matrix on `#[cfg(target_arch = "wasm32")]` while retaining full multi-batch stress coverage on native targets.

## [0.1.0] — 2026-12-09

Initial public experimental release of Project Moonwater: zero-dependency,
`#![forbid(unsafe_code)]`, dual-licensed (`MIT OR Apache-2.0`) Rust
bioinformatics microtools with explicit scientific contracts, portable native +
WASM + WASI builds, a unified CLI, a typed Python SDK, and a companion static
catalog with a local browser WebAssembly workbench.

> **Maturity & validation notice:** Every microtool and recipe in `v0.1.0` is
> labeled `experimental` with `scientificValidation: "not-provided"`. All
> microtools and curated recipes are cross-checked byte-for-byte against
> independent Python reference verifiers (`validation/`) on synthetic fixtures
> (component conformance only); whole-workflow scientific validation is not
> claimed.

### Added

#### Shared Zero-Dependency I/O Crates & WASM ABI
- `moonwater-seqio` (`crates/seqio`): streaming plain-text FASTA and four-line unwrapped FASTQ readers and writers (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater-bedio` (`crates/bedio`): streaming plain-text BED3+ reader and canonical BED3 writer (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater-vcfio` (`crates/vcfio`): streaming plain-text VCF 4.x header and record reader for native and WebAssembly targets (`0` external crates, `#![forbid(unsafe_code)]`).
- `moonwater-wasm-abi` (`crates/wasm-abi`): isolated `moonwater-abi-v1` linear-memory FFI boundary with zero host imports.

#### 11 Shipped Microtools & Browser WASM Wrappers
- **Sequence (`0` external crates):**
  - `moonwater.seq-detect` (`crates/seq-detect`, `crates/seq-detect-wasm`): $O(1)$-space leading-byte format and compression detector (`fasta`, `fastq`, `compressed` gzip/bzip2/xz/zstd, `empty`, `unknown`).
  - `moonwater.seq-stats` (`crates/seq-stats`, `crates/seq-stats-wasm`): exact FASTA/FASTQ summary statistics (`recordCount`, lengths, N50/L50, case-insensitive base counts, GC/called counts, explicit `null` on empty input).
  - `moonwater.seq-qual` (`crates/seq-qual`, `crates/seq-qual-wasm`): exact Phred+33 / Phred+64 FASTQ quality summary (`minQ`/`medianQ`/`maxQ`, `sumQ`, `q20Bases`/`q30Bases`, sparse `qHistogram`).
  - `moonwater.seq-filter` (`crates/seq-filter`, `crates/seq-filter-wasm`): streaming FASTA/FASTQ filter by exact length and `N`-base bounds with optional FASTA line wrapping.
  - `moonwater.seq-revcomp` (`crates/seq-revcomp`, `crates/seq-revcomp-wasm`): streaming DNA/RNA IUPAC reverse-complement with case preservation and lockstep FASTQ quality reversal.
  - `moonwater.seq-kmer` (`crates/seq-kmer`, `crates/seq-kmer-wasm`): exact 2-bit-packed DNA/RNA canonical and strand-specific $k$-mer counter ($1 \le k \le 31$, explicit `skip`/`reject` ambiguous-base policy, `minCount`).
- **Intervals (`0` external crates):**
  - `moonwater.bed-merge` (`crates/bed-merge`, `crates/bed-merge-wasm`): deterministic BED3+ interval sorter and merger (`distance: 0..=1_000_000_000`, ASCII chromosome order).
  - `moonwater.bed-stats` (`crates/bed-stats`, `crates/bed-stats-wasm`): genome-wide and per-chromosome BED3+ interval statistics (union `mergedBases`, `mergedIntervalCount`, discrete lower `medianLength`).
- **Variants (`0` external crates):**
  - `moonwater.vcf-filter` (`crates/vcf-filter`, `crates/vcf-filter-wasm`): streaming VCF 4.x variant filter by `PASS`, biallelic status, strict site `variantType`, exact arbitrary-precision decimal `minQual`, orthogonal `missingQualPolicy`, and exact `chrom` match.
  - `moonwater.vcf-stats` (`crates/vcf-stats`, `crates/vcf-stats-wasm`): streaming VCF 4.x genome-wide and per-chromosome variant statistics (SNPs, Ts/Tv, indels, MNPs, multiallelic, other, `PASS` counts, sample count).
- **Compression Boundary Adapter (ADR-0004):**
  - `moonwater.gzip-decompress` (`crates/gzip-decompress`, `crates/gzip-decompress-wasm`): streaming RFC 1952 single-member gzip, multi-member gzip, and BGZF decompressor (`flate2` `rust_backend` isolated to this adapter and CLI per [ADR-0004](docs/decisions/0004-gzip-decompression-adapter-dependency.md), bounded by `max_output_bytes`).

#### 5 Curated Multi-Step Recipes (`recipes/`)
- `recipes/filter-and-stats.json` (`seq-filter` → `seq-stats`, FASTA).
- `recipes/filter-revcomp-stats.json` (`seq-filter` → `seq-revcomp` → `seq-stats`, FASTA).
- `recipes/filter-and-kmer.json` (`seq-filter` → `seq-kmer`, FASTA).
- `recipes/bed-merge-and-stats.json` (`bed-merge` → `bed-stats`, BED3+).
- `recipes/vcf-filter-and-stats.json` (`vcf-filter` → `vcf-stats`, VCF 4.x).

#### Unified `moonwater` CLI, Concurrency Layers & Offline Vendoring
- `moonwater-cli` (`crates/cli`): schema-driven `list`, `describe`, `run`, `check-recipe`, `run-recipe`, `copy` (`--with-seqio`, `--with-bedio`, `--with-vcfio`, `--with-tests`), and offline `vendor` (`--list`, `--out`, `--force`) with structured JSON errors on stderr and stable exit codes (`0`/`1`/`2`/`3`/`4`).
- Explicit opt-in `--decompress gzip` I/O boundary flag on `run` and `run-recipe` (never auto-guessed; guarded by `--max-output-bytes`).
- **Layer 1 Concurrency ([ADR-0005](docs/decisions/0005-bounded-edge-pipes-and-backpressure.md)):** in-process concurrent recipe execution over bounded recycled-chunk edge pipes with blocking backpressure and zero intermediate temp files.
- **Layer 2 Concurrency ([ADR-0006](docs/decisions/0006-deterministic-intra-tool-parallelism.md)):** explicit `--threads <N>` execution setting (`N >= 1`, default `1`, never auto-detects host CPU count) in `seq-kmer`, `seq-revcomp`, and recipes using only Rust `std` under `#![forbid(unsafe_code)]` with bit-for-bit identical output to `--threads 1`.
- Ready-to-load coding-agent skill at `skills/moonwater/SKILL.md`.

#### Zero-Dependency Typed Python SDK (`python/`)
- `python/moonwater`: pure Python 3.10+ stdlib-only, PEP 561 typed subprocess wrapper over `moonwater` covering all 11 microtools, all 5 curated recipes, `decompress="gzip"`, `ExecLimits` (including `threads`), `vendor`, explicit `None` preservation, and typed contract exceptions, backed by a stdlib `unittest` suite (`python/tests/`).

#### Companion Static Catalog, WASM Workbench & Live Recipe Runner (`web/`)
- Searchable static Vite + React + TypeScript catalog of all 11 versioned tool contracts and 5 curated recipes with an inspectable **Source** tab, isolated Web Worker WASM workbench, live browser recipe runner, and automated catalog sealing (`scripts/seal-catalog.mjs`).

#### Benchmarks, Verification & Supply-Chain Protections
- Reproducible zero-dependency benchmark harness (`benchmarks/run_benchmarks.py`, `benchmarks/wasm_bench.mjs`) measuring native CLIs, ADR-0005 recipe execution strategies, ADR-0006 `--threads` scaling with SHA-256 verification, and WASM compile/copy/execute breakdowns—with unified Apple M1 (`rustc 1.97.0`) `standard` benchmarks sealed across all 11 tool manifests.
- Zero-dependency atomic manifest updater (`scripts/apply-benchmarks.py`) with strict catalog-schema validation (`--dry-run`, `--check`, `--tools`, `--require-all`).
- Constitution Article 10 dependency boundary guard (`scripts/ci/check-deps.py`), Node `wasm32-wasip1` test runner (`scripts/wasi-runner.mjs`), independent Python reference verifiers (`validation/`), SHA-pinned GitHub Actions workflows, and automated native CLI release tarballs + `SHA256SUMS.txt` (`.github/workflows/release.yml`).

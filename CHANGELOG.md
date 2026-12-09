# Changelog

All notable changes to Project Moonwater are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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

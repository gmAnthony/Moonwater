# Project Moonwater

Clean, zero-dependency, portable bioinformatics microtools in Rust—with explicit
scientific contracts, verifiable conformance evidence, and a companion static
catalog with a local WebAssembly workbench at
[gmanthony.github.io/Moonwater](https://gmanthony.github.io/Moonwater/).

Moonwater follows a `shadcn/ui`-inspired model for scientific code: core
microtools are small, self-contained, `#![forbid(unsafe_code)]`, dual-licensed
`MIT OR Apache-2.0`, and designed to be audited line by line, copied directly
into your own codebase, or adopted independently as crates, CLI tools, Python
bindings, or WASM modules.

## Project status (`v0.1.0` experimental release)

All 11 shipped microtools and 5 curated recipes carry maturity `experimental`
and `scientificValidation: "not-provided"` (component conformance is verified
byte-for-byte against independent Python reference implementations on synthetic
fixtures; whole-workflow scientific validation is not claimed):

- **Shared plumbing (0 external dependencies)**:
  - [`crates/seqio`](crates/seqio/README.md): streaming plain-text FASTA and FASTQ readers and writers.
  - [`crates/bedio`](crates/bedio/README.md): streaming plain-text BED3+ reading and canonical BED3 writing.
  - [`crates/vcfio`](crates/vcfio/README.md): streaming plain-text VCF 4.x reading for native and WebAssembly targets.
  - `crates/wasm-abi`: isolates the `moonwater-abi-v1` linear-memory FFI boundary (zero host imports).
- **11 experimental microtools across 4 domains**:
  - **Sequence** (`crates/seq-*`, 0 external dependencies):
    - [`crates/seq-detect`](crates/seq-detect/README.md) (`moonwater.seq-detect` v0.1.0): exact $O(1)$-space leading-byte format detector (`fasta`, `fastq`, `compressed` gzip/bzip2/xz/zstd, `empty`, `unknown`; pure Rust `std`, zero dependencies).
    - [`crates/seq-filter`](crates/seq-filter/README.md) (`moonwater.seq-filter` v0.1.0): exact $O(1)$-record-memory streaming FASTA/FASTQ filter (`minLength`, `maxLength`, `maxNBases`, `lineWidth`).
    - [`crates/seq-kmer`](crates/seq-kmer/README.md) (`moonwater.seq-kmer` v0.1.0): exact 2-bit-packed DNA/RNA canonical $k$-mer counter ($1 \le k \le 31$, explicit `skip`/`reject` ambiguous-base policy, `minCount`, optional deterministic `--threads <N>`).
    - [`crates/seq-qual`](crates/seq-qual/README.md) (`moonwater.seq-qual` v0.1.0): exact $O(1)$-record-memory streaming Phred33/Phred64 FASTQ quality summary (`minQ`/`medianQ`/`maxQ`, `sumQ`, `q20Bases`/`q30Bases`, sparse `qHistogram`).
    - [`crates/seq-revcomp`](crates/seq-revcomp/README.md) (`moonwater.seq-revcomp` v0.1.0): exact $O(1)$-record-memory streaming DNA/RNA IUPAC reverse-complement with case preservation, lockstep FASTQ quality reversal, and optional deterministic `--threads <N>`.
    - [`crates/seq-stats`](crates/seq-stats/README.md) (`moonwater.seq-stats` v0.1.0): exact streaming FASTA/FASTQ summary statistics (`recordCount`, lengths, N50/L50, base counts).
  - **Intervals** (`crates/bed-*`, 0 external dependencies):
    - [`crates/bed-merge`](crates/bed-merge/README.md) (`moonwater.bed-merge` v0.1.0): exact deterministic BED3+ interval sorter and merger (`distance: 0..=1_000_000_000`, ASCII chromosome order).
    - [`crates/bed-stats`](crates/bed-stats/README.md) (`moonwater.bed-stats` v0.1.0): exact genome-wide and per-chromosome BED3+ interval statistics (`intervalCount`, `totalBases`, union `mergedBases`, `mergedIntervalCount`, `minLength`, exact discrete lower `medianLength`, `maxLength`).
  - **Variants** (`crates/vcf-*`, 0 external dependencies):
    - [`crates/vcf-filter`](crates/vcf-filter/README.md) (`moonwater.vcf-filter` v0.1.0): exact $O(H + L_{\max})$-space streaming plain-text VCF 4.x record filter (`passOnly`, `biallelicOnly`, strict site `variantType`, exact arbitrary-precision decimal `minQual`, orthogonal `missingQualPolicy`, exact `chrom` match).
    - [`crates/vcf-stats`](crates/vcf-stats/README.md) (`moonwater.vcf-stats` v0.1.0): exact $O(L_{\max} + C)$-space streaming VCF 4.x variant summary statistics (`sampleCount`, `recordCount`, `passCount`, `snpCount`, `tsCount`, `tvCount`, `indelCount`, `mnpCount`, `multiallelicCount`, `otherCount`, and ASCII-sorted per-chromosome breakdowns).
  - **Compression boundary adapter**:
    - [`crates/gzip-decompress`](crates/gzip-decompress/README.md) (`moonwater.gzip-decompress` v0.1.0): exact streaming RFC 1952 single-member gzip, multi-member gzip, and BGZF decompression boundary adapter (`flate2` `rust_backend`, recorded in [ADR-0004](docs/decisions/0004-gzip-decompression-adapter-dependency.md); scientific-core crates remain strictly 0 external dependencies).
- **5 curated multi-step recipes**:
  - [`recipes/filter-and-stats.json`](recipes/filter-and-stats.json) (`seq-filter` → `seq-stats`)
  - [`recipes/filter-revcomp-stats.json`](recipes/filter-revcomp-stats.json) (`seq-filter` → `seq-revcomp` → `seq-stats`)
  - [`recipes/filter-and-kmer.json`](recipes/filter-and-kmer.json) (`seq-filter` → `seq-kmer`)
  - [`recipes/bed-merge-and-stats.json`](recipes/bed-merge-and-stats.json) (`bed-merge` → `bed-stats`)
  - [`recipes/vcf-filter-and-stats.json`](recipes/vcf-filter-and-stats.json) (`vcf-filter` → `vcf-stats`)
  - Verified across native CLI, `wasm32-wasip1`, browser WASM builds, and independent Python reference scripts under [`validation/`](validation/).
- **Agent-first unified CLI, concurrency layers, opt-in decompression & skill**:
  - [`crates/cli`](crates/cli/README.md) (`moonwater`): single binary for machine-readable discovery (`list --json`, `describe --json`), exact JSON-config execution (`run --config`), in-process recipe validation/execution (`check-recipe`, `run-recipe`), explicit opt-in `--decompress gzip` at the I/O boundary (never auto-guessed; bounded by `--max-output-bytes`), offline source copying (`copy --to --with-seqio --with-bedio --with-vcfio --with-tests`), and ready-to-compile standalone vendoring (`vendor --list`, `vendor <tool-id> --out <dir>`), with structured JSON errors on stderr and contract exit codes (`0`/`1`/`2`/`3`/`4`).
  - **Layer 1 bounded streaming edge pipes ([ADR-0005](docs/decisions/0005-bounded-edge-pipes-and-backpressure.md))**: `moonwater run-recipe` streams concurrent recipe stages in-process across fixed-capacity recycled-chunk pipes with blocking backpressure and zero intermediate temp files.
  - **Layer 2 deterministic intra-tool parallelism ([ADR-0006](docs/decisions/0006-deterministic-intra-tool-parallelism.md))**: explicit `--threads <N>` execution setting (`N >= 1`, default `1`; never auto-detects host CPU count) in `moonwater.seq-kmer`, `moonwater.seq-revcomp`, and recipes containing them, implemented with pure Rust `std` under `#![forbid(unsafe_code)]` with bit-for-bit identical output to `--threads 1`.
  - [`skills/moonwater/SKILL.md`](skills/moonwater/SKILL.md): ready-to-load agent skill for deterministic tool discovery, invocation, recipe verification, and source copying.
- **Zero-dependency typed Python SDK**: [`python/`](python/README.md)
  (`python/moonwater`) provides a Python 3.10+ stdlib-only, PEP 561 typed
  subprocess client covering all 11 microtools, all 5 recipes, explicit
  `decompress="gzip"`, `ExecLimits` (including `threads`), `vendor`, and
  structured contract exceptions without duplicating scientific code in Python.
- **Companion catalog & local WASM workbench**: [`web/`](web/README.md)
  (published live at
  [gmanthony.github.io/Moonwater](https://gmanthony.github.io/Moonwater/)) is a
  searchable static catalog of all 11 versioned tool contracts and 5 curated
  recipes with an inspectable **Source** tab, an isolated worker-based WASM
  workbench, and a live browser recipe runner. `scripts/seal-catalog.mjs`
  auto-discovers per-tool manifests (`crates/*/moonwater-tool.json`) and
  curated recipes (`recipes/*.json`), verifying compiled WASM modules against
  independent goldens when sealing the catalog. No tool is marked `released` or
  scientifically validated yet.

## Governance and documentation

- [CONSTITUTION.md](CONSTITUTION.md) — governing design policy, priorities,
  scientific evidence standards, dependency rules, and licensing
- [CHANGELOG.md](CHANGELOG.md) — release history and `v0.1.0` summary
- [docs/catalog-specification.md](docs/catalog-specification.md) — companion
  catalog website and WASM workbench specification
- [docs/agentic-development.md](docs/agentic-development.md) — task lifecycle,
  validation gates, and human/agent authority boundaries
- [AGENTS.md](AGENTS.md) — short working instructions for coding agents
- [skills/moonwater/SKILL.md](skills/moonwater/SKILL.md) — agent skill for
  using Moonwater microtools via the `moonwater` CLI
- [docs/decisions/](docs/decisions/) — recorded maintainer architecture,
  scientific, licensing, concurrency, and dependency decisions (`ADR-0001`–`ADR-0006`)

## Repository layout

| Path | Role |
| --- | --- |
| `crates/` | Cargo workspace for all 11 Rust microtools, 11 WASM wrappers, shared plumbing (`seqio`, `bedio`, `vcfio`, `wasm-abi`), optional I/O adapter (`gzip-decompress`), and unified `moonwater` CLI (`cli`) |
| `recipes/` | 5 curated multi-step recipe manifests (`bed-merge-and-stats.json`, `filter-and-stats.json`, `filter-revcomp-stats.json`, `filter-and-kmer.json`, `vcf-filter-and-stats.json`) |
| `python/` | Zero-dependency typed Python 3.10+ SDK (`python/moonwater`) and stdlib `unittest` conformance suite |
| `validation/` | Independent Python reference verifiers cross-checking microtools and recipes byte-for-byte |
| `benchmarks/` | Reproducible zero-dependency native, ADR-0005 recipe, ADR-0006 `--threads`, and WebAssembly benchmark harness (`run_benchmarks.py`, `wasm_bench.mjs`) |
| `skills/` | Agent skills (`skills/moonwater/SKILL.md`) for deterministic CLI and copy-paste adoption |
| `calibration/` | Development-only `calibration-abi-v1` WASM fixture module (excluded from the workspace so its lockfile and output path stay isolated) |
| `web/` | Static Vite + React + TypeScript catalog, WASM workbench, and live recipe runner (see [`web/README.md`](web/README.md)) |
| `scripts/` | Catalog sealing (`seal-catalog.mjs`), atomic benchmark updater (`apply-benchmarks.py`), Node WASI test runner (`wasi-runner.mjs`), dependency guard (`scripts/ci/check-deps.py`), and CI scripts (`scripts/ci/rust.sh`) |
| `docs/` | Specifications, development guide, and Architecture Decision Records (`ADR-0001`–`ADR-0006`) |

## Commands

From the repository root, with Rust, Python 3.10+, and Node 22:

### Rust workspace & calibration module

```bash
python3 scripts/ci/check-deps.py
scripts/ci/rust.sh fmt
scripts/ci/rust.sh clippy
scripts/ci/rust.sh test
scripts/ci/rust.sh wasm

# Run workspace tests on 32-bit WASI under Node's built-in WASI runtime
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 --workspace
```

### Python SDK

```bash
cargo build --locked -p moonwater-cli --bin moonwater
PYTHONPATH=python MOONWATER_BIN="$PWD/target/debug/moonwater" \
  python3 -m unittest discover -s python/tests -v
```

### Vendoring microtools & prebuilt CLI binaries

Prebuilt native `moonwater` CLI archives (`x86_64-unknown-linux-gnu` and
`aarch64-apple-darwin`, with `SHA256SUMS.txt`) are published on GitHub Releases
by [`.github/workflows/release.yml`](.github/workflows/release.yml) on `v*`
tags (and can be dry-run via `workflow_dispatch`). From any standalone
`moonwater` binary, you can vendor zero-dependency Rust source offline into
your own project:

```bash
# List vendoreable tools and exact emitted files
moonwater vendor --list

# Pure-std tool: emits seq_detect.rs (verbatim) + README.md
moonwater vendor moonwater.seq-detect --out ./vendor/moonwater

# seqio / bedio / vcfio-backed tools: emit standalone Cargo path crates (0 external crates)
moonwater vendor moonwater.vcf-filter --out ./vendor/moonwater
cargo test --manifest-path ./vendor/moonwater/moonwater-vcf-filter/Cargo.toml
```

### Benchmarks & same-machine catalog updates

```bash
# Measure all 11 tools on one quiet local machine and atomically update tool manifests
python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local-standard.json \
  && python3 scripts/apply-benchmarks.py --require-all benchmarks/results/local-standard.json
```

See [`benchmarks/README.md`](benchmarks/README.md) for presets, ADR-0005
recipe comparisons, ADR-0006 `--threads` scaling sweeps, and WASM measurements.

### Catalog website

```bash
npm install --prefix web
npm run seal        # Rewrites web/public/catalog/ and the e2e test catalog; do not hand-edit
npm test
npm run lint
npm run dev
npm run build
npm run test:e2e
```

See [`web/README.md`](web/README.md) for catalog fixtures, Content Security
Policy headers (`web/deploy-headers.txt`), tested browser matrix, and privacy
details.

## License

Core Moonwater microtools and `calibration/` are dual-licensed under
`MIT OR Apache-2.0` (see
[ADR-0001](docs/decisions/0001-licensing-source-model-and-first-tool.md) and
[CONSTITUTION.md](CONSTITUTION.md), Article 11).

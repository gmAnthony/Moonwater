# Project Moonwater

Clean, zero-dependency, portable bioinformatics microtools in Rust—with explicit
scientific contracts, verifiable conformance evidence, and a companion static
catalog with a local WebAssembly workbench.

Moonwater follows a `shadcn/ui`-inspired model for scientific code: core
microtools are small, self-contained, `#![forbid(unsafe_code)]`, dual-licensed
`MIT OR Apache-2.0`, and designed to be audited line by line, copied directly
into your own codebase, or adopted independently as crates, CLI tools, or WASM
modules.

## Project status

Moonwater is in early development:

- **Shared plumbing**: [`crates/seqio`](crates/seqio/README.md) provides
  zero-dependency streaming FASTA and FASTQ readers and writers for native and
  WebAssembly targets, and `crates/wasm-abi` isolates the `moonwater-abi-v1`
  linear-memory FFI boundary.
- **First experimental microtool**: [`crates/seq-stats`](crates/seq-stats/README.md)
  (`moonwater.seq-stats` v0.1.0) computes exact FASTA/FASTQ summary statistics
  (record count, lengths, N50/L50, and case-insensitive base counts) with zero
  external dependencies and `#![forbid(unsafe_code)]`, verified across native,
  `wasm32-wasip1`, browser WASM, and an independent Python reference
  ([`validation/seq-stats/verify_reference.py`](validation/seq-stats/verify_reference.py)).
- **Companion catalog & workbench**: [`web/`](web/README.md) is a searchable
  catalog of versioned tool contracts with an inspectable **Source** tab and an
  isolated worker-based WASM workbench. The current development snapshot
  (`dev-2026-12-07`) includes `moonwater.seq-stats` v0.1.0 (`experimental`)
  alongside the labeled development fixtures and [`calibration/`](calibration/README.md);
  no tool is marked `released` or scientifically validated yet.

## Governance and documentation

- [CONSTITUTION.md](CONSTITUTION.md) — governing design policy, priorities,
  scientific evidence standards, dependency rules, and licensing
- [docs/catalog-specification.md](docs/catalog-specification.md) — companion
  catalog website and WASM workbench specification
- [docs/agentic-development.md](docs/agentic-development.md) — task lifecycle,
  validation gates, and human/agent authority boundaries
- [AGENTS.md](AGENTS.md) — short working instructions for coding agents
- [docs/decisions/](docs/decisions/) — recorded maintainer architecture,
  scientific, licensing, and dependency decisions

## Repository layout

| Path | Role |
| --- | --- |
| `crates/` | Cargo workspace for Moonwater's Rust microtools and shared plumbing (starts with `crates/seqio`) |
| `calibration/` | Development-only `calibration-abi-v1` WASM fixture module (excluded from the workspace so its lockfile and output path stay isolated) |
| `web/` | Static Vite + React + TypeScript catalog and WASM workbench (see [`web/README.md`](web/README.md)) |
| `scripts/` | Catalog sealing (`seal-catalog.mjs`), Node WASI test runner (`wasi-runner.mjs`), and CI scripts (`scripts/ci/rust.sh`) |
| `docs/` | Specifications, development guide, and decision records |

## Commands

From the repository root, with Rust and Node 22:

### Rust workspace & calibration module

```bash
scripts/ci/rust.sh fmt
scripts/ci/rust.sh clippy
scripts/ci/rust.sh test
scripts/ci/rust.sh wasm

# Run workspace tests on 32-bit WASI under Node's built-in WASI runtime
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 --workspace
```

### Catalog website

```bash
npm install --prefix web
npm run seal        # Rewrites web/public/catalog/ from compiled WASM + fixtures; do not hand-edit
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

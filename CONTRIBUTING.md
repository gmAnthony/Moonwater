# Contributing to Project Moonwater

Thank you for your interest in Project Moonwater! Before opening a pull request, please read [CONSTITUTION.md](CONSTITUTION.md), [docs/roadmap.md](docs/roadmap.md), and [docs/agentic-development.md](docs/agentic-development.md).

Moonwater is an **open-source, curated-maintenance** project (`MIT OR Apache-2.0`). We optimize for auditability, deterministic correctness, portability, and long-term maintainability over rapid feature sprawl.

## Core Principles for Contributions

1. **Explicit, approved contracts first:** Every new microtool, ABI extension, or semantic contract change starts with an explicit written specification (`specs/tools/` or `specs/types/`) and maintainer approval before implementation. Never silently guess scientific semantics, rounding rules, or tie-breaking behavior.
2. **Zero external dependencies in scientific cores (Constitution Article 10):** Shipped scientific-core crates must have **zero** external Cargo dependencies (`scripts/ci/check-deps.py` enforces this in CI). Any new external dependency—even in an optional adapter or build harness—requires an approved ADR.
3. **`#![forbid(unsafe_code)]` (Constitution Article 11):** All scientific-core crates and CLI modules forbid `unsafe`. The single reviewed `unsafe` WebAssembly linear-memory FFI boundary lives in `crates/wasm-abi`.
4. **Scientific config vs. execution settings (Constitution Articles 4 & 5):** Execution settings (`--threads`, `chunkBytes`, `navigator.deviceMemory`, buffer limits, timeouts) must never alter scientific outputs or ADR-0008 provenance receipts.
5. **Respectful ecosystem scope (Three-Tier Rewrite Policy):** See [docs/roadmap.md](docs/roadmap.md). We build clean, auditable, copy-pasteable microtools and streaming primitives—we do **not** accept drive-by rewrites of empirically calibrated aligners or variant callers (`BWA-MEM`, `Minimap2`, `GATK HaplotypeCaller`, `Mutect2`, `DeepVariant`) without upstream collaboration or dedicated biological validation ownership.
6. **Honest evidence (Constitution Article 2):** Never claim clinical or biological validation (`scientificValidation: "not-provided"`), untested target support, or unmeasured benchmarks. Do not edit existing golden fixtures, tolerances, or CI gates to make a failing implementation pass.
7. **Never attach PHI or patient data:** Use synthetic fixtures or scrub reproducers locally with `moonwater redact` before posting issues or PRs.

## Local Verification

Run the checks relevant to your change from the repository root before opening a PR:

```bash
# Dependency boundary guard (Constitution Article 10)
python3 scripts/ci/check-deps.py

# Rust formatting, linting, native tests, and release WASM build
scripts/ci/rust.sh fmt
scripts/ci/rust.sh clippy
scripts/ci/rust.sh test
scripts/ci/rust.sh wasm

# Re-seal static catalog (requires pinned rustc from .github/workflows/ci.yml)
node scripts/seal-catalog.mjs

# WASI portability tests
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 --workspace --locked

# Zero-dependency Python SDK & packaging tests
MOONWATER_BIN="$PWD/target/debug/moonwater" PYTHONPATH="$PWD/python" \
  python3 -m unittest discover -s python/tests -v

# Embeddable @moonwater/wasm SDK build & Node 22 tests
web/node_modules/.bin/tsc -p packages/moonwater-wasm/tsconfig.json
node --test packages/moonwater-wasm/test/*.test.mjs

# Companion web catalog lint, unit tests, build, and Playwright Chrome E2E
npm --prefix web run lint
npm --prefix web test
npm --prefix web run build
npm --prefix web run test:e2e
```

## Licensing of Contributions

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Project Moonwater shall be dual-licensed under **`MIT OR Apache-2.0`** ([LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)), as defined in Section 5 of the Apache-2.0 license, without any additional terms or conditions.

# Project Moonwater Agent Instructions

Read [CONSTITUTION.md](CONSTITUTION.md), [docs/agentic-development.md](docs/agentic-development.md), and [docs/catalog-specification.md](docs/catalog-specification.md) before making non-trivial changes.

## Core rules

- Implement only work with an explicit, approved contract. Never silently guess scientific semantics, tolerances, tie-breaking rules, or reference disagreements—surface them for human decision.
- Keep shipped scientific-core crates zero-dependency, `#![forbid(unsafe_code)]`, portable (`native` + `wasm32-unknown-unknown` + `wasm32-wasip1`), offline, and cleanly written so users can inspect and copy-paste them directly (`shadcn/ui` style).
- Any new dependency (including optional adapters, build tools, or test harnesses) requires a recorded maintainer decision under Constitution Article 10. Only propose one when clean in-house replication exceeds a few days of focused work or involves specialized/high-risk machinery.
- Distinguish scientific configuration from execution settings (timeouts, buffer limits, threads). Never let environment variables, clocks, or platform defaults silently change scientific results.
- Do not edit protected contracts, goldens, tolerances, reference pins, licenses, or CI gates to make an implementation pass. Propose protected changes separately with evidence.
- Never claim scientific validation, untested browser/target support, or unmeasured benchmarks. Report exact commands run and actual results honestly.
- Include the Moonwater provenance header (tool ID, version, contract, `MIT OR Apache-2.0` license, and modification disclaimer) in copyable microtool source files.

## Website

Changes under `web/` follow [docs/design-system.md](docs/design-system.md): tokens, type, layout, the water flourish, and how terse UI copy should be.

## Verification commands

Run the checks relevant to your change from the repository root:

```bash
scripts/ci/rust.sh fmt
scripts/ci/rust.sh clippy
scripts/ci/rust.sh test
scripts/ci/rust.sh wasm
CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs" \
  cargo test --target wasm32-wasip1 --workspace
npm run lint
npm test
npm run build
npm run test:e2e
```

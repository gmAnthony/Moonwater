# ADR-0021: `v1.4.0` Zero-Friction Installation, CLI Ergonomics, Browser Streaming File Sinks, and `v1.5.0` Pre-Flight QC Subworkflows & IQ/OQ Templates

- **Date:** 2026-12-20
- **Status:** Proposed (Pending maintainer review & merge)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `python/`, `scripts/packaging/`, `scripts/build-offline-bundle.mjs`, `.github/workflows/{publish-python,release}.yml`, `crates/cli/src/{doctor,lib,main}.rs`, `web/src/workbench/{adapter,calibration.worker,useWorkbench}.ts`, `web/src/components/{cli-command-model,CliCommandSnippet,qc-summary-model,QcSummaryCard}.*`, `web/src/pages/{ToolPage,RecipePages,roadmapTracks}.*`, `examples/workflows/`, `validation/tier2b/`, `docs/{distribution,roadmap}.md`, `README.md`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), and 12 (Versioning & Human Authority)

## 1. Context

With the 42-tool / 32-streaming-WASM `v1.3.0` catalog sealed ([ADR-0019](0019-clinical-and-cohort-plumbing-primitives.md), [ADR-0020](0020-streaming-memory-hardening-and-opfs-sinks.md)), the post-`v1.3.0` new-tool freeze is active. The remaining friction for researchers, clinicians, LMIC laboratory teams, and AI agents is adoption and last-mile ergonomics:

1. **Installation friction:** `pip install moonwater` previously distributed only a pure-Python wrapper requiring a separately installed `moonwater` executable; prebuilt releases covered only Linux `x86_64` and macOS `arm64` (omitting Windows `x86_64` and Linux `aarch64`); and there was no single-command checksum-verifying installer or automated Homebrew tap sync.
2. **CLI first-run ergonomics:** While machine-readable `moonwater run --config <JSON>` and [ADR-0010](0010-error-contract-v2.md) JSON diagnostics serve agents well, human operators lacked `--version`, a privacy-safe offline `moonwater doctor` self-check, `--echo-config` visibility, trailing positional `[FILE]` support, and concise explicit single-file shortcuts.
3. **Browser workbench last-mile UX:** `@moonwater/wasm` supported streaming output sinks ([ADR-0020](0020-streaming-memory-hardening-and-opfs-sinks.md)), but the `moonwater.dev` workbench still accumulated transformed outputs in memory, lacked live copy-paste equivalent CLI snippets, and rendered raw JSON without a printable contract-only QC summary view.
4. **Pipeline drop-in & IQ/OQ reporting:** Clinical and production teams needed ready-to-include Pre-Flight QC subworkflows across Nextflow (`nf-core`), Snakemake, and WDL, and an AMP/CAP/ISO 20397-2 IQ/OQ/PQ traceability matrix covering all 42 tools and 16 curated recipes.

## 2. Decisions

### 2.1 Non-Negotiable Guardrails

- **New-tool freeze preserved:** Zero new scientific microtools, and zero modifications to any of the 42 sealed microtool crates, `recipes/*.json`, or sealed catalog artifacts (`web/public/catalog/**`).
- **Zero new external dependencies (Article 10):** `Cargo.lock`, `python/pyproject.toml` (`dependencies = []`), and `web/package.json` add zero external dependencies. Even `scripts/packaging/build-python-wheel.py` uses Python stdlib only (`tomllib`, `zipfile`, `hashlib`, `base64`, `csv`).
- **No silent format guessing or invented clinical thresholds (Articles 2 & 4):** Shortcuts with multiple formats (`seq-stats`, `gff-stats`) require explicit `--format`, decompression remains strictly opt-in (`--decompress gzip`), and browser QC summary cards render strictly contract-reported fields and verdicts with `scientificValidation: "not-provided"`.
- **`#![forbid(unsafe_code)]` & `wasm32-wasip1` portability:** All `crates/cli` additions avoid `std::os::unix`, `libc`, wall-clock timestamps, hostnames, and environment dumps.

### 2.2 Five Parallel Pillars

1. **Self-Contained `pip install moonwater` Platform Wheels (`v1.4.0` #1):**
   - Add `[project.scripts] moonwater = "moonwater._cli_entry:main"` and `python/moonwater/__main__.py` while keeping `dependencies = []`.
   - Build platform wheels (`manylinux_2_28_x86_64`, `manylinux_2_28_aarch64`, `macosx_11_0_arm64`, `win_amd64`) via stdlib `scripts/packaging/build-python-wheel.py` with `Root-Is-Purelib: false`, `0o100755` POSIX permissions on `moonwater/_bin/moonwater`, Core Metadata 2.4 (`MIT OR Apache-2.0`), and exact PEP 427 `RECORD` digests.
   - Update `resolve_binary()` precedence to: explicit `binary` -> `MOONWATER_BIN` -> bundled `moonwater/_bin/moonwater[.exe]` -> native `moonwater` on `PATH` skipping console-script wrappers containing `b"moonwater._cli_entry"` (checked across the first and last 8 KiB to handle Windows `.exe` launchers and prevent infinite self-recursion on `sdist` installs).
   - Expand `.github/workflows/publish-python.yml` to build, venv-smoke-test, and publish all 4 platform wheels plus the pure-Python `sdist` via PyPI OIDC Trusted Publishing. *(Linux wheels built on `ubuntu-24.04` / `ubuntu-24.04-arm` carry `manylinux_2_28_*` tags; glibc 2.28 symbol compatibility should be verified on a real CI release run or built in a `manylinux_2_28` container if older glibc targets are required.)*

2. **4-Target Release Matrix, Checksum-Verifying Installers & Multi-Arch Homebrew Tap (`v1.4.0` #2):**
   - Expand `.github/workflows/release.yml` to build and verify archives and LMIC air-gapped offline bundles across all 4 targets: `x86_64-unknown-linux-gnu` (`.tar.gz`), `aarch64-unknown-linux-gnu` (`.tar.gz`), `aarch64-apple-darwin` (`.tar.gz`), and `x86_64-pc-windows-msvc` (`.zip`).
   - Add `scripts/packaging/verify-offline.ps1` and deterministic `.zip` + `bin/moonwater.exe` support to `scripts/build-offline-bundle.mjs`.
   - Ship zero-telemetry fail-closed installers `scripts/packaging/install.sh` and `scripts/packaging/install.ps1` supporting `--version`, `--install-dir`, `--repo`, and `--base-url` (including `file://` for offline testing), verifying `SHA256SUMS.txt` strictly **before** extracting or touching `--install-dir`.
   - Extend `scripts/packaging/render-homebrew.py` with `aarch64-unknown-linux-gnu` (`--require-linux-arm64`) emitting both `on_arm` and `on_intel` inside `on_linux` (keeping backwards-compatible 2-target rendering when absent and flag omitted), and add a secret-gated `HOMEBREW_TAP_TOKEN` sync to `gmAnthony/homebrew-tap` on `v*` tags.

3. **Human-Friendly CLI Ergonomics (`v1.4.0` #4):**
   - Add `moonwater --version` / `-V` / `version`.
   - Add offline, privacy-safe `moonwater doctor [--json]` (`crates/cli/src/doctor.rs`) verifying (a) all built-in tool manifests and `resolvedDefaults`, (b) NIST FIPS 180-4 SHA-256 test vectors, and (c) an in-memory `moonwater.seq-stats@1.0.0` execution and [ADR-0008](0008-self-certifying-provenance-receipts.md) receipt round-trip.
   - Add `--echo-config` (emitting canonical resolved config on `stderr` in JSON or text without altering `stdout`, receipts, or exit codes) and a single trailing positional `[FILE]` option on `moonwater run` (rejected on multi-input tools or when combined with `--input`/`--input-port`).
   - Add 6 explicit, zero-guessing single-file shortcut subcommands sharing the exact `run_tool` + receipt execution path (`seq-stats --format`, `bam-stats`, `vcf-stats`, `bed-stats`, `gff-stats --format`, `seq-detect`), exposing only schema-verified flags (`--include-sv-breakdown` on `vcf-stats`, `--require-bgzf-eof` on `bam-stats`).

4. **`moonwater.dev` Streaming Disk Sinks, Live CLI Snippets & Printable QC Summary Cards (`v1.4.0` #3):**
   - Add `onOutputChunk` backpressure streaming to `executeStream` in `web/src/workbench/adapter.ts` (avoiding `outputChunks` heap retention while preserving `IncrementalSha256` and bounded preview copies), wire transferable ACK-paced `output-chunk` / `output-chunk-ack` messaging between `calibration.worker.ts` and `useWorkbench.ts`, abort partial writable streams on error/cancel/timeout, and expose `"Stream output to disk"` on `ToolPage.tsx` where `window.showSaveFilePicker` is supported (leaving `"Run example"` untouched for existing E2E selectors).
   - Add pure `cli-command-model.ts` + `<CliCommandSnippet />` generating POSIX-escaped `moonwater run` / `moonwater run-recipe` commands reflecting live config, ports, and opt-in gzip flags on `ToolPage.tsx` and `RecipePages.tsx`.
   - Add pure `qc-summary-model.ts` + printable `<QcSummaryCard />` summarizing contract-reported metrics for all 12 QC reducers and QC recipe bundles with zero invented clinical/biological thresholds and a mandatory `Scientific validation: not-provided` provenance footer.

5. **Pre-Flight QC Workflow Subworkflows & AMP/CAP/ISO 20397-2 IQ/OQ Templates (`v1.5.0` #3):**
   - Add drop-in Pre-Flight QC subworkflows (`fastq-pair-check`, `fastq-qc-bundle`, `bam-stats` + `bam-depth`, `clinical-panel-vcf-qc`, each with offline `verify-receipt`) in `examples/workflows/nextflow/subworkflows/moonwater/preflight_qc/main.nf`, `examples/workflows/snakemake/preflight_qc.smk`, and `examples/workflows/wdl/moonwater_preflight_qc.wdl`.
   - Extend `examples/workflows/test_workflows.py` to validate tool and recipe references dynamically against all 42 tools and 16 recipes and run native end-to-end Pre-Flight QC verification via `--cli-bin`.
   - Enhance `validation/tier2b/run_conformance.py --report-md` with an **AMP / CAP NGS Dry-Bench / ISO 20397-2 Qualification Traceability Matrix** (IQ, OQ, and explicitly laboratory-owned Tier 3 PQ) and a **Curated Recipe Verification Matrix** alongside the 42-tool matrix, covered by `validation/tier2b/test_iq_oq_report.py`.

## 3. Consequences & Honest Verification Limits

- **Zero drift in scientific semantics:** All 42 sealed microtools, 16 curated recipes, and [ADR-0008](0008-self-certifying-provenance-receipts.md) receipt schemas remain byte-for-byte identical.
- **Deferred / awaiting release verification:** Real CI execution on `ubuntu-24.04-arm`, `macos-15`, and `windows-2022` (including `pwsh` execution of `verify-offline.ps1` / `install.ps1` and PyPI OIDC wheel publishing) happens on release runs; live `> 1 GiB` Chrome `showSaveFilePicker` benchmarking and the `v1.5.0` public real-data corpus burn-in + `0.1.0 -> 1.0.0` graduation wave remain open exit criteria.

# ADR-0024: `v1.7.0` Full-Catalog `1.0.0` Freeze, Streaming Compiled Browser WASM, OPFS Recipe Runner, and Composite GitHub Action

- **Date:** 2026-12-20
- **Status:** Accepted (explicit human maintainer Gate 6 sign-off under Constitution Article 12 for `moonwater.mlp-infer` and both Nanopore recipes, conditional on the soak suite passing Gates 1–5 with zero defects)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/mlp-infer{,-wasm}/`, `recipes/{nanopore-intraoperative-methylation-step,nanopore-methylation-to-mlp-infer}.json`, `crates/bcfio/`, `crates/cli/`, `web/`, `action.yml`, `scripts/ci/test-action.py`, `examples/mcp/`, `examples/workflows/`, `.github/workflows/ci.yml`, `docs/{decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action,roadmap,for-agents,distribution,ecosystem-comparison}.md`, `CHANGELOG.md`, `CONSTITUTION.md`, `README.md`, `skills/moonwater/SKILL.md`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 6 (Composable Contracts & Bounded Execution), 7 (Scientific Configuration and Models), 10 (Strong Self-Containment), 11 (`#![forbid(unsafe_code)]`), 12 (Versioning & Human Authority), and 13 (Compiled Recipes and the Evidence Catalog)

## 1. Context

Following the consolidated `v1.6.0` release ([ADR-0023](0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)), Project Moonwater stood at **41 of 42 microtools** and **14 of 16 curated recipes** frozen at `1.0.0` (`maturity: "released"`), leaving only Tier B `moonwater.mlp-infer@0.1.0` and its two Nanopore MLP recipes (`nanopore-intraoperative-methylation-step` and `nanopore-methylation-to-mlp-infer`) in `experimental` status.

Three practical last-mile gaps also remained before completing the `1.0.0` catalog freeze and CI/agent ergonomics milestone:

1. **Compiled browser WASM streaming:** `moonwater compile-recipe` ([ADR-0022](0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)) needed first-class browser WASM emission targeting `moonwater-stream-v1` + `moonwater-abi-v2` (zero host imports) alongside native and WASI targets.
2. **Browser Recipe Runner durability & bundle weight:** The `moonwater.dev` Recipe Runner needed crash-resumable opt-in OPFS `StageCut` checkpoints and streaming disk sinks wired into the browser execution path, plus route-level code-splitting to keep initial load lean.
3. **CI & desktop AI-agent adoption friction:** Teams consuming Moonwater in GitHub Actions or offline desktop/IDE agents lacked a zero-third-party composite GitHub Action (`action.yml`) wrapping `scripts/packaging/install.{sh,ps1}` with fail-closed `SHA256SUMS.txt` verification and ready-to-paste, live-tested offline MCP client templates (`examples/mcp/`).

## 2. Decisions

### 2.1 Five-Track `v1.7.0` Architecture & Release Scope

| Track | Scope | Key Guarantees & Honest Notes |
| --- | --- | --- |
| **Track 1 — Compiled browser WASM (`moonwater-stream-v1` + `abi-v2`)** | Extends local compiled recipe output (`moonwater compile-recipe`) to emit streaming browser WASM artifacts targeting `moonwater-stream-v1` and `moonwater-abi-v2`. | Zero WASM host imports (`WebAssembly.Module.imports(mod).length === 0`); explicit `StreamEdge` / `StageCut` reporting retained (no claim of universal zero-overhead fusion). |
| **Track 2 — OPFS `StageCut` & disk-sink Recipe Runner + route code-splitting** | Wires crash-resumable, opt-in OPFS `StageCut` checkpoints and streaming output-to-disk sinks into the `moonwater.dev` Recipe Runner, paired with route-level code-splitting. | Checkpointing remains strictly opt-in with SHA-256-verified sidecars ([ADR-0020](0020-streaming-memory-hardening-and-opfs-sinks.md)); zero patient/file bytes leave the browser. |
| **Track 3 — `bcfio` `is_limit()` fix, performance wave, `/about/roadmap` refresh & `v1.7.0` benchmarks** | Fixes `crates/bcfio` `is_limit()` classification; splits release `opt-level` (`3` native, `"z"` WASM); reuses `flate2::{Compress,Decompress}` states and `BcfCodecScratch` across blocks/records; adds parallel record loops for `vcf-to-bcf`, `bcf-to-vcf`, and `bam-redact`; amends [ADR-0006](0006-deterministic-intra-tool-parallelism.md) so native CLIs default to adaptive `--threads auto` (128 KiB small-file bypass; `wasm32` resolves to `1`; library defaults stay `1`); refreshes `/about/roadmap`; records `quick` and `standard` benchmark results in `benchmarks/results/v1.7.0-cohort-and-compiled-{quick,standard}.md`. | Zero new external dependencies; `1T == NT == auto` bit-for-bit identity preserved. No unmeasured benchmark numbers are cited in governance docs; refer directly to `benchmarks/results/v1.7.0-cohort-and-compiled-{quick,standard}.md` and the release PR evidence report. |
| **Track 4 — Full-catalog `1.0.0` freeze (`0` `experimental`)** | Graduates Tier B `moonwater.mlp-infer` (plus `moonwater.mlp-infer-wasm` and manifest) and both Nanopore recipes (`nanopore-intraoperative-methylation-step`, `nanopore-methylation-to-mlp-infer`) from `0.1.0` (`experimental`) to **`1.0.0` (`released`)**. | Brings catalog totals to **42/42 microtools and 16/16 curated recipes frozen at `1.0.0` (`0` `experimental`)**. Explicit human maintainer Gate 6 sign-off conditional on the soak suite passing Gates 1–5 with zero defects. |
| **Track 5 — Composite GitHub Action (`action.yml`) & offline MCP templates (`examples/mcp/`)** | Adds root `action.yml` (`uses: gmAnthony/Moonwater@v1.7.0`, composite shell/pwsh, zero third-party actions) + `scripts/ci/test-action.py`, and copy-pasteable read-only MCP configs for Claude Desktop, Cursor, VS Code, and Gemini CLI (`examples/mcp/` + `examples/mcp/test_mcp_configs.py`). | Both self-tests are wired into `.github/workflows/ci.yml`; `install.{sh,ps1}` verify `SHA256SUMS.txt` fail-closed before extracting; MCP templates default to `--root` + `--read-only` + `--max-inline-bytes 262144`. |

### 2.2 Final `0.1.0 → 1.0.0` Graduation (Track 4 — Gate 6 Conditional Sign-Off)

Under Constitution Article 12, the final remaining `0.1.0` (`experimental`) components are promoted to **`1.0.0` (`maturity: "released"`)**, conditional on the soak suite passing Graduation Gates 1–5 with zero defects (exact run outputs recorded in the release PR evidence report):

| Artifact | Manifest / Recipe | Previous Version | New Version & Maturity |
| --- | --- | --- | --- |
| `moonwater.mlp-infer` | `crates/mlp-infer/moonwater-tool.json` (+ `crates/mlp-infer-wasm`) | `0.1.0` (`experimental`) | **`1.0.0` (`released`)** |
| `moonwater.nanopore-intraoperative-methylation-step` | `recipes/nanopore-intraoperative-methylation-step.json` | `0.1.0` (`experimental`) | **`1.0.0` (`released`)** |
| `moonwater.nanopore-methylation-to-mlp-infer` | `recipes/nanopore-methylation-to-mlp-infer.json` | `0.1.0` (`experimental`) | **`1.0.0` (`released`)** |

**Catalog freeze total:** **42 / 42 microtools** and **16 / 16 curated recipes** are now frozen at **`1.0.0` (`maturity: "released"`)** with **`0` `experimental`** tools or recipes. Any breaking change to a `1.0.0` scientific contract, config schema, output schema, or error contract requires a major version bump (`2.0.0`) and a recorded ADR under Constitution Article 12.

Note: `moonwater.mlp-infer@1.0.0` freezes the deterministic `f64` `safetensors` inference engine and abstention-gate software contract. **Zero clinical model weights are shipped**, and `scientificValidation` remains `"not-provided"`.

### 2.3 Composite GitHub Action & Offline MCP Templates (Track 5)

- **`action.yml` (`Setup & Run Moonwater`):** Implemented strictly as `runs.using: "composite"` with **zero third-party GitHub Action dependencies** (`uses:` is forbidden and mechanically checked by `scripts/ci/test-action.py`). Calls `scripts/packaging/install.sh` (Linux/macOS `bash`) or `scripts/packaging/install.ps1` (Windows `pwsh`), verifies `SHA256SUMS.txt` strictly before extracting, passes all user inputs via `env:` (no direct YAML expression interpolation into scripts), and supports `version` (default `"1.7.0"`), `base-url`, `install-dir`, `doctor` (default `"true"`), `check-recipe`, `verify-receipt`, and `run`, emitting `version`, `binary-path`, and `doctor-json` outputs.
- **CI self-test (`scripts/ci/test-action.py`):** Pure Python stdlib (`sys.dont_write_bytecode = True`), verifying `action.yml` structure, local `file://` mirror installation + `doctor --json` + `check-recipe recipes/fastq-qc-bundle.json --json` + `run-recipe --receipt` + `verify-receipt --recipe --json`, and fail-closed rejection on both a tampered tarball byte and a tampered `SHA256SUMS.txt` digest.
- **Offline MCP client templates (`examples/mcp/`):** Ships read-only-by-default templates for Claude Desktop (`claude_desktop_config.json`), Cursor (`cursor_mcp.json`), VS Code (`vscode_mcp.json`), and Gemini CLI (`gemini_settings.json`), each invoking `moonwater mcp --root /path/to/workspace --read-only --max-inline-bytes 262144`. `examples/mcp/test_mcp_configs.py` validates every template live over stdio (`initialize` → `tools/list` → `resources/list` → `moonwater_doctor`) and asserts `--read-only` blocks `moonwater_vendor_tool` with `kind: "read_only_mode"` and `exitCode: 3`.

### 2.4 Explicit Constitutional Invariants

All invariants remain unchanged in `v1.7.0`:

- **0 new external dependencies:** Zero new Cargo crates, zero third-party GitHub Actions in `action.yml`, and zero runtime dependencies in `python/moonwater`, `@moonwater/wasm`, `scripts/ci/test-action.py`, and `examples/mcp/test_mcp_configs.py`.
- **42 microtools (new-tool freeze active):** Zero new microtools or domains added.
- **`#![forbid(unsafe_code)]`:** Enforced across all scientific-core crates and `moonwater-cli`.
- **0 browser WASM host imports:** All `moonwater-stream-v1` and compiled browser WASM modules remain strictly import-free.
- **0 network capability:** Core execution, `compile-recipe`, and `moonwater mcp` remain strictly offline with zero telemetry.
- **40 Lean 4 (`v4.36.0`) theorems:** Zero `sorry`, zero custom axioms (Tier 2a specification proofs only).
- **`scientificValidation: "not-provided"`:** Preserved across every microtool, recipe, compiled artifact, catalog record, and MCP response.

## 3. Consequences & Honest Limits

- **100% `1.0.0` contract stability surface:** Every microtool (`42/42`) and curated recipe (`16/16`) now carries frozen `1.0.0` SemVer stability guarantees (`0` `experimental`), eliminating the last `0.1.0` contract pin in downstream workflows and recipes.
- **Conditional Gate 6 discipline:** Graduation of `moonwater.mlp-infer` and both Nanopore recipes takes effect for release tagging only with zero defects across Gates 1–5 in the soak suite, as verified in the PR evidence report.
- **Benchmarks & platform verification honesty:** Cohort and compiled-recipe quick benchmark numbers live solely in `benchmarks/results/v1.7.0-cohort-and-compiled-quick.md` and the PR evidence report rather than being duplicated or extrapolated in governance prose. Windows `pwsh` execution of `action.yml` / `install.ps1` is exercised on Windows CI runners; Linux/POSIX self-tests validate `action.yml` structure and the `install.sh` flow locally.
- **No biological or clinical validation claim:** Freezing `moonwater.mlp-infer@1.0.0` and both Nanopore recipes establishes software-contract stability only. It ships zero clinical model weights and does **not** establish clinical, diagnostic, or assay Performance Qualification (PQ).

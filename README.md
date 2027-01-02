# Project Moonwater

Clean, auditable, portable bioinformatics microtools in Rust—with explicit
scientific contracts, verifiable conformance evidence, and a companion static
catalog with a local WebAssembly workbench at
[moonwater.dev](https://moonwater.dev).

Moonwater follows a `shadcn/ui`-inspired model for scientific code: core
microtools are small, `#![forbid(unsafe_code)]`, dual-licensed
`MIT OR Apache-2.0`, zero-third-party-dependency (aside from pure-Rust `flate2`
isolated to optional gzip/BGZF/BAM/BCF adapters), and designed to be audited
line by line, vendored offline into your own project (`moonwater vendor`), or
adopted directly as CLI tools, Python bindings, or zero-host-import WASM
modules.

**Links:** [Catalog (`moonwater.dev`)](https://moonwater.dev) · [Full Tool & Recipe Inventory](docs/catalog-overview.md) · [Roadmap](docs/roadmap.md) · [Ecosystem Comparison](docs/ecosystem-comparison.md) · [Releases & `SHA256SUMS.txt`](https://github.com/gmAnthony/Moonwater/releases) · [OCI (GHCR)](https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater) · [Nextflow / Snakemake / WDL](examples/workflows/README.md) · [`@moonwater/wasm` (npm)](https://www.npmjs.com/package/@moonwater/wasm) · [`moonwater` (PyPI)](https://pypi.org/project/moonwater/) · [CI & Lean 4](https://github.com/gmAnthony/Moonwater/actions)

---

## 30-Second Quickstart

### CLI (Linux x86_64/arm64, macOS arm64, Windows)

```bash
# 1-command checksum-verified install (or use `brew install gmAnthony/tap/moonwater`)
curl -fsSL https://raw.githubusercontent.com/gmAnthony/Moonwater/main/scripts/packaging/install.sh | bash

# Offline self-check + explicit zero-guessing stats with SHA-256 provenance receipt
moonwater doctor --json
moonwater seq-stats --format fastq reads.fq --receipt reads.receipt.json
moonwater bam-stats alignments.bam --receipt bam.receipt.json

# Run a multi-port DAG recipe or vendor a standalone microtool offline
moonwater run-recipe recipes/clinical-panel-vcf-qc.json \
  --input-port variants=calls.vcf --input-port panel=targets.bed
moonwater vendor moonwater.vcf-normalize --out ./vendor/moonwater
```

### Browser & Node 22+ (`@moonwater/wasm`, 0 runtime dependencies, 0 host imports)

```ts
import { runMoonwaterTool } from '@moonwater/wasm';

const result = await runMoonwaterTool({
  module: '/catalog/assets/moonwater.seq-stats/1.0.0/moonwater_seq_stats_wasm.wasm',
  config: { format: 'fastq' },
  input: localFile, // streams locally via File.slice() — zero uploads
});
console.log(JSON.parse(new TextDecoder().decode(result.outputBytes)), result.receipt);
```

### Python (`pip install moonwater`, 0 runtime dependencies)

```python
from moonwater import Moonwater

mw = Moonwater()
stats = mw.run("moonwater.seq-stats", config={"format": "fastq"}, input_path="reads.fq")
```

---

## Catalog at a Glance (`v1.8.0`)

Moonwater ships **58 microtools across 9 domains** (**44 `released` frozen at
`1.0.0`** + **14 `experimental` at `0.1.0`** across Goal 5 Waves A–C and Goal 6
Phases 6.1–6.2) and **19 curated recipes** (17 at `1.0.0`, 2 at `0.1.0`), with
default-on Phase E recipe fusion (`moonwater compile-recipe`), **48** streaming
WASM modules (`45` `moonwater-stream-v1` + `3` variadic `moonwater-stream-v2`),
**123 machine-checked Lean 4 specification theorems** (`formal/lean/`, `58/58`
tools), 5-case Biological Null-Control Gauntlet & 10-parameter Constant-Sensitivity
Ledger, offline MCP stdio server (`moonwater mcp`), and zero-third-party composite
GitHub Action (`uses: gmAnthony/Moonwater@v1.8.0`). Every tool and recipe keeps
`scientificValidation: "not-provided"` (component conformance is verified
against independent references and live tools; clinical assay validation is not
claimed).

| Domain | Tools | Representative Microtools | External Deps |
| --- | ---: | --- | --- |
| **Sequence** | 9 | `seq-detect`, `seq-stats`, `seq-filter`, `seq-qual`, `seq-kmer`, `seq-revcomp`, `seq-trim`, `fastq-pair-check`, `fasta-index`* | `0` |
| **Intervals (BED)** | 12 | `bed-merge`, `bed-intersect`, `bed-subtract`*, `bed-complement`, `bed-slop`, `bed-map`, `bed-nuc`, `bed-liftover`, `bed-sample`, `bed-stats`, `bed-windows`, `mod-pileup-to-features`* | `0` |
| **Variants (VCF/BCF)** | 11 | `vcf-stats`, `vcf-filter`, `vcf-normalize`, `vcf-bed-intersect`, `vcf-concordance`, `vcf-phase-stats`*, `vcf-query`*, `vcf-concat`*, `tabix-index`*, `bcf-to-vcf`, `vcf-to-bcf` | `0` (VCF) / `flate2` (BCF, tabix) |
| **Annotations (GFF/GTF)** | 2 | `gff-stats`, `gff-to-bed` | `0` |
| **Privacy / Redaction** | 2 | `redact` (FASTA/FASTQ/BED/VCF), `bam-redact` (SAMv1 BAM) | `0` / `flate2` |
| **I/O & Harmonization** | 2 | `chrom-rename`, `gzip-decompress` | `0` / `flate2` |
| **Compression** | 1 | `bgzf-compress` (deterministic SAMv1 BGZF & RFC 1952 gzip) | `flate2` |
| **Alignments (BAM)** | 16 | `bam-stats`, `bam-depth`, `bam-bin-counts`*, `bam-allele-counts`, `allele-concordance`, `bam-mod-pileup`, `mod-pileup-merge`, `bam-umi-stats`, `bam-filter`, `bam-time-slice`*, `bam-longread-qc`*, `bam-chimeric`, `bam-cat`, `bam-index`, `bam-merge`*, `bam-sort`* | `flate2` (`0` for `allele-concordance`, `mod-pileup-merge`) |
| **Inference (Tier B)** | 3 | `mlp-infer`, `linear-infer`*, `tree-infer`* (deterministic `f64` `.safetensors`/JSON; zero clinical weights shipped) | `0` |

*\*14 tools are `experimental` (`0.1.0`, ADR-0033 / ADR-0036–ADR-0039); all other 44 tools are `released` (`1.0.0`).*

See [`docs/catalog-overview.md`](docs/catalog-overview.md) for the catalog
overview, shared crates (`seqio`, `bedio`, `vcfio`, `gffio`, `bgzf`, `bamio`,
`bcfio`, `wasm-abi`), and ADRs (`ADR-0001`–`ADR-0039`), or browse interactively
at [moonwater.dev](https://moonwater.dev).

---

## Governance and documentation

- [CONSTITUTION.md](CONSTITUTION.md) — governing design policy (v0.9), priorities, evidence rules, dependency boundaries, and licensing
- [docs/catalog-overview.md](docs/catalog-overview.md) — catalog, recipe, shared-crate, and architecture inventory
- [docs/roadmap.md](docs/roadmap.md) ([live at `moonwater.dev/about/roadmap`](https://moonwater.dev/about/roadmap)) — North Star, scope tiers, anti-drift gates, and shipped milestones through `v1.8.0`
- [docs/formal-verification.md](docs/formal-verification.md) — Lean 4 formal verification suite (123 machine-checked Tier 2a specification theorems across 58/58 tools)
- [docs/differential-characterization.md](docs/differential-characterization.md) — Tier 2b conformance, Ugly-Data Gauntlet, and live tool differential evidence
- [docs/constant-sensitivity-ledger.md](docs/constant-sensitivity-ledger.md) — automated `0.5× / 2.0×` parameter perturbation ledger (`10/10` parameters)
- [docs/distribution.md](docs/distribution.md) — GitHub Action, Homebrew, PyPI, npm, OCI containers, GitHub Releases, and LMIC air-gapped offline bundle guide
- [CHANGELOG.md](CHANGELOG.md) — release history (`v0.1.0`–`v1.8.0`)
- [docs/catalog-specification.md](docs/catalog-specification.md) — companion catalog website and WASM workbench specification
- [docs/agentic-development.md](docs/agentic-development.md) — task lifecycle, validation gates, and human/agent authority boundaries
- [docs/for-agents.md](docs/for-agents.md) — guide for external AI agents using the CLI, Python SDK, `@moonwater/wasm`, and `moonwater mcp` (paired with [`moonwater.dev/llms.txt`](web/public/llms.txt))
- [AGENTS.md](AGENTS.md) & [skills/moonwater/SKILL.md](skills/moonwater/SKILL.md) — coding-agent instructions and user-facing Moonwater skill
- [docs/decisions/](docs/decisions/) — Architecture Decision Records (`ADR-0001`–`ADR-0039`)

## Repository layout

| Path | Role |
| --- | --- |
| `action.yml` | Zero-third-party composite GitHub Action (`uses: gmAnthony/Moonwater@v1.8.0`) wrapping `scripts/packaging/install.{sh,ps1}` with `SHA256SUMS.txt` verification |
| `crates/` | Cargo workspace for all 58 Rust microtools, 58 WASM wrappers, standalone `sha256-wasm`, shared plumbing (`seqio`, `bedio`, `vcfio`, `gffio`, `bgzf`, `bamio`, `bcfio`, `wasm-abi`), and unified `moonwater` CLI (`cli`) |
| `packages/` | Zero-dependency embeddable `@moonwater/wasm` JS/TS SDK (`packages/moonwater-wasm/`) for browsers and Node 22+, including OPFS StageCut & external BAM sort/merge drivers |
| `python/` | Zero-dependency typed Python 3.10+ SDK (`python/moonwater`) and stdlib `unittest` suite |
| `recipes/` | 19 curated linear, fan-out, multi-port DAG, and variadic streaming recipe manifests |
| `examples/` | Browser portal starters ([`browser-pipeline-starter`](examples/browser-pipeline-starter/README.md), [`oncology-preflight-portal`](examples/oncology-preflight-portal/README.md)), BYOW exporters ([`byow-mlp-export`](examples/byow-mlp-export/README.md), [`byow-linear-export`](examples/byow-linear-export/README.md), [`byow-tree-export`](examples/byow-tree-export/README.md)), offline [`mcp`](examples/mcp/README.md) client templates, Nextflow/Snakemake/WDL [`workflows`](examples/workflows/README.md), and [`proof-point-end-to-end`](examples/proof-point-end-to-end/README.md) |
| `formal/lean/` | Zero-dependency Lean 4 (`v4.36.0`) formal verification suite (123 Tier 2a specification theorems, zero `sorry`, zero custom axioms) |
| `validation/` | Independent Python reference verifiers, Tier 2b conformance harness (`validation/tier2b/`), Ugly-Data Gauntlet, Biological Null-Control Gauntlet (`validation/null-controls/`), Rust↔TS indexing parity, differential fuzzers (`fuzz_differential.py`, `fuzz_fusion.py`), and PyTorch MLP equivalence suite |
| `benchmarks/` | Reproducible zero-dependency native, recipe, `--threads`, WebAssembly, and MCP protocol/policy benchmark harnesses |
| `web/` | Static Vite + React + TypeScript catalog, Offline Visual Recipe Composer, WASM workbench, receipt verifier, and Lean 4 proof browser ([`web/README.md`](web/README.md)) |
| `scripts/` | Catalog sealing (`seal-catalog.mjs`), offline bundle builder, packaging helpers, WASI test runner, dependency guard (`scripts/ci/check-deps.py`), and CI scripts |
| `Formula/` | Homebrew formula (`Formula/moonwater.rb`) rendered deterministically from release `SHA256SUMS.txt` |
| `calibration/` | Development-only `calibration-abi-v1` WASM fixture module (excluded from the root workspace) |
| `docs/` | Catalog overview, roadmap, design system, formal verification, distribution, specifications, and ADRs (`ADR-0001`–`ADR-0039`) |

## Workspace development commands

From the repository root, with Rust (`1.97.0`), Python 3.10+, and Node 22:

### Rust workspace, WASI & dependency guard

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

### Python SDK & differential verification

```bash
cargo build --locked -p moonwater-cli --bin moonwater
PYTHONPATH=python MOONWATER_BIN="$PWD/target/debug/moonwater" \
  python3 -m unittest discover -s python/tests -v

# Reference indexing parity (Rust CLI vs @moonwater/wasm) & Phase E fusion differential fuzzer
python3 validation/indexing/verify_reference.py
python3 validation/differential/fuzz_fusion.py --cases 24
```

### Compiled recipes, offline MCP server & benchmarks

```bash
# Compile a standalone offline recipe binary (Phase E fusion enabled by default; pass --no-fuse to opt out)
moonwater compile-recipe recipes/filter-and-stats.json --out ./build/filter-and-stats --target native --profile release --verify-input sample.fa

# Run the offline JSON-RPC 2.0 MCP stdio server (copy-paste client configs in examples/mcp/)
moonwater mcp --root /path/to/workspace --read-only --max-inline-bytes 262144

# Same-machine benchmarks across all 44 tools (see benchmarks/README.md)
python3 benchmarks/run_benchmarks.py --preset standard --out benchmarks/results/local-standard.json \
  && python3 scripts/apply-benchmarks.py --require-all benchmarks/results/local-standard.json
```

### Catalog website & `@moonwater/wasm` SDK

```bash
npm install --prefix web
npm run seal        # Rewrites web/public/catalog/ and the e2e test catalog; do not hand-edit
npm test
npm run lint
npm run build
npm run test:e2e
```

## Contributing, Security & License

- See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.
- See [SECURITY.md](SECURITY.md) for Private Vulnerability Reporting and PHI/redaction rules.
- Core Moonwater microtools, `packages/moonwater-wasm/`, `python/`, and `calibration/` are dual-licensed under `MIT OR Apache-2.0` ([LICENSE-MIT](LICENSE-MIT) / [LICENSE-APACHE](LICENSE-APACHE); see [ADR-0001](docs/decisions/0001-licensing-source-model-and-first-tool.md) and [CONSTITUTION.md](CONSTITUTION.md), Article 11).

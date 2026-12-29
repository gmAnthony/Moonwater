# Project Moonwater for AI Agents

> **Machine-readable index:** Fetch [/llms.txt](/llms.txt) for the auto-generated directory of all sealed microtools, ports, streaming ABIs, and curated recipes, or [/catalog/snapshot.json](/catalog/snapshot.json) for full machine-readable schemas and SHA-256 asset digests.

Project Moonwater is designed from first principles to be **agent-first**: every microtool has an explicit JSON config schema, exact semantic port contracts, deterministic error JSON, zero silent host defaults, and self-certifying SHA-256 provenance receipts.

---

## 1. Zero-Clone Discovery

Never guess flags, port names, or schema fields. Always discover them programmatically:

- **Static web / browser agents (no CLI required):**
  - `GET https://moonwater.dev/llms.txt` — compact directory of every tool, domain, ABI (`moonwater-abi-v1`, `moonwater-abi-v2`, `moonwater-stream-v1`), port order, WASM asset URL, and curated recipe.
  - `GET https://moonwater.dev/catalog/snapshot.json` — full sealed tool versions, WASM asset paths & SHA-256 digests, examples, and evidence.
  - `GET https://moonwater.dev/catalog/documents.json` — full `configSchema`, `semanticContracts`, `recipes`, and `benchmarks`.
- **CLI / shell agents:**
  - `moonwater --version` — print CLI distribution version (`1.7.0`).
  - `moonwater doctor [--json]` — offline, privacy-safe self-check (catalog registry, NIST FIPS 180-4 SHA-256 vectors, and in-memory `seq-stats` receipt round-trip).
  - `moonwater list --json` — all 42 built-in tools, ports, defaults, and analytical time/space complexity.
  - `moonwater describe <tool-id> --json` — exact `configSchema`, `resolvedDefaults`, port semantic contracts, and examples.
  - Explicit single-file shortcuts (zero format guessing; identical outputs & receipts to `moonwater run`): `seq-stats --format`, `bam-stats`, `vcf-stats`, `bed-stats`, `gff-stats --format`, `seq-detect`, plus trailing positional `[FILE]` and `--echo-config`.
- **Public source & published packages:**
  - Public repository & full Cargo workspace: [github.com/gmAnthony/Moonwater](https://github.com/gmAnthony/Moonwater)
  - Prebuilt CLI binaries (4 targets), installers (`install.sh`/`install.ps1`), LMIC offline bundles & `SHA256SUMS.txt`: [GitHub Releases](https://github.com/gmAnthony/Moonwater/releases)
  - Composite GitHub Action (`uses: gmAnthony/Moonwater@v1.7.0`, zero third-party actions): [`action.yml`](../action.yml)
  - Signed OCI containers (`FROM scratch` & `-workflow` for Nextflow/Snakemake/WDL): [GHCR (`ghcr.io/gmanthony/moonwater`)](https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater) & [`examples/workflows/`](../examples/workflows/)
  - JS/TS WASM SDK: [`@moonwater/wasm`](https://www.npmjs.com/package/@moonwater/wasm) (`npm install @moonwater/wasm`)
  - Typed Python SDK: [`moonwater`](https://pypi.org/project/moonwater/) (`pip install moonwater`, self-contained 4-target wheels incl. static musl Linux)
- **Agent skill & MCP templates:** Load [`skills/moonwater/SKILL.md`](../skills/moonwater/SKILL.md) for copy-pasteable CLI invocations, error codes, and recipe templates, or [`examples/mcp/`](../examples/mcp/README.md) for ready-to-paste Claude Desktop, Cursor, VS Code, and Gemini CLI offline MCP configs.

---

## 2. Choosing the Right Interface

| User Goal | Recommended Interface | Why |
| --- | --- | --- |
| Local / HPC / CI bioinformatics workflow | Unified `moonwater` CLI (`run`, `check-recipe`, `run-recipe`, `verify-receipt`, `doctor`) or [`action.yml`](../action.yml) (`uses: gmAnthony/Moonwater@v1.7.0`) | Single static binary ([GitHub Releases](https://github.com/gmAnthony/Moonwater/releases)), zero-third-party composite GitHub Action wrapping `install.{sh,ps1}` with SHA-256 verification, bounded streaming pipes (`ADR-0005`/`0009`/`0011`), deterministic `--threads <N>` (`ADR-0006`). |
| Desktop / IDE AI agents (Claude Desktop, Cursor, VS Code, Gemini CLI) | Offline MCP stdio server (`moonwater mcp`, [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)) + [`examples/mcp/`](../examples/mcp/README.md) | Zero-dependency, `#![forbid(unsafe_code)]`, strictly offline JSON-RPC 2.0 server with `--root` sandboxing, `--read-only`, `--max-inline-bytes`, 10 tools, and 2 catalog + 16 recipe resources. |
| Standalone compiled DAG artifact (native, WASI, or zero-import browser WASM) | `moonwater compile-recipe` ([ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md), [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md), Art. 13 Phase D) | Emits an inspectable standalone Cargo workspace + `COMPILED_RECIPE_MANIFEST.json` (including compiled browser WASM `moonwater-stream-v1` + `abi-v2`) with explicit `StreamEdge` vs `StageCut` reporting. |
| Nextflow, Snakemake, WDL, or HPC Apptainer pipelines | Signed OCI images ([`ghcr.io/gmanthony/moonwater`](https://github.com/gmAnthony/Moonwater/pkgs/container/moonwater)) + [`examples/workflows/`](../examples/workflows/) | Multi-arch (`amd64`/`arm64`) `FROM scratch` (zero-shell) and `-workflow` (`alpine` + `bash`) images attested via SLSA build provenance (`gh attestation verify`). |
| Python data science or pipeline glue | Zero-dep [`moonwater`](https://pypi.org/project/moonwater/) SDK (`pip install moonwater`) | Self-contained PEP 561 typed subprocess wrapper bundling the native CLI binary (`Moonwater.doctor()`); zero scientific code duplicated in Python. |
| Browser-runnable web app / static lab portal | Zero-dep [`@moonwater/wasm`](https://www.npmjs.com/package/@moonwater/wasm) JS/TS SDK (`npm install @moonwater/wasm`) | Runs in Chrome/Firefox/Safari and Node 22+ with zero uploads, `File.slice()` streaming (`moonwater-stream-v1`), crash-resumable opt-in OPFS `StageCut` checkpoints & disk sinks, `.fai` slicing, and CLI-identical ADR-0008 receipts. |
| Embedding audited Rust primitives in another codebase | `moonwater vendor <tool-id> --out ./vendor` | Emits clean, `#![forbid(unsafe_code)]`, `MIT OR Apache-2.0`, zero-external-dependency Rust crates (`shadcn/ui` style). |

---

## 3. Building & Validating Pipelines (DAG Recipes)

Always validate a recipe before running it on large inputs:

```bash
moonwater check-recipe pipeline.json --json
moonwater run-recipe pipeline.json --input-port alignments=sample.bam --receipt run.receipt.json
```

Key contract rules for agents authoring recipes:

1. **Multi-input tools use explicit port names (`--input-port <name>=<path>`):** e.g., `alignments` + `targets` (`bam-depth`), `alignments` + `sites` (`bam-allele-counts`), `chains` + `intervals` (`bed-liftover`), `model` + `features` (`mlp-infer`), `input` + `aliases` (`chrom-rename`).
2. **Decision 4A format-resolved port typing:**
   - `moonwater.chrom-rename` resolves its `input` and `renamed` ports from `config.format` (`bed`, `vcf`, `gff`, `chrom_sizes`).
   - `moonwater.mlp-infer` resolves its `features` port from `config.format`: `"tsv"` → `semantic.inference.feature-table-v1`, `"bed_values"` → `semantic.intervals.plain-text-bed3` (plugging directly downstream of `moonwater.bed-map` and `moonwater.bed-sample`).
3. **Fan-out & multi-sink bundles (ADR-0009 / ADR-0011):** External inputs and step outputs may fan out to multiple consumers; multi-sink recipes emit one canonical JSON bundle (`{"outputs":{...},"recipe":{...},"schemaVersion":"1"}\n`) when all terminal sinks emit JSON.
4. **Always emit & verify ADR-0008 receipts (`--receipt` / `verify-receipt`):** Receipts hash inputs, recipe/config, and output with SHA-256 while excluding timestamps, hostnames, file paths, and execution settings (`--threads`, `chunkBytes`).

---

## 4. Embedding Moonwater in Browser Apps (`@moonwater/wasm`)

When building a zero-upload browser tool or lab portal for a scientist:

1. **Stream large local files with `File.slice()` — never call whole-file `file.arrayBuffer()`:**
   ```ts
   import { runMoonwaterTool, runMoonwaterRecipe } from '@moonwater/wasm';

   const wasmBytes = await fetch('/catalog/assets/moonwater.bam-depth/1.0.0/moonwater_bam_depth_wasm.wasm')
     .then((r) => r.arrayBuffer());

   const result = await runMoonwaterTool({
     module: wasmBytes,
     tool: { id: 'moonwater.bam-depth', version: '1.0.0' },
     inputs: { targets: panelFile, alignments: bamFile }, // raw File / Blob handles
     config: { minMapq: 20, primaryOnly: true, countDeletions: false, depthThresholds: [1, 10, 20, 30], chromMismatchPolicy: 'reject', requireBgzfEof: false },
     onProgress: ({ port, bytesProcessed, totalBytes }) => updateProgress(port, bytesProcessed, totalBytes),
   });
   ```
2. **Streaming breaks the `16 MiB` / `64 MiB` ceilings:** All 32 `moonwater-stream-v1` modules stream multi-gigabyte FASTQ, VCF, BCF2, BED, and BGZF BAM files directly from disk with `4 GiB` default `maxDecompressedBytes` and zero host imports (`WebAssembly.Module.imports(mod).length === 0`).
3. **Bounded-RAM sinks, opt-in OPFS checkpointing & GRCh38 `.fai` slicing (ADR-0020):** Use `StreamOutputSink` (`createWritableStreamSink`, `createOpfsFileSink`, `createSyncAccessSource`) to stream multi-GB transforms directly to disk without JS heap buffering, `createOpfsStageStore` (strictly opt-in, SHA-256-verified sidecars) for resumable DAG `StageCut` checkpoints, and `runIndexedVcfNormalize` / `runIndexedBedNuc` to run 3.1 GB GRCh38 FASTA references in $O(\text{single contig})$ RAM via `Blob.slice()`.
4. **Chunk sizing is strictly an execution setting (Constitution Article 5):** `@moonwater/wasm` tunes chunk sizes from `navigator.deviceMemory` (`1 MiB` / `2 MiB` / `4 MiB`) automatically without ever changing scientific output bytes or SHA-256 receipts.
5. **Frozen-model inference (`moonwater.mlp-infer`):** Scientists train their own models in PyTorch/JAX/scikit-learn, export weights to HuggingFace `safetensors` (`F32`/`F64`), and run deterministic `f64` inference locally in Chrome or CLI. Moonwater never ships clinical weights.
6. **Bring-Your-Own WASM (BYO-WASM):** Custom user-supplied `.wasm` modules must export zero host imports and implement `moonwater-abi-v1`, `moonwater-abi-v2`, or `moonwater-stream-v1`. Always mark them unverified by the Moonwater catalog and never emit sealed catalog ADR-0008 CLI receipts for unverified steps.

---

## 5. Visualizations & Downstream Charting

Moonwater keeps its scientific core **100% chart-library agnostic**:

- **Use Moonwater for deterministic heavy reduction** (`bed-windows`, `bed-nuc`, `bam-depth`, `bam-allele-counts`, `bam-mod-pileup`, `bed-map`, `seq-qual`, `vcf-stats`, `mlp-infer`) so browsers never try to ingest gigabyte-scale raw reads in JavaScript.
- **Consume Moonwater's canonical JSON, tidy TSV, or BED3+ tracks directly** in whatever visualization layer fits the scientist's app (`Observable Plot`, `Plotly`, `Recharts`, `Vega-Lite`, `IGV.js`, `ggplot2`, `matplotlib`, or custom Canvas/WebGL).
- Because every output schema is deterministic and documented via `describe --json` and `/llms.txt`, agents can map outputs to any visualization without coupling scientific microtools to UI frameworks.

---

## 6. Error Recovery & Non-Negotiable Guardrails

- **Error Contract v2 (ADR-0010):** Every CLI failure emits structured JSON on stderr (`{"exitCode":N,"hint":"...","kind":"...","port":"...","step":"...","tool":"..."}`):
  - `exit 2`: Scientific/format input rejection or `receipt_mismatch` — read `kind`, `port`, `line`, and `hint`. Never silently guess compression or format; run `moonwater.seq-detect` and pass `--decompress gzip` explicitly if `compressed_input`.
  - `exit 3`: Config/usage/recipe error (`unknown_tool`, `invalid_config`, `incompatible_recipe`) — inspect `moonwater describe <tool> --json` or `check-recipe --json`.
  - `exit 4`: Explicit resource ceiling exceeded (`input_too_large`, `decompressed_too_large`, etc.) — raise the corresponding `--max-*` flag or `StreamMeta` limit deliberately.
- **Honest scientific boundaries (Constitution Article 2):** Passing conformance tests, Lean 4 specification proofs, differential characterization, or `composition: "compatible"` checks does **not** establish clinical or biological validation (`scientificValidation: "not-provided"`).
- **PHI hygiene (Constitution Article 3):** Never echo patient sequences or clinical identifiers into logs, bug reports, or prompts. Scrub local reproducers with `moonwater redact` first.

---

## 7. MCP Server (`moonwater mcp`)

`moonwater mcp` is a zero-dependency, `#![forbid(unsafe_code)]`, strictly offline JSON-RPC 2.0 stdio server ([ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md)). It accepts both newline-delimited JSON-RPC and `Content-Length:` framing and enforces:

- `--root <DIR>` — path-sandboxes all file reads and writes strictly beneath `<DIR>`.
- `--read-only` — blocks mutating/write operations (`moonwater_vendor_tool`, `moonwater_compile_recipe`, and output file writes).
- `--max-inline-bytes <BYTES>` — caps inline JSON/text output bytes returned over MCP.

### Client configuration (`mcpServers` / `servers`)

Copy-pasteable, live-tested read-only templates live under [`examples/mcp/`](../examples/mcp/README.md) for Claude Desktop (`claude_desktop_config.json`), Cursor (`cursor_mcp.json`), VS Code (`vscode_mcp.json`), and Gemini CLI (`gemini_settings.json`). Omit `--read-only` only when you intentionally allow vendoring, recipe compilation, or writing outputs inside `--root`:

```json
{
  "mcpServers": {
    "moonwater": {
      "command": "moonwater",
      "args": [
        "mcp",
        "--root",
        "/path/to/your/workspace",
        "--read-only",
        "--max-inline-bytes",
        "262144"
      ]
    }
  }
}
```

### Exposed resources (2 catalog + 17 recipes via 4 URI patterns)

- `moonwater://catalog/tools` — compact directory of all **44** built-in microtools (**42** `released` at `1.0.0` + **2** `experimental` at `0.1.0`).
- `moonwater://catalog/recipes` — catalog listing of all **17** curated recipes (**16** `released` at `1.0.0` + **1** `experimental` at `0.1.0`).
- `moonwater://catalog/tool/<id>` — full tool contract (`configSchema`, `resolvedDefaults`, ports, complexity).
- `moonwater://recipes/<id-or-slug>` — pinned recipe manifest JSON.

### Exposed tools (10)

| MCP Tool | Purpose |
| --- | --- |
| `moonwater_doctor` | Offline privacy-safe health check (catalog registry, NIST SHA-256 vectors, in-memory `seq-stats` receipt round-trip) |
| `moonwater_list_tools` | List built-in microtools, domains, ports, ABIs, and maturity |
| `moonwater_describe_tool` | Inspect exact `configSchema`, `resolvedDefaults`, ports, and semantic contracts |
| `moonwater_check_recipe` | Validate pinned versions, configs, ports, and acyclic DAG topology |
| `moonwater_run_tool` | Bounded local execution of a single microtool with explicit JSON config and port bindings |
| `moonwater_run_recipe` | Bounded local execution of linear, fan-out, and multi-port DAG recipes |
| `moonwater_verify_receipt` | Offline [ADR-0008](decisions/0008-self-certifying-provenance-receipts.md) SHA-256 provenance receipt verification |
| `moonwater_redact_reproducer` | Deterministic non-cryptographic PHI-safe bug-reproducer scrubbing (explicit `seed`) |
| `moonwater_vendor_tool` | Emit zero-dependency copyable Rust source inside `--root` (disabled under `--read-only`) |
| `moonwater_compile_recipe` | Emit/compile a standalone recipe workspace inside `--root` (disabled under `--read-only`) |

---

## 8. Local Compiled Recipes (`moonwater compile-recipe`)

Under Constitution Article 13 Phase D, [ADR-0022](decisions/0022-v1-6-local-compiled-recipes-and-offline-mcp-server.md), and [ADR-0024](decisions/0024-v1-7-0-full-catalog-1-0-0-freeze-streaming-compiled-wasm-opfs-runner-and-github-action.md), `moonwater compile-recipe` turns a validated, version-pinned `recipe.json` into an inspectable standalone Cargo workspace plus `COMPILED_RECIPE_MANIFEST.json`:

```bash
moonwater compile-recipe recipes/filter-and-stats.json \
  --out ./build/filter-and-stats \
  --target native \
  --profile release \
  --verify-input sample.fa \
  --json
```

Key options and guarantees:

- **Targets & profiles:** `--target native|wasm32-unknown-unknown|wasm32-wasip1` (including streaming zero-host-import browser WASM targeting `moonwater-stream-v1` + `moonwater-abi-v2`), `--profile release|dev`, `--emit-only` (workspace + manifest without compiling), `--offline` (default), `--target-dir <DIR>`, `--force`, `--json`.
- **Verification & diagnostics:** `--verify-input <FILE>` and repeatable `--verify-input-port <NAME>=<FILE>` verify compiled output against unfused reference recipe execution. The emitted compiled binary accepts `--inspect-intermediates <DIR>` for diagnostic intermediate inspection without forcing materialization in production runs.
- **Explicit `StreamEdge`, `ExtFanoutGroup` & `StageCut` reporting:** Generated workspaces and `COMPILED_RECIPE_MANIFEST.json` distinguish intra-wave `StreamEdge` bounded-pipe streaming (including concurrent `ExtFanoutGroup` external-input fan-out across multiple consumer steps) from `StageCut` buffers required by sorting, global reductions, incompatible layouts, or branching (no claim of universal zero-overhead fusion).
- **Offline crate boundary:** Pure-`std` recipes compile 100% air-gapped with zero external crates. ADR-0004 `flate2`-backed recipes (`gzip-decompress`, `bgzf-compress`, `bam-*`, `bcf-to-vcf`, `vcf-to-bcf`) require only the 6 pre-approved pure-Rust crates (`adler2`, `cfg-if`, `crc32fast`, `flate2`, `miniz_oxide`, `simd-adler32`) in local Cargo cache.

---

## 9. Agent Protocol & Policy Benchmark (`benchmarks/agent_eval/`)

Run the 12-task deterministic stdlib Python MCP protocol & policy benchmark against a built `moonwater` binary:

```bash
python3 benchmarks/agent_eval/run_agent_benchmark.py --cli-bin ./target/release/moonwater
```

It verifies (1) pipeline assembly & port typing, (2) 5 silent-bug detections vs. a naive shell baseline, (3) PHI-safe error recovery & scrubbing, and (4) receipt tamper detection & compiled-recipe equivalence. It is **strictly a deterministic MCP protocol & policy benchmark**—not an LLM reasoning benchmark and not clinical validation (`scientificValidation: "not-provided"`).

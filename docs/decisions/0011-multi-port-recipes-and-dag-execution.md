# ADR-0011: Multi-Port Recipe Wiring (`toPort` & Acyclic Fan-In DAGs)

- **Date:** 2026-12-10
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `formal/lean/Moonwater/RecipeDag.lean`, `crates/cli/src/{registry.rs,main.rs,receipt.rs}`, `recipes/clinical-panel-vcf-qc.json`, `recipes/gff-exon-panel-vcf-stats.json`, `python/moonwater/{cli.py,__init__.py,types.py}`, `web/src/catalog/{types.ts,validate.ts}`, `web/src/workbench/{recipeRunner.ts,useRecipeRunner.ts,receipt.ts}`, `web/src/pages/{RecipePages.tsx,formalProofs.ts}`
- **Constitutional basis:** `CONSTITUTION.md` Article 5 (Portability and Scheduling Invariance), Article 6 (Composable Contracts and Bounded Execution), and Article 9 (Formal Specification Verification)

## Context

Project Moonwater now ships both single-input (`moonwater-abi-v1`) and multi-input (`moonwater-abi-v2`, ADR-0007) microtools—including `moonwater.vcf-bed-intersect`, `moonwater.bed-intersect`, `moonwater.bed-complement`, `moonwater.bed-slop`, `moonwater.vcf-concordance`, and `moonwater.fastq-pair-check`. However, ADR-0005 (linear pipelines) and ADR-0009 (single-root 1-to-N fan-out trees) restricted recipes to graphs where every step has `in-degree <= 1` and there is a single implicit external input.

As a result, realistic multi-input bioinformatics workflows—such as:

- Filtering a clinical VCF (`moonwater.vcf-filter`), merging an unsorted panel BED (`moonwater.bed-merge`), intersecting them on named ports `variants` and `regions` (`moonwater.vcf-bed-intersect`), and summarizing (`moonwater.vcf-stats`), or
- Projecting GFF3 exons to BED (`moonwater.gff-to-bed`), merging exons (`moonwater.bed-merge`), intersecting against a VCF (`moonwater.vcf-bed-intersect`), and summarizing (`moonwater.vcf-stats`), or
- Diamond fan-out-then-fan-in DAGs (one external stream transformed along two branches that reconverge at distinct input ports of a multi-input join step)

could not be expressed as self-contained Moonwater recipes.

### Why Naive Bounded Pipes Deadlock on Diamond / Fan-In DAGs

In ADR-0009, bounded edge pipes (`bounded_pipe`) and bounded fan-out edges (`bounded_fanout`) are mathematically deadlock-free **strictly because** the step graph is a directed tree (`in-degree <= 1`). On a reconverging diamond DAG:

1. Suppose step `A` fans out through a bounded `FanoutWriter` (capacity `C` chunks) to branch `L` and branch `R`, and both `L` and `R` feed distinct ports (`port_1`, `port_2`) of a join step `J`.
2. Many multi-input microtools (such as `moonwater.bed-intersect` and `moonwater.vcf-bed-intersect`) must read one input port (`regions` or `b`) completely to EOF to build an in-memory interval index before reading the first byte of the second input port (`variants` or `a`).
3. While `J` drains `R` (`port_2`), `L` (`port_1`) is not being drained by `J`. Once `L`'s bounded upstream queue reaches capacity `C`, `A`'s `FanoutWriter::write` blocks waiting for `L` to consume a chunk—so `A` can never send the remaining bytes or EOF to `R`.
4. `J` waits for EOF on `R`; `R` waits for `A`; `A` waits for `L`; `L` waits for `J`. This forms a classical circular-wait deadlock whenever intermediate volume exceeds `C`.

## Decision

### 1. Backwards-Compatible Recipe JSON `"inputs"` Extension

Recipe documents gain an optional top-level `"inputs"` array declaring named recipe-level external input ports:

```json
{
  "ref": { "id": "moonwater.clinical-panel-vcf-qc", "version": "0.1.0" },
  "inputs": [
    { "name": "variants", "toStep": "filter_vcf", "toPort": "variants" },
    { "name": "panel", "toStep": "merge_panel", "toPort": "intervals" }
  ],
  "steps": [ ... ],
  "edges": [ ... ]
}
```

- **Schema of each `inputs[i]` entry:**
  - `name`: non-empty string, unique across `inputs`.
  - `toStep`: step ID referencing an entry in `steps`.
  - `toPort`: input port name declared by `toStep`'s pinned tool manifest.
- **1-to-1 explicit external binding:** Each `inputs[i]` binds one unique recipe-level input name to one `(toStep, toPort)` target. Any fan-out of an external input happens explicitly through step `edges` or distinct named inputs.
- **100% backwards compatibility:** When `"inputs"` is omitted/absent, the recipe follows the legacy single-input convention: there must be a unique root step (`in-degree == 0`) whose pinned tool declares exactly 1 input port, and that port receives the caller's single `--input <FILE>` (or stdin) stream. All existing linear and ADR-0009 fan-out recipes continue executing identically with zero schema changes.

### 2. Exact Acyclic DAG Validation Rules

Both Rust (`check_recipe`) and TypeScript (`resolveRecipePipeline` + `validateCatalog`) enforce the same fail-closed validation rules (exit code `EXIT_CONFIG = 3` in CLI):

1. **Step and tool pinning:** Non-empty `steps` array; unique non-empty step IDs; every step references an exact pinned `tool.id@tool.version` with a config valid under that tool's schema.
2. **Edge port & semantic-contract compatibility:** Every edge `(fromStep, fromPort) -> (toStep, toPort)` references existing steps and declared ports, forbids self-loops (`fromStep == toStep` -> `unsupported_topology`), forbids fanning out from two distinct output ports of the same step (`unsupported_topology`), and requires exact `(type.id, type.version)` match plus semantic contract compatibility (including ADR-0009's config-refined `plain-text-fasta-or-fastq` with `format: "fastq"` -> `plain-text-fastq`).
3. **Exact single-binding invariant:** Across the union of declared external `inputs` (or the synthesized single implicit root input when `inputs` is omitted) and `edges`:
   - Every `(toStep, toPort)` target may be bound **at most once** (duplicate binding -> `incompatible_recipe` with `step`, `tool`, `port`).
   - Every declared input port of every step must be bound **exactly once** (missing binding -> `incompatible_recipe` with `step`, `tool`, `port`).
   - Note: for legacy recipes omitting `"inputs"`, having 2 or more steps with `in-degree == 0` fails with `unsupported_topology` (multiple disconnected roots without explicit `"inputs"`).
4. **Acyclicity & deterministic topological ordering:** Kahn's topological sort using a min-heap / lexicographic tie-breaking on step ID must visit all `N` steps. If fewer than `N` steps are visited, the recipe contains a cycle (`unsupported_topology`).
   - Legacy single-root linear/fan-out trees without `"inputs"` preserve declaration-ordered BFS ordering for full backwards compatibility; multi-port / fan-in DAGs use deterministic lexicographic Kahn topological ordering so execution order and error precedence are completely independent of JSON array ordering.
5. **Terminal sinks:** At least one step has `out-degree == 0`.
   - If exactly 1 terminal sink exists, its raw or JSON output bytes are emitted directly.
   - If 2 or more terminal sinks exist, every terminal sink must emit structured JSON (not raw `bytes`) to assemble the canonical ADR-0009 multi-sink JSON bundle (`{"outputs":{...},"recipe":{"id":...,"version":...},"schemaVersion":"1"}\n`).
6. **`check-recipe --json` topology classification:**
   - `"linear"`: legacy single-input tree with `out-degree <= 1` and `in-degree <= 1`.
   - `"fanout"`: legacy single-input tree with `in-degree <= 1` and at least one step with `out-degree >= 2`.
   - `"dag"`: recipe with explicit `"inputs"` or any step with `in-degree >= 2`.

### 3. Provably Deadlock-Free Staged Topological Execution

Execution selects between two modes that are **bit-for-bit identical** in scientific output:

1. **Legacy single-root tree recipes (no `"inputs"` field, `in-degree <= 1` for every step, unique single-port root):**
   - Continue executing over ADR-0005 `bounded_pipe` (linear chains) and ADR-0009 `bounded_fanout` (1-to-N trees) on native targets, with `--input <FILE>` and optional `--decompress gzip`.
2. **Multi-port and fan-in DAG recipes (explicit `"inputs"` array, or any step with `in-degree >= 2`):**
   - Execute deterministically in Kahn's topological order (lexicographic tie-breaking by step ID).
   - Before executing step `s`, every external input port targeting `s` is available and every upstream edge `(u, s)` has already completed and materialized `u`'s output buffer.
   - Single-input steps dispatch via `run_tool` (browser: `MoonwaterAbiV1Adapter`); multi-input steps dispatch via `run_tool_multi` (browser: `MoonwaterAbiV2Adapter`).
   - Reference counts track remaining downstream consumers of each intermediate step's output buffer; as soon as the last consumer of step `u` finishes, `u`'s buffer is dropped immediately to minimize peak memory.
   - **Deadlock freedom:** Execution is single-threaded across DAG edges (while still honoring explicit `--threads N` inside Layer 2 parallel microtools), never waits on any concurrent pipe, and evaluates every step in a valid topological order where all inputs are ready prior to dispatch.
   - **Deterministic error precedence:** The earliest failing step in lexicographic topological order always reports its ADR-0010 structured error (`step`, `tool`, `port`, `kind`, `hint`) deterministically across native, WASI, and browser WASM.

### 4. Machine-Checked Lean 4 Proof (`formal/lean/Moonwater/RecipeDag.lean`)

The staged topological evaluation model is formalized in pure zero-dependency Lean 4 (`v4.36.0`) with zero `sorry`, zero `partial`, and zero custom axioms:

- `topoOrder_edges_forward`: In any valid topological ordering `order`, every edge `(u, v)` satisfies `indexOf u < indexOf v`.
- `stagedEval_all_inputs_ready`: Stepping sequentially through `order`, whenever step `s` executes, every upstream dependency `u` with edge `(u, s)` is already present in the completed set (zero wait-cycles -> deadlock-free on all finite acyclic DAGs, including diamonds and multi-root fan-ins).
- `stagedEval_completes_all`: Staged evaluation completes every node in `order` in exactly `order.length` steps (total termination).
- `tree_has_no_fanin`: If every node has `in-degree <= 1`, no two distinct edges target the same node (formalizing the exact precondition separating ADR-0009 streaming trees from ADR-0011 staged DAGs).

### 5. CLI, ADR-0008 Receipts, Python SDK, and Browser Workbench Parity

- **CLI (`moonwater run-recipe` and `moonwater verify-receipt`):**
  - Multi-input recipes (recipes declaring `"inputs"`) accept repeatable `--input-port <name>=<FILE>` (at most one `-` for stdin). Passing `--input` to a multi-input recipe, omitting a required port, passing an unknown port, or passing `--decompress` to a multi-input recipe fails closed with `EXIT_CONFIG = 3`.
  - Single-root diamond DAGs without `"inputs"` continue accepting `--input <FILE>` (and optional `--decompress gzip`) seamlessly while executing via the deadlock-free staged DAG engine.
- **ADR-0008 provenance receipts (`schemaVersion: "1"`):**
  - Single-input recipes (no `"inputs"` field) continue recording `inputs: {"input": {bytes, sha256}}` (100% backwards-compatible).
  - Multi-input recipes (explicit `"inputs"` field) record every named recipe input port in sorted-key order inside `inputs` (for example, `{"panel": {...}, "variants": {...}}`).
  - `moonwater verify-receipt <receipt.json> --recipe <recipe.json> --input-port <name>=<FILE> ...` verifies the canonical recipe SHA-256, every named input port digest, recomputed output digest, and optional `--output <FILE>` digest identically across any `--threads N`.
- **Python SDK (`python/moonwater`):**
  - `Moonwater.run_recipe(...)` and `moonwater.run_recipe(...)` accept optional `input_ports: Mapping[str, PortInput] | None = None` alongside backwards-compatible `input_bytes` / `input_path`, rejecting ambiguous combinations with `MoonwaterConfigError`.
- **Browser WASM workbench (`web/`):**
  - `resolveRecipePipeline` resolves both `moonwater-abi-v1` and `moonwater-abi-v2` step artifacts, exposes named `recipeInputs`, validates DAG acyclicity and exact single-binding invariants, and runs steps in Kahn topological order inside the isolated Web Worker (no network access).
  - `RecipePages.tsx` renders one clearly labeled input panel per named external port (with fixture presets where available, text editor, and local file upload) and offers `Download receipt (.json)` emitting the exact CLI-compatible ADR-0008 `schemaVersion: "1"` recipe receipt.

## Consequences

### Positive

- Multi-input microtools (`vcf-bed-intersect`, `bed-intersect`, `bed-complement`, `bed-slop`, `vcf-concordance`, `fastq-pair-check`) compose natively inside curated recipes across CLI, WASI, Python, and Browser WASM.
- Deadlock freedom and total termination on all acyclic DAGs are machine-checked by Lean 4's kernel with zero `sorryAx`.
- All 6 existing single-input linear and ADR-0009 fan-out recipes retain 100% backwards-compatible CLI flags, receipts, and bounded streaming execution.
- Zero new external dependencies across Rust, Python, TypeScript, and Lean 4.

### Negative / Trade-offs

- Fan-in / multi-port DAG recipes materialize intermediate step output buffers in memory until their last downstream consumer finishes (rather than streaming concurrently over bounded pipes). This trades peak RAM proportional to live intermediate edges for guaranteed zero-deadlock execution on arbitrary acyclic DAGs, and drops each intermediate buffer as soon as its consumer count reaches zero.
- Opt-in `--decompress gzip` remains restricted to single-input recipes (multi-input recipes decompress individual compressed inputs at the pipeline boundary or via an explicit `moonwater.gzip-decompress` step wired to the compressed port).

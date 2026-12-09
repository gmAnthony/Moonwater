# ADR-0010: Error Contract v2 — Structured Context, Refined Config Kinds, Human Formatting, and PHI-Safe Diagnostics

- **Date:** 2026-12-09
- **Status:** Accepted
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `crates/cli`, `python/moonwater`, `skills/moonwater/SKILL.md`
- **Constitutional basis:** `CONSTITUTION.md` Articles 2, 3, 4, 5, and 6

## Context

Project Moonwater's v1 CLI error contract established deterministic exit codes
(`0` = success, `1` = I/O error, `2` = scientific/format/receipt input error,
`3` = config/usage/recipe error, `4` = execution or arithmetic limit exceeded)
and compact canonical JSON diagnostics on `stderr`:

```json
{"exitCode":2,"kind":"length_mismatch","line":4,"message":"...","record":0}
```

As Moonwater expanded in `v0.2.0` to 14 microtools—including multi-input tools
(`moonwater.bed-intersect`, `moonwater.vcf-bed-intersect`,
`moonwater.fastq-pair-check`) and concurrent linear and 1-to-N fan-out recipes
(ADR-0005, ADR-0007, ADR-0009)—four practical gaps emerged for both clinical
researchers and autonomous coding agents:

1. **Missing structural localization:** Multi-input port names (`a`/`b`,
   `variants`/`regions`, `r1`/`r2`) and failing recipe step IDs (`filter`,
   `qual`, `kmer`) were either folded into free-text messages or absent from
   structured fields, forcing callers to regex-parse human prose.
2. **Coarse `EXIT_CONFIG` (`3`) classification:** Every exit-3 failure emitted
   `kind: "invalid_config"`, conflating unknown tool IDs, CLI usage typos,
   scientific config errors, incompatible recipe port wiring, and unsupported
   graph topologies (cycles or fan-in / diamond DAGs).
3. **Interactive readability vs. agent parsing:** Compact single-line JSON on
   `stderr` is ideal for scripts, Python adapters, and agents, but researchers
   working interactively in a terminal benefit from a concise human-readable
   format option without sacrificing deterministic exit codes.
4. **Explicit privacy and fail-closed boundaries:** Clinical bioinformatics
   teams deploying Moonwater on protected health information (PHI) or
   restricted cohorts need an explicit, tested guarantee that diagnostic
   messages and hints never echo raw biological sequences, quality strings,
   patient/sample/genotype payloads, or unbounded input lines into CI logs or
   stderr sinks.

Error Contract v2 resolves all four gaps in a strictly backwards-compatible
additive schema while leaving all sealed scientific-core crate APIs and WASM
binaries untouched.

## Decision

### 1. Fail-Closed Boundary ("How Much We Handle")

Moonwater enforces a strict fail-closed contract across all microtools,
multi-input tools, boundary decompression, and recipes:

- **Reject, never silently repair or drop:** Malformed grammar (FASTA, FASTQ,
  BED3+, VCF 4.x), truncated records or streams, unopted compressed bytes
  (gzip/bzip2/xz/zstd magic headers without `--decompress gzip`), silent
  chromosome naming mismatches (`chr1` vs `1` under default
  `chromMismatchPolicy: "reject"`), unsigned integer overflow, and execution
  resource ceilings (`--max-*`) always fail closed with a documented non-zero
  exit code and zero corrupted scientific output.
- **No implicit leniency:** Any permissive or recovery behavior (for example,
  `chromMismatchPolicy: "ignore"`, `mismatchPolicy: "report"`,
  `unknownBytePolicy: "keep"`, `ambiguousBasePolicy: "skip"`) MUST be an
  explicit, typed scientific configuration enum—never a silent default, ambient
  environment variable, or heuristic auto-repair (Article 4).
- **Zero panics on untrusted input:** Invalid input, malformed JSON, corrupt
  gzip streams, and exceeded execution limits return structured `CliError`
  values rather than intentional panics (Article 11).

### 2. Canonical Structured JSON Error Schema (Backwards-Compatible)

Every CLI failure emits a single compact canonical JSON object on `stderr` by
default (keys sorted lexicographically, no insignificant whitespace, trailing
newline). Existing v1 consumers that read `exitCode`, `kind`, `message`,
`line`, and `record` remain 100% compatible.

| Key | Type | Presence | Semantics |
| --- | --- | --- | --- |
| `exitCode` | integer (`1` \| `2` \| `3` \| `4`) | Always | Contract exit status code |
| `hint` | string | Optional (omitted when `None`) | Concise, actionable, PHI-safe recovery hint |
| `kind` | string | Always | Stable machine-readable snake_case error kind |
| `line` | integer (1-based) | Optional (omitted when `None`) | 1-based input line number when known |
| `message` | string | Always | Concise, PHI-safe diagnostic message |
| `port` | string | Optional (omitted when `None`) | Named input/output port (`a`, `b`, `regions`, `variants`, `r1`, `r2`, etc.) |
| `record` | integer (0-based) | Optional (omitted when `None`) | 0-based biological record index when known |
| `step` | string | Optional (omitted when `None`) | Recipe `step.id` where validation or execution failed |
| `tool` | string | Optional (omitted when `None`) | Tool ID (or requested `id[@version]` on `unknown_tool`) |

Canonical key order is strictly lexicographical:
`exitCode`, `hint`, `kind`, `line`, `message`, `port`, `record`, `step`, `tool`.
Absent optional fields are omitted (never serialized as `null`).

Example (multi-input BED failure on port `b`):

```json
{"exitCode":2,"kind":"empty_or_inverted_interval","line":2,"message":"port `b`: BED interval [20, 10) is empty or inverted; strict 0-based half-open requires start < end (line 2) (record 1)","port":"b","record":1,"tool":"moonwater.bed-intersect"}
```

Example (fan-out recipe sink hitting an execution limit):

```json
{"exitCode":4,"hint":"Increase the relevant --max-* execution limit if this input size is expected.","kind":"too_many_distinct_kmers","message":"distinct k-mer count exceeded execution limit (2)","step":"kmer","tool":"moonwater.seq-kmer"}
```

#### Actionable Default Hints

High-value error classes attach concise, deterministic, PHI-safe `hint` values:

| Condition (`kind` / `exitCode`) | Canonical `hint` |
| --- | --- |
| `compressed_input` | `Re-run with --decompress gzip if this input is RFC 1952 gzip/BGZF.` |
| `chrom_naming_mismatch` | `Harmonize contig names (for example, chr1 vs 1) or set chromMismatchPolicy to "ignore".` |
| `unknown_tool` | `Run \`moonwater list --json\` to see available microtools.` |
| `unsupported_topology` | `Recipes must form a single-root directed tree (in-degree <= 1 per step).` |
| Configurable `EXIT_LIMIT` (`4`) bounds (`limit_exceeded`, `output_too_large`, `record_too_large`, `line_too_long`, `line_too_large`, `too_many_records`, `too_many_distinct_kmers`, `too_many_leading_empty_lines`) | `Increase the relevant --max-* execution limit if this input size is expected.` |

### 3. Refined `EXIT_CONFIG = 3` Machine `kind` Taxonomy

All configuration, CLI usage, tool-lookup, and recipe-validation errors continue
to exit with status `3` (`EXIT_CONFIG`), and now distinguish five machine-readable
`kind` values:

| `kind` | Exit code | Meaning |
| --- | --- | --- |
| `invalid_usage` | `3` | Unknown subcommand, unknown flag, invalid `--error-format` value, missing/extra positional argument, malformed/duplicate/missing/unknown `--input-port` binding, or mutually exclusive CLI flags |
| `unknown_tool` | `3` | Unknown tool ID or unsupported pinned `tool-id@version` (in `describe`, `run`, `copy`, `vendor`, `verify-receipt`, or `check-recipe`) |
| `invalid_config` | `3` | Invalid tool scientific JSON configuration, invalid `--threads` (e.g. `0`), unsupported `--decompress` codec, invalid `--max-*` integer value, combining `--decompress gzip` with `moonwater.gzip-decompress` or a multi-input tool, or missing `--recipe` for a recipe receipt |
| `incompatible_recipe` | `3` | Invalid recipe JSON structure, missing required recipe fields, unknown step or port reference in an edge, incompatible port `(type.id, type.version)` or `semanticContractRef`, or raw `bytes` terminal sink in a multi-sink fan-out recipe |
| `unsupported_topology` | `3` | Recipe graph violates the ADR-0009 single-root directed tree constraint: self-loop, cycle, multiple roots, disconnected step, fan-out across distinct output ports of one step, or fan-in / diamond DAG (`in-degree > 1`) |

### 4. Execution Presentation Option: `--error-format <json|text>`

`moonwater` accepts a global `--error-format <json|text>` flag (or
`--error-format=<json|text>`) anywhere in `argv` (before or after the
subcommand):

- Default: `json` (preserves full backwards compatibility for existing scripts,
  CI gates, and the Python SDK).
- `text`: renders a concise, deterministic human-readable diagnostic on `stderr`:

```text
error[<kind>] (exit <exitCode>): <message>
  tool: <tool>  step: <step>  port: <port>  line: <line>  record: <record>
  hint: <hint>
```

  - The indented context line is omitted when none of `tool`, `step`, `port`,
    `line`, or `record` are present; present fields appear in the fixed order
    shown above, separated by two spaces.
  - The indented `hint:` line is omitted when `hint` is `None`.
- Passing an unsupported `--error-format` value fails closed with exit code `3`
  and `kind: "invalid_usage"`.
- `--error-format` is strictly an execution presentation setting (Article 4 &
  Article 5): it NEVER alters exit codes, `stdout`, provenance receipts, or
  scientific results.

### 5. PHI-Safe Diagnostics Invariant (Article 3)

In alignment with `CONSTITUTION.md` Article 3 (Privacy and execution
boundaries), Moonwater CLI diagnostics (`message`, `hint`, and context fields)
enforce a strict PHI non-echo invariant on biological data inputs:

- Error messages and hints MUST NOT echo raw biological sequences, Phred quality
  strings, patient/sample/genotype payloads, unvalidated VCF `QUAL` tokens,
  unvalidated FASTQ read IDs, or unbounded raw input lines.
- Diagnostics report only structural coordinates (`tool`, `step`, `port`, `line`,
  `record`), fixed contract token classes, byte counts/limits, or single
  invalid byte hex values where required by a parser grammar rule.
- CLI integration tests (`crates/cli/tests/error_contract.rs`) verify this
  invariant directly by injecting synthetic patient/sequence sentinel tokens
  into malformed FASTA, FASTQ, BED, and VCF inputs and asserting that those
  sentinels never appear on `stderr` in either `json` or `text` mode.

### 6. Python SDK Parity (`python/moonwater/errors.py`)

`MoonwaterError` and its four exit-code subclasses (`MoonwaterIoError`,
`MoonwaterInputError`, `MoonwaterConfigError`, `MoonwaterLimitError`) expose
optional attributes `tool: str | None`, `step: str | None`, `port: str | None`,
and `hint: str | None`, populated automatically by `error_from_process` from
the CLI's canonical JSON `stderr` payload. When present, `tool`, `step`, and
`port` appear concisely in the formatted exception string while leaving the
formatted string unchanged when those fields are absent.

## Consequences

- **Positive:** Agents, workflow engines, and Python callers can programmatically
  localize failures to an exact `tool`, `step`, and `port`, distinguish
  `unknown_tool`, `invalid_usage`, `incompatible_recipe`, and
  `unsupported_topology` without fragile string matching, and surface concise
  recovery `hint`s.
- **Positive:** Interactive researchers can opt into `--error-format text`
  without changing exit codes or stdout contracts.
- **Positive:** Clinical users gain an explicit, regression-tested PHI-safe
  stderr boundary with zero external dependencies and zero `.wasm` binary bloat.
- **Trade-off:** Callers that previously checked `kind == "invalid_config"` for
  unknown tool IDs, CLI flag typos, or recipe topology errors now observe the
  more specific `EXIT_CONFIG` (`3`) kinds (`unknown_tool`, `invalid_usage`,
  `incompatible_recipe`, `unsupported_topology`). All scientific config errors,
  `--threads 0`, unsupported `--decompress` codecs, and missing `--recipe` on
  `verify-receipt` remain `invalid_config` for compatibility.

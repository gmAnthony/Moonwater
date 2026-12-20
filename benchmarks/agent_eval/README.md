# Moonwater AI-Agent MCP Evaluation Harness

Reproducible, zero-dependency Python 3.10+ evaluation suite driving `moonwater mcp` over live newline-delimited JSON-RPC 2.0 stdio against **12 deterministic, synthetic, zero-PHI bioinformatics tasks** (`tasks.json`).

> **Honest Scope Notice (`scientificValidation: "not-provided"`):**
> This harness evaluates **deterministic MCP protocol behavior, contract typing, fail-closed silent-bug guardrails, PHI-safe error/redaction hygiene, provenance receipt verification, and compiled-recipe equivalence**. It is **not** an LLM reasoning benchmark and does **not** establish clinical, diagnostic, or biological validation.

## Task Taxonomy (12 Tasks)

| Category | Count | Task IDs | What is Verified |
| --- | ---: | --- | --- |
| `pipeline_assembly` | 3 | `dag-01-fastq-qc-fanout`, `dag-02-clinical-panel-vcf-dag`, `dag-03-gff-exon-to-mlp-typing` | Recipe validation, fan-out & multi-port DAG execution, and Decision 4A format-resolved port typing (`bed_values` accepted, `tsv` rejected as `incompatible_recipe`). |
| `silent_bug_detection` | 5 | `bug-01-chrom-mismatch-chr1-vs-1`, `bug-02-fastq-mate-swap`, `bug-03-unnormalized-indel-concordance`, `bug-04-compressed-input-no-guess`, `bug-05-somatic-sample-swap` | Explicit guardrail detection vs. naive shell-style baselines (all 5 naive baselines return `bugDetected: false`). |
| `phi_safety_and_recovery` | 2 | `phi-01-malformed-vcf-zero-echo`, `phi-02-float-schema-self-repair` | Zero canary token echo across malformed VCF errors and `moonwater_redact_reproducer`; rejecting JSON float `minMatch` and repairing to string `"0.95"` after `moonwater_describe_tool`. |
| `provenance_and_equivalence` | 2 | `prov-01-receipt-tamper-detection`, `prov-02-compiled-recipe-equivalence` | 1-byte input tamper rejection (`receipt_mismatch` / `digest_mismatch`); `emitOnly: true` `COMPILED_RECIPE_MANIFEST.json` verification and optional native binary SHA-256 parity with `moonwater_run_recipe`. |

## Naive Shell-Style Baselines

Implemented in pure Python stdlib in [`run_agent_benchmark.py`](run_agent_benchmark.py):

- `naive_chrom_overlap` — exact-string `(chrom, pos-1)` vs BED match (`awk`-style), returning `0` overlaps without flagging `chr1` vs `1`.
- `naive_fastq_line_count` — line-count equality (`wc -l`-style), passing swapped mate files silently.
- `naive_vcf_raw_key_match` — raw `(CHROM, POS, REF, ALT)` comparison (`comm`/`awk`-style) without left-alignment/parsimony, silently miscounting equivalent indels.
- `naive_raw_line_count` — byte-level newline counting (`wc -l`-style) on raw gzip bytes without checking magic bytes `\x1f\x8b`.
- `naive_pass_through_sample_pair` — proceeds with no Tumor–Normal genotype concordance check (`verdict: "assumed_matched"`).

## Usage

Run the offline unit tests (no external dependencies):

```bash
python3 -m unittest benchmarks/agent_eval/test_agent_benchmark.py -v
```

Run the live MCP benchmark against a built `moonwater` binary:

```bash
python3 benchmarks/agent_eval/run_agent_benchmark.py \
  --cli-bin ./target/release/moonwater \
  --json-out benchmarks/agent_eval/scorecard.json \
  --md-out benchmarks/agent_eval/scorecard.md
```

Pass `--skip-native-compile` to validate `prov-02`'s `emitOnly: true` workspace manifest without invoking `cargo build`.

To enable the live end-to-end test inside `unittest`, set `MOONWATER_BIN` to a binary implementing `moonwater mcp`:

```bash
MOONWATER_BIN=$PWD/target/release/moonwater \
  python3 -m unittest benchmarks/agent_eval/test_agent_benchmark.py -v
```

## Exit Status & Output Contract

- Exit code `0` only when all executed MCP tasks pass **and** `phiCanaryLeaks == 0`.
- Emits `schemaVersion: "1"` and `scientificValidation: "not-provided"` in both JSON (`--json-out`) and Markdown (`--md-out`) outputs.
- Zero external dependencies (Python 3.10+ stdlib only).

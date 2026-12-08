---
name: moonwater
description: Discover, validate, run, compose, and copy zero-dependency Project Moonwater bioinformatics microtools via the unified `moonwater` CLI.
---

# Using Project Moonwater

Project Moonwater supplies zero-dependency, `#![forbid(unsafe_code)]`,
dual-licensed (`MIT OR Apache-2.0`) Rust bioinformatics microtools with exact
scientific contracts and analytical Big-O complexity bounds.

Always invoke Moonwater through the unified `moonwater` CLI (or copy a tool's
source directly into the target project) rather than guessing flags or
re-implementing parsers ad hoc.

## 1. Discover available tools and schemas

Run `list --json` first to inspect all built-in tools, ports, defaults, and
time/space complexity:

```bash
moonwater list --json
```

Inspect one tool's full contract (including `configSchema`, `resolvedDefaults`,
`complexity`, and examples):

```bash
moonwater describe moonwater.bed-merge --json
moonwater describe moonwater.bed-stats --json
moonwater describe moonwater.seq-detect --json
moonwater describe moonwater.seq-filter --json
moonwater describe moonwater.seq-kmer --json
moonwater describe moonwater.seq-qual --json
moonwater describe moonwater.seq-revcomp --json
moonwater describe moonwater.seq-stats --json
```

## 2. Run a microtool using its exact JSON config

Never guess CLI flags—construct the exact JSON object declared in
`configSchema` and pass it via `--config` (or `--config-file`):

```bash
# Sort and merge BED3+ genomic intervals
moonwater run moonwater.bed-merge \
  --config '{"distance":0}' \
  --input intervals.bed \
  --output merged.bed

# Compute exact genome-wide and per-chromosome BED3+ statistics
moonwater run moonwater.bed-stats \
  --config '{}' \
  --input intervals.bed

# Detect unknown input format before choosing downstream config
moonwater run moonwater.seq-detect \
  --config '{}' \
  --input unknown.fa

moonwater run moonwater.seq-stats \
  --config '{"format":"fasta"}' \
  --input sample.fa

moonwater run moonwater.seq-qual \
  --config '{"encoding":"phred33"}' \
  --input reads.fq

moonwater run moonwater.seq-filter \
  --config '{"format":"fastq","minLength":50,"maxLength":1000000000,"maxNBases":2,"lineWidth":0}' \
  --input reads.fq \
  --output filtered.fq

moonwater run moonwater.seq-revcomp \
  --config '{"format":"fasta","alphabet":"dna","unknownBytePolicy":"reject","lineWidth":0}' \
  --input contigs.fa \
  --output revcomp.fa

moonwater run moonwater.seq-kmer \
  --config '{"format":"fasta","alphabet":"dna","k":21,"canonical":true,"ambiguousBasePolicy":"skip","minCount":1}' \
  --input contigs.fa
```

Execution limits (`--max-record-bytes`, `--max-line-bytes`, `--max-records`,
`--max-distinct-kmers`, `--max-leading-empty-lines`) bound memory and work
without altering scientific results.

## 3. Validate and run multi-step recipes in-process

Validate pinned versions, step configs, and port type + semantic-contract
compatibility before running on large inputs:

```bash
moonwater check-recipe recipes/bed-merge-and-stats.json --json
moonwater run-recipe recipes/bed-merge-and-stats.json --input intervals.bed

moonwater check-recipe recipes/filter-and-stats.json --json
moonwater run-recipe recipes/filter-and-stats.json --input contigs.fa

moonwater check-recipe recipes/filter-revcomp-stats.json --json
moonwater run-recipe recipes/filter-revcomp-stats.json --input contigs.fa

moonwater check-recipe recipes/filter-and-kmer.json --json
moonwater run-recipe recipes/filter-and-kmer.json --input contigs.fa
```

Note: structural/contract compatibility (`"composition":"compatible"`) does
**not** imply whole-workflow scientific validation (`"scientificValidation":"not-provided"`).

## 4. Copy clean source into a user's Rust project (`shadcn/ui` workflow)

When customizing a microtool inside another Rust project, copy the unmodified
source, optional `seqio` / `bedio` dependency, and companion conformance tests:

```bash
# seq-detect uses std only (no seqio/bedio needed)
moonwater copy moonwater.seq-detect \
  --to ./src/moonwater \
  --with-tests \
  --json

# bedio-backed tools (bed-merge, bed-stats)
moonwater copy moonwater.bed-merge \
  --to ./src/moonwater \
  --with-bedio \
  --with-tests \
  --json

# seqio-backed tools (seq-filter, seq-kmer, seq-qual, seq-revcomp, seq-stats)
moonwater copy moonwater.seq-kmer \
  --to ./src/moonwater \
  --with-seqio \
  --with-tests \
  --json
```

Preserve the provenance header in copied files; if you edit the copied source,
update its provenance notice because upstream Moonwater conformance evidence
applies only to the unmodified version.

## 5. Deterministic error handling

All failures emit compact JSON on stderr (`{"exitCode":N,"kind":"...","message":"..."}`)
with stable exit codes:

| Exit code | Meaning | Action |
| --- | --- | --- |
| `0` | Success | Consume stdout / `--output` |
| `2` | Scientific/format input error (e.g. `compressed_input`, `empty_or_inverted_interval`, `too_few_fields`, `invalid_chrom`, `invalid_alphabet_byte`, `invalid_base`, `invalid_quality_score`, `length_mismatch`, `missing_header`) | Inspect `line`/`record` in stderr JSON; run `moonwater.seq-detect` and decompress `.gz` input at the caller boundary if `compressed_input` |
| `3` | Invalid config, unknown tool/version, or incompatible recipe | Run `moonwater describe <tool> --json` and fix the JSON config or recipe |
| `4` | Resource/arithmetic limit exceeded (`record_too_large`, `line_too_long`, `too_many_records`, `too_many_distinct_kmers`, `too_many_leading_empty_lines`, `overflow`) | Raise `--max-record-bytes` / `--max-line-bytes` / `--max-records` / `--max-distinct-kmers` / `--max-leading-empty-lines` explicitly or report the bound |
| `1` | I/O error | Check file paths and permissions |

## 6. Scientific rules

- Never guess input format (`fasta` vs `fastq`) silently—run `moonwater.seq-detect`
  when format is unknown, decompress if `compressed`, and pass `format` explicitly.
- Never coerce `null` summary fields (e.g. `n50: null` on empty input) to `0`.
- Never claim scientific validation or measured benchmarks unless explicitly
  recorded in the tool's evidence.

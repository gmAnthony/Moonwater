# `moonwater` — Zero-Dependency Typed Python Interface

A thin, Python 3.10+ standard-library-only interface to the Moonwater
bioinformatics CLI ([Constitution Article 11](../CONSTITUTION.md#article-11-one-core-practical-interfaces-and-inspectable-source)).

- **Zero runtime dependencies:** pure Python 3.10+ stdlib (`subprocess`, `json`, `dataclasses`, `pathlib`, `shutil`, `typing`).
- **One scientific core:** delegates every scientific computation to the compiled Rust `moonwater` executable rather than reimplementing scientific algorithms in Python.
- **Explicit scientific contracts:** never silently guesses sequence format (`"fasta"` vs `"fastq"`), Phred encoding (`"phred33"` vs `"phred64"`), or compression; preserves explicit `None` (`null`) values on empty inputs instead of coercing them to `0`.
- **Execution settings separated from scientific parameters:** memory and output ceilings are passed via `ExecLimits` and never alter scientific results of valid inputs.
- **PEP 561 typed:** ships a `py.typed` marker and frozen dataclass / `TypedDict` models for all 9 built-in tools, recipes, and vendoring.
- **License:** `MIT OR Apache-2.0`.

## Prerequisites & Setup

Build the `moonwater` CLI binary from the repository root:

```bash
cargo build --locked -p moonwater-cli --bin moonwater
```

Use directly from the repository without installing packages:

```bash
export PYTHONPATH="$PWD/python"
export MOONWATER_BIN="$PWD/target/debug/moonwater"
```

Or install in editable mode into a Python 3.10+ environment (offline, no dependencies):

```bash
pip install --no-build-isolation --no-deps -e ./python
```

## Binary Discovery Order

`Moonwater` resolves the `moonwater` executable deterministically in the following order:

1. Explicit `binary=...` argument passed to `Moonwater(binary="/path/to/moonwater")`.
2. `MOONWATER_BIN` environment variable (locates the executable only—never alters scientific configuration or defaults).
3. `shutil.which("moonwater")` on `PATH`.

If the configured or discovered binary cannot be found or executed, `MoonwaterBinaryNotFoundError` is raised.

## Quickstart

```python
from pathlib import Path
import moonwater
from moonwater import ExecLimits, Moonwater

# Module-level helpers (use MOONWATER_BIN or PATH)
det = moonwater.seq_detect(b">contig1\nACGTACGT\n")
assert det.format == "fasta"
assert det.compression is None

stats = moonwater.seq_stats(b">contig1\nACGTACGT\n", format="fasta")
print(stats.record_count, stats.n50, stats.gc_bases, stats.mean_length)

# Explicit None preservation on empty inputs (never coerced to 0)
empty = moonwater.seq_stats(b"", format="fasta")
assert empty.min_length is None
assert empty.n50 is None

# Pass a pathlib.Path to stream directly from disk in Rust
client = Moonwater(binary="./target/debug/moonwater")
bed_summary = client.bed_stats(
    Path("crates/bed-stats/fixtures/unsorted.bed"),
    limits=ExecLimits(max_records=1_000_000),
)
print(bed_summary.chrom_count, bed_summary.merged_bases)

# Validate and execute a pinned multi-step recipe in-process
check = client.check_recipe("recipes/filter-and-stats.json")
raw_json = client.run_recipe(
    "recipes/filter-and-stats.json",
    input_path="crates/seq-filter/fixtures/contigs.fa",
)
```

## Available Helpers (All 9 Shipped Microtools)

| Helper | Tool ID | Input | Return Type |
| --- | --- | --- | --- |
| `seq_detect(data)` | `moonwater.seq-detect` | `bytes \| Path` | `SeqDetectResult` |
| `seq_stats(data, *, format=...)` | `moonwater.seq-stats` | `bytes \| Path` | `SeqStatsResult` |
| `seq_qual(data, *, encoding=...)` | `moonwater.seq-qual` | `bytes \| Path` | `SeqQualResult` |
| `seq_filter(data, *, format=..., ...)` | `moonwater.seq-filter` | `bytes \| Path` | `bytes` |
| `seq_revcomp(data, *, format=..., ...)` | `moonwater.seq-revcomp` | `bytes \| Path` | `bytes` |
| `seq_kmer(data, *, format=..., ...)` | `moonwater.seq-kmer` | `bytes \| Path` | `SeqKmerResult` |
| `bed_merge(data, *, distance=0)` | `moonwater.bed-merge` | `bytes \| Path` | `bytes` |
| `bed_stats(data)` | `moonwater.bed-stats` | `bytes \| Path` | `BedStatsResult` |
| `gzip_decompress(data)` | `moonwater.gzip-decompress` | `bytes \| Path` | `bytes` |

Low-level schema-driven methods are also available on `Moonwater` (and at module level):
`list_tools()`, `describe(tool_id)`, `run(tool_id, config, ...)`, `check_recipe(path)`, `run_recipe(path, ...)`, `vendor_list()`, and `vendor(tool_id, out_dir, *, force=False)`.

## Structured Error Handling

Every non-zero exit from `moonwater` is decoded from its structured JSON stderr payload into a typed exception carrying `.exit_code`, `.kind`, `.message`, `.line`, and `.record`:

| Exception | Exit Code | Meaning |
| --- | --- | --- |
| `MoonwaterIoError` | `1` | File or stream I/O failure |
| `MoonwaterInputError` | `2` | Malformed FASTA/FASTQ/BED/gzip input or rejected alphabet/quality/overwrite |
| `MoonwaterConfigError` | `3` | Invalid scientific config JSON, CLI usage, unknown tool, or incompatible recipe |
| `MoonwaterLimitError` | `4` | Execution or arithmetic limit exceeded (`ExecLimits`) |
| `MoonwaterBinaryNotFoundError` | `None` | `moonwater` executable could not be found or executed |

## Provenance & Validation Notes

- Exact scientific outputs (`SeqDetectResult`, `SeqStatsResult`, `SeqQualResult`, `SeqKmerResult`, `BedStatsResult`, and raw transform bytes) come verbatim from the resolved `moonwater` binary.
- Convenience floating-point properties (`mean_length`, `gc_fraction_total`, `gc_fraction_called`, `mean_q`, `mean_merged_length`, `redundancy_ratio`) are derived locally from the exact integer counts and are intentionally excluded from canonical JSON (`to_dict()`).
- Recipe composition checks (`check_recipe`) validate structural port types and semantic contracts; they do not establish whole-workflow scientific validation (`scientificValidation` is surfaced explicitly).

## Running Tests

```bash
cargo build --locked -p moonwater-cli --bin moonwater
PYTHONPATH=python MOONWATER_BIN=$PWD/target/debug/moonwater \
  python3 -m unittest discover -s python/tests -v
```

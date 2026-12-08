# Project Moonwater Benchmark Harness

Zero-dependency, reproducible benchmark suite measuring **elapsed time**,
**throughput**, **variability (median + IQR)**, **peak memory (RSS / WASM
linear memory)**, **artifact size**, and **WASM compile/copy/execute breakdown**
in accordance with [CONSTITUTION.md](../CONSTITUTION.md) (Article 9).

## Quick start

Run from the repository root (requires Rust, Python 3.10+, and Node 22):

```bash
# Fast smoke benchmark (~3 MB synthetic datasets, takes a few seconds)
python3 benchmarks/run_benchmarks.py --preset quick

# Standard workload (~75.5 MB FASTQ + ~32.2 MB FASTA + ~11.3 MB BED3 + gzip/BGZF), saving full JSON + Markdown
python3 benchmarks/run_benchmarks.py \
  --preset standard \
  --out benchmarks/results/local-standard.json \
  --markdown benchmarks/results/local-standard.md

# Compare workspace default opt-level="z" against native opt-level=3
python3 benchmarks/run_benchmarks.py --preset standard --native-opt-level 3 --skip-wasm

# Include pure-Python stdlib baselines (and single-threaded `seqkit -j 1` if installed)
python3 benchmarks/run_benchmarks.py --preset standard --compare-references
```

## Presets

| Preset | Native FASTQ | Native FASTA | Native BED3 | WASM FASTQ / FASTA / BED3 | Warmup (Native / WASM) + Reps |
| --- | --- | --- | --- | --- | --- |
| `quick` | 10k reads (~3.0 MB) | 400 contigs (~2.6 MB) | 50k intervals (~1.1 MB) | 5k / 250 / 25k | 1 / 3 + 5 |
| `standard` | 250k reads (~75.5 MB) | 5k contigs (~32.2 MB) | 500k intervals (~11.3 MB) | 30k / 1k / 100k | 1 / 3 + 7 |
| `large` | 1M reads (~302 MB) | 20k contigs (~129 MB) | 2M intervals (~45.2 MB) | 50k / 1.5k / 200k | 1 / 3 + 7 |

All workloads are generated on the fly in a temporary directory from a fixed
seed (`--seed 20261208`) so large test files are never committed to Git:

- **FASTA/FASTQ template pool**: drawn from a 262 KiB mixed-case DNA pool (~1% N),
  plus a dedicated **skewed `seq-kmer` FASTQ** workload (~1% point substitutions
  over a 64 KiB template pool) to stress hash tables with singleton sequencing-error
  21-mers alongside solid repeats.
- **BED3+ interval pairs**: 24 human-like chromosomes (`chr1`..`chr22`, `chrX`,
  `chrY`) with hotspot clusters (~35–50% overlapping/touching) emitted in both
  shuffled and pre-sorted ASCII `(chrom, start, end)` order.
- **Gzip & BGZF compressed streams**: deterministic level-6 single-member RFC 1952
  gzip of the synthetic FASTQ workload and genuine multi-member BGZF (64 KiB
  uncompressed blocks with `FEXTRA` `BC` subfields + final 28-byte empty BGZF EOF
  block) of the unsorted BED3 workload. For WebAssembly runs, uncompressed inputs
  are sliced at complete record/line boundaries to stay safely below the 10 MiB
  `WASM_MAX_OUTPUT_BYTES` decompression-bomb ceiling.

## What is measured

- **Native CLI (`os.wait4` + `time.perf_counter_ns`):**
  - Wall-clock median, IQR, min, max, throughput in SI `MB/s` ($10^6$ B/s), and
    records/s in **warm OS page cache (in-RAM)** after warmup (includes OS
    process spawn and buffered file I/O; short-lived `seq-detect` CLI runs are
    explicitly noted as startup-dominated; `gzip-decompress` throughput is
    reported on compressed input bytes).
  - Per-process Peak RSS via `ru_maxrss` (Linux KiB and macOS bytes normalized
    automatically). *Note: on Linux, `wait4(ru_maxrss)` has a lower bound equal
    to the spawning Python process's RSS (~15–17 MiB) when the Rust child uses
    less memory than Python; on `--preset standard`/`large` or on macOS, RSS
    above that floor reflects actual child growth.*
  - Release executable size on disk.
  - Covers all 9 shipped microtools—`moonwater-bed-merge`, `moonwater-bed-stats`,
    `moonwater-gzip-decompress` (single-member gzip FASTQ + multi-member BGZF
    BED3), `moonwater-seq-detect` (1 KB vs multi-MB to empirically check $O(1)$
    scaling), `moonwater-seq-filter`, `moonwater-seq-kmer` (uniform template pool
    + skewed ~1% error spectrum), `moonwater-seq-qual`, `moonwater-seq-revcomp`,
    and `moonwater-seq-stats`—plus in-process recipes
    (`recipes/bed-merge-and-stats.json`, `recipes/filter-and-stats.json`,
    `recipes/filter-and-kmer.json`, and `recipes/filter-revcomp-stats.json`).
- **WebAssembly (`benchmarks/wasm_bench.mjs` on Node V8):**
  - Cold `WebAssembly.compile` time (`compileMs`).
  - Host allocation + buffer copy into WASM linear memory (`copyInMs`).
  - Pure in-memory `mw_execute` core time (`executeMs`, plus core `MB/s`) after
    3 V8 tier-up warmup runs (Liftoff → TurboFan steady state).
  - Output extraction + `mw_dealloc` (`copyOutMs`, plus end-to-end `MB/s`).
  - Peak WASM linear memory size (`memory.buffer.byteLength`), `.wasm` byte size,
    and verification of `0` host imports across all 9 WASM modules.

## Publishing measured results into the catalog

Per Constitution Article 9, **do not publish timings from noisy shared CI
runners as official catalog budgets**. From a quiet local machine, publishing
takes one command:

```bash
# Run standard benchmarks and write measured entries directly into crates/*/moonwater-tool.json
npm run bench:publish
# (equivalent to: python3 benchmarks/run_benchmarks.py --preset standard --apply-to-manifests)
```

Or apply a previously saved JSON report without re-running:

```bash
python3 benchmarks/run_benchmarks.py --apply-from benchmarks/results/local.json
```

Then commit the updated `crates/*/moonwater-tool.json` manifests on a branch
and open a PR—`.github/workflows/seal.yml` will automatically rebuild WASM,
re-seal the web catalog, and run CI validation.

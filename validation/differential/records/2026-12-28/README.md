# Cross-validation and fuzzing run, 2026-12-28

Run by hand on `main` at `c36c29a52de6` (v1.7.0), with one fix to the fuzz harness from the
same branch (the interval generator could jitter a start past the contig end; Moonwater rightly
rejected the inverted interval). No tool code changed.

Machine: Linux x86_64, 4 vCPUs, Python 3.13.18, debug `moonwater` build.
References (Ubuntu 24.04 packages): samtools 1.19.2, bcftools 1.19, bedtools v2.31.1,
seqkit v2.3.0, bgzip and tabix 1.19 (htslib), gzip 1.12.

| Suite | Command | Result |
| --- | --- | --- |
| Differential | `python3 validation/differential/run_differential.py --require-all-refs` | 63 / 63 passed (36 exact agreement, 27 deliberate divergence) |
| Fuzzing | `python3 validation/differential/fuzz_differential.py --require-all-refs --seed N --cases 100`, N = 1…5 | 8,500 / 8,500 checks matched, 0 divergences |
| Malformed input | `python3 validation/differential/ugly_data_gauntlet.py` | 28 / 28 passed |
| Oracles | every `validation/*/verify_reference.py`, with the references on `PATH` | all 42 scripts passed, with no live reference check skipped |

`differential.json` and `fuzz-seed-*.json` are the scripts' own JSON reports. This is component
verification, not scientific or clinical validation.

# Cross-validation and fuzzing run, 2026-12-30

Run on `main` at `ee7bc9bea26e` (v1.7.0, after P1 Waves 1–3; Wave 4 changes zero Rust/WASM tool code).

Machine: Linux x86_64 (`Linux-6.18.65-x86_64-with-glibc2.39`), 4 vCPUs, Python 3.12.16, release `target/release/moonwater` build.
References: samtools 1.19.2, bcftools 1.19, bedtools v2.31.1, seqkit v2.3.0, bgzip and tabix 1.19 (htslib), gzip 1.12, jellyfish 2.3.1, cutadapt 4.4, fastp 0.23.4, gffread 0.12.7.
Optional extended references not installed on this machine: `torch`, `CrossMap`, `modkit` (`skippedFamilies: ["tier3-extended (torch, CrossMap, modkit not found)"]`).

| Suite | Command | Result |
| --- | --- | --- |
| Differential | `python3 validation/differential/run_differential.py --moonwater-bin target/release/moonwater --require-all-refs --json-out validation/differential/records/2026-12-30/differential.json` | 94 / 94 passed (65 exact agreement, 29 deliberate divergence, 0 failed) |
| Fuzzing | `python3 validation/differential/fuzz_differential.py --cli-bin target/release/moonwater --require-all-refs --seed N --cases 50 --json validation/differential/records/2026-12-30/fuzz-seed-N.json`, N = 1…5 | 14,500 / 14,500 checks matched across 20 suites (48 fuzzed tools), 0 divergences |
| Malformed input | `python3 validation/differential/ugly_data_gauntlet.py` (saved to `gauntlet.txt`) | 38 / 38 passed (0 failed, 0 skipped) |
| Oracles | `MOONWATER_REQUIRE_REFS=1` across all 53 `validation/*/verify_reference.py` scripts | 53 / 53 passed |

`differential.json`, `fuzz-seed-*.json`, and `gauntlet.txt` are the scripts' own outputs. This is component
verification, not scientific or clinical validation.

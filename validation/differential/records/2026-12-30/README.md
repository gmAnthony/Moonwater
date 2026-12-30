# Cross-validation and fuzzing run, 2026-12-30

Run on `hardening/p0-p1-verification-and-proofs` at merge commit `137014973fa9` (v1.7.0, 55 catalog tools, after integrating PR #199 Goal 6 Phase 6.1 with P0 and P1 Waves 1–4). The full 5-seed fuzz JSON reports (`fuzz-seed-1..5.json`) were recorded immediately before merging PR #199 at `ee7bc9bea26e` (52 tools, 48 fuzzed tools); a post-merge fuzz smoke test (`--seed 1 --cases 5`) was then run against `137014973fa9`.

Machine: Linux x86_64 (`Linux-6.18.65-x86_64-with-glibc2.39`), 4 vCPUs, Python 3.12.16, release `target/release/moonwater` build.
References: samtools 1.19.2, bcftools 1.19, bedtools v2.31.1, seqkit v2.3.0, bgzip and tabix 1.19 (htslib), gzip 1.12, jellyfish 2.3.1, cutadapt 4.4, fastp 0.23.4, gffread 0.12.7.
Optional extended references not installed on this machine: `torch`, `CrossMap`, `modkit` (`skippedFamilies: ["tier3-extended (torch, CrossMap, modkit not found)"]`).

| Suite | Command | Result |
| --- | --- | --- |
| Differential | `python3 validation/differential/run_differential.py --moonwater-bin target/release/moonwater --require-all-refs --json-out validation/differential/records/2026-12-30/differential.json` | 97 / 97 passed (68 exact agreement, 29 deliberate divergence, 0 failed) |
| Fuzzing (pre-merge full run, `ee7bc9bea26e`) | `python3 validation/differential/fuzz_differential.py --cli-bin target/release/moonwater --require-all-refs --seed N --cases 50 --json validation/differential/records/2026-12-30/fuzz-seed-N.json`, N = 1…5 | 14,500 / 14,500 checks matched across 20 suites (48 fuzzed tools), 0 divergences |
| Fuzzing (post-merge smoke, `137014973fa9`) | `python3 validation/differential/fuzz_differential.py --cli-bin target/release/moonwater --require-all-refs --seed 1 --cases 5` | 290 / 290 checks matched across 20 suites, 0 divergences |
| Malformed input | `python3 validation/differential/ugly_data_gauntlet.py --moonwater target/release/moonwater --require-all-refs` (saved to `gauntlet.txt`) | 38 / 38 passed (0 failed, 0 skipped) |
| Oracles | `MOONWATER_REQUIRE_REFS=1 MOONWATER_BIN=$PWD/target/release/moonwater` across all 57 `validation/*/verify_reference.py` scripts | 57 / 57 passed |

`differential.json`, `fuzz-seed-*.json`, and `gauntlet.txt` are the scripts' own outputs. This is component
verification, not scientific or clinical validation.

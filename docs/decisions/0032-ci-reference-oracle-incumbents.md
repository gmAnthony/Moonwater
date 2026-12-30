# ADR-0032: Community Reference Incumbents as CI Test Oracles

- **Date:** 2026-12-29
- **Status:** Accepted (Approved by maintainer on 2026-12-29, closing [#181](https://github.com/gmAnthony/Moonwater/issues/181))
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `.github/workflows/ci.yml`, `.github/workflows/differential-verification.yml`, `validation/`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 2 (Evidence Before Claims), 10 (Strong Self-Containment — Deliberate Exceptions), and 12 (Versioning & Human Authority)

---

## 1. Context

Moonwater's validation suite includes 37 auto-discovered `validation/*/verify_reference.py` scripts, a 67-case live differential suite (`validation/differential/run_differential.py`), a 10-suite property-based differential fuzzer covering all 31 cross-validated tools (`validation/differential/fuzz_differential.py`), and a 28-case adversarial parser suite (`validation/differential/ugly_data_gauntlet.py`).

Previously, PR CI (`.github/workflows/ci.yml`) did not install Ubuntu 24.04's bioinformatics reference packages (`samtools`, `bcftools`, `bedtools`, `seqkit`, `tabix`, `gzip`). As a result:

1. Live incumbent comparisons inside `validation/*/verify_reference.py` printed a warning and skipped on PRs.
2. `run_differential.py --require-all-refs`, `fuzz_differential.py --require-all-refs`, and `ugly_data_gauntlet.py --require-all-refs` only ran manually or on a weekly scheduled workflow.

Because [Constitution Article 10](../../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions) requires a recorded maintainer decision for external test harnesses and reference toolchains, this ADR records the explicit approval and scope boundary.

---

## 2. Decision

1. **Approved CI-only test oracle dependencies (Ubuntu 24.04 apt):**
   CI workflows may install Ubuntu 24.04's pinned community bioinformatics reference tools (`samtools 1.19.2`, `bcftools 1.19`, `bedtools v2.31.1`, `seqkit v2.3.0`, `tabix`/`bgzip 1.19`, and `gzip 1.12`) strictly as **non-shipped test oracles** during verification.
   - **Hard boundary:** None of these packages are ever linked into, wrapped by, or shipped with Moonwater's Rust crates, `Cargo.lock`, static binaries, Python wheels, or zero-import WASM artifacts (`scripts/ci/check-deps.py` remains unchanged and mandatory).
   - **Honest evidence:** Passing differential and fuzz checks proves conformance against pinned incumbent versions, never clinical or biological validation (`scientificValidation: "not-provided"`).

2. **PR and `main` CI gate (`.github/workflows/ci.yml`):**
   Whenever the Rust or `validation/**` surface changes, PR CI installs the pinned Ubuntu 24.04 reference packages, verifies their versions on `PATH`, runs all auto-discovered `validation/*/verify_reference.py` scripts with live incumbents available, and runs:
   - `python3 validation/differential/run_differential.py --moonwater-bin "$PWD/target/debug/moonwater" --require-all-refs`
   - `python3 validation/differential/fuzz_differential.py --cli-bin "$PWD/target/debug/moonwater" --require-all-refs`
   - `python3 validation/differential/ugly_data_gauntlet.py --moonwater "$PWD/target/debug/moonwater" --require-all-refs`

3. **Nightly deep-fuzzing workflow (`.github/workflows/differential-verification.yml`):**
   Upgrades the scheduled live-incumbent workflow from weekly to **nightly** (`0 6 * * *` UTC), running `fuzz_differential.py --require-all-refs --cases 100` with both a deterministic baseline seed (`1`) and a fresh UTC date-derived seed (`date -u +%Y%m%d`), alongside `run_differential.py --require-all-refs`, `ugly_data_gauntlet.py --require-all-refs`, and all auto-discovered `validation/*/verify_reference.py` oracles.

4. **Verification table freshness in PR CI:**
   `.github/workflows/ci.yml` triggers the web verification checks (`levels.test.ts`) on changes to `crates/**/*.rs` and `validation/**` so `web/src/verification/levels.json` cannot go stale on Rust-only or validation-only PRs.

---

## 3. Consequences

- Every Rust or validation PR now gets automated live cross-validation against `samtools`, `bcftools`, `bedtools`, `seqkit`, `bgzip`/`tabix`, and `gzip` in under one additional minute (reusing the already-compiled `target/debug/moonwater` binary).
- Regressions in byte/semantic agreement with community incumbents or adversarial malformed-input handling fail closed on PRs rather than waiting for manual sweeps.
- Zero impact on Moonwater's zero-dependency scientific core, offline execution guarantees, or WASM zero-import surface.

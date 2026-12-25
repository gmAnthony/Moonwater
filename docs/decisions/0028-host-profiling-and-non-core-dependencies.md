# ADR-0028: Approved Host Profiling Tooling & Non-Component Repository Dependencies (Issue #136)

- **Date:** 2026-12-24
- **Status:** Accepted (2026-12-24)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Tracking issue:** [gmAnthony/Moonwater#136](https://github.com/gmAnthony/Moonwater/issues/136)
- **Scope:** Maintainer/agent host profiling and benchmarking tooling; non-component repository tooling, scripts, and test/benchmark harnesses (strictly outside shipped scientific-core microtool crates)
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 9 (Measured Efficiency), 10 (Strong Self-Containment, Deliberate Exceptions), and 12 (Versioning & Human Authority)

---

## 1. Context

`CONSTITUTION.md` Article 10 and `AGENTS.md` require a recorded maintainer decision before introducing new dependencies, including host profiling tools, test harnesses, or build tooling.

Issue `#136` asked two practical questions for ongoing performance engineering (`#134`, `#135`, `#138`, `#139`, `#141`, `#142`):

1. May maintainers and coding agents use standard host profiling and benchmarking tools (e.g., Linux `perf`, `valgrind --tool=callgrind`, macOS `sample`, Node `--cpu-prof`, `hyperfine`) during local/VM investigations without adding them to `Cargo.toml`, shipped artifacts, or CI gates?
2. How strictly should Moonwater's zero-dependency ethos apply to non-component repository infrastructure (benchmark harnesses, profiling scripts, test/oracle runners, website/docs tooling) compared to shipped scientific-core microtools?

On 2026-12-24, the founding maintainer clarified the governing boundary:

- **Zero external dependencies inside shipped scientific-core components is the core invariant** (copy-pasteable `shadcn/ui`-style microtools, zero transitive trees, `#![forbid(unsafe_code)]`, native + WASM portability, enforced by `scripts/ci/check-deps.py`).
- **Outside shipped components**, bringing a lean dependency or host tool into the repository for profiling, benchmarking, validation, or non-core repository workflows is acceptable when justified, while still keeping overall dependencies small, pinned, and auditable.

---

## 2. Decision

### 2.1 Shipped Scientific-Core Components (Unchanged — Strict Zero-Dependency Default)

- All shipped scientific-core crates (`moonwater-seqio`, `moonwater-bedio`, `moonwater-vcfio`, `moonwater-gffio`, `moonwater-wasm-abi`, and all plain-text scientific microtools) remain **strictly zero external dependencies**, `#![forbid(unsafe_code)]`, offline, and portable across `native`, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
- Optional format adapters (`flate2` / `miniz_oxide` / `crc32fast` boundary under [ADR-0004](0004-gzip-decompression-adapter-dependency.md) for `gzip-decompress`, `bgzf-compress`, `bamio`, `bcfio`) remain mechanically restricted by `scripts/ci/check-deps.py`.
- Any new dependency entering **any** shipped component crate or `.wasm` binary still requires an explicit, individual Article 10 ADR with full transitive closure, license, WASM support, and replacement strategy.

### 2.2 Pre-Approved Host Profiling & Benchmarking Tools (Host-Only)

Maintainers and agents are pre-approved to install and run the following **host-only** profiling, benchmarking, and differential-oracle tools during development, investigation, and benchmark recording:

| Category | Pre-Approved Host Tools | Permitted Scope | Prohibited Scope |
| --- | --- | --- | --- |
| **Native CPU / Cache Profiling** | Linux `perf` (`perf stat`, `perf record`, `perf report`), `valgrind --tool=callgrind` / `cachegrind`, macOS `sample`, Xcode `Instruments` (`xctrace`) | Local workstation / dev VM profiling; reports committed under `benchmarks/results/` | Never added to `Cargo.toml`, `Cargo.lock`, shipped binaries, `.wasm` artifacts, or mandatory CI gates |
| **WASM / JS Profiling** | Node.js built-in `--cpu-prof`, `--prof`, `--trace-wasm`, browser DevTools Performance profiler | Node/browser WASM hot-path analysis | Never shipped in `@moonwater/wasm` or `web/` runtime bundles |
| **CLI Benchmarking** | `hyperfine`, Python 3.10+ stdlib harnesses (`os.wait4` / `time.perf_counter_ns`), `/usr/bin/time -v` (Linux) / `/usr/bin/time -l` (macOS) | Reproducible timing & RSS measurement | Never required to build or run shipped Moonwater binaries |
| **Reference Bioinformatics Oracles** | `samtools`, `bcftools`, `bedtools`, `seqkit`, `tabix`, `bgzip`, `gzip`, `pigz` | Differential validation (`validation/`) and reference comparison benchmarks (`benchmarks/`) | Never invoked at runtime by shipped Moonwater tools |

**Operating rules for host tools:**
- Record the exact tool version (e.g., `samtools 1.19.2`, `Node v22.23.5`, `perf 6.x`) in any committed benchmark or profiling report (Constitution Article 9).
- Host profiling tools may only run on synthetic, appropriately licensed public, or explicitly authorized datasets (Constitution Article 3).
- In-repo zero-dependency timing instrumentation remains preferred whenever repeatable per-stage attribution is needed across both Linux and macOS without elevated kernel permissions (e.g., `perf_event_paranoid` restrictions in containers/VMs).

### 2.3 Non-Component Repository Dependencies (Build-Time, Test/Oracle, Website, Tooling)

For dependencies that **do not** enter shipped microtool crates or `.wasm` binaries (e.g., `web/` frontend/build tooling, Python/Node test harnesses, benchmark utilities, or optional dev scripts):

1. **Prefer stdlib / zero-dep first:** Keep benchmark scripts and CI helpers on Python 3.10+ stdlib or Node.js built-ins whenever clean and practical (as in `benchmarks/run_benchmarks.py` and `benchmarks/run_v170_cohort_bench.py`).
2. **Keep non-component dependencies small:** When a non-component dependency saves substantial engineering time or provides specialized tooling (e.g., Playwright, ESLint, Vite, or a lean benchmark/validation utility), it may be proposed and adopted without treating it like a shipped-core exception, provided:
   - It is **completely isolated** from shipped scientific-core crates (verified by `scripts/ci/check-deps.py`),
   - Its version and lockfile entry are pinned (`package-lock.json` / `Cargo.lock` / requirements pin),
   - Its license is permissive / compatible and noted in the PR description, and
   - Overall transitive footprint stays intentionally small.

---

## 3. Consequences

- Closes [gmAnthony/Moonwater#136](https://github.com/gmAnthony/Moonwater/issues/136).
- Unblocks maintainers and agents to use `perf`, `valgrind --tool=callgrind`, macOS `sample`, Node `--cpu-prof`, `hyperfine`, and reference bioinformatics CLI oracles (`samtools`, `bcftools`, `seqkit`, etc.) without per-invocation approval delays.
- Preserves Moonwater's core differentiator—**strictly zero external dependencies inside shipped scientific-core microtool components**—while avoiding unnecessary friction on non-shipped developer and benchmark tooling.

# ADR-0012: Optional Format Adapters Evaluation (BGZF/Gzip/Zstd Output & Read-Only BAM/CRAM Inspection)

- **Date:** 2026-12-10
- **Status:** Accepted (2026-12-10 — Option 1A `bgzf-compress` & Option 2A `bam-stats` approved; `zstd` & `CRAM` deferred)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** Optional boundary adapters (`scripts/ci/check-deps.py`, `crates/bgzf-compress*`, `crates/bam-stats*`, and CLI/WASM boundaries) — shipped scientific-core crates remain strictly zero-dependency
- **Constitutional basis:** `CONSTITUTION.md` Article 10 (External Dependencies — Optional Adapter Classification), Article 3 (Offline & Privacy by Construction), Article 11 (`#![forbid(unsafe_code)]`)

> **Governance note:** Maintainer disposition was recorded by [Anthony Miller](https://github.com/gmAnthony) on **2026-12-10** under [Constitution Article 10](../../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions) and [Article 12](../../CONSTITUTION.md#article-12-versioning-human-authority-and-release). **Option 1A (`moonwater.bgzf-compress`)** and **Option 2A (`moonwater.bam-stats`)** are **Approved** with **0 new external crates** added to `Cargo.lock` (reusing only the ADR-0004 pure-Rust `flate2 1.1.11` / `miniz_oxide 0.9.1` baseline); **`zstd`** and **`CRAM`** are **Deferred**; **`rust-htslib` (Option 2C)** is **Rejected**. Each adapter remains gated on its own approved tool contract (`specs/tools/<tool>-v1.md`) and strict `scripts/ci/check-deps.py` isolation.

## 1. Context & Constitutional Boundary

Through `v0.4.0`, Project Moonwater ships 22 experimental microtools across six domains, four zero-dependency format crates (`moonwater-seqio`, `moonwater-bedio`, `moonwater-vcfio`, `moonwater-gffio`), and 8 curated recipes (linear, fan-out, and multi-port DAGs). Every shipped scientific-core crate enforces:

- **0 external dependencies** in its transitive closure (mechanically gated by `scripts/ci/check-deps.py` under [Constitution Article 10](../../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions)).
- **`#![forbid(unsafe_code)]`** across all scientific-core crates and CLI modules ([Constitution Article 11](../../CONSTITUTION.md#article-11-one-core-practical-interfaces-and-inspectable-source)), with `unsafe` confined solely to the single reviewed FFI boundary in `crates/wasm-abi`.
- **Offline, zero-upload execution** across native binaries, `wasm32-unknown-unknown` (Chrome WASM at [moonwater.dev](https://moonwater.dev)), and `wasm32-wasip1` ([Constitution Articles 3 and 5](../../CONSTITUTION.md#article-3-privacy-and-execution-boundaries)).

The sole external dependency currently approved in the workspace is recorded in [ADR-0004](0004-gzip-decompression-adapter-dependency.md): `flate2 1.1.11` (`default-features = false, features = ["rust_backend"]`), isolated strictly to three **Optional Adapter** crates (`moonwater-gzip-decompress`, `moonwater-gzip-decompress-wasm`, and `moonwater-cli`).

### Current Pinned External Baseline (`Cargo.lock`)

| Crate | Pinned Version | License | Role |
| --- | --- | --- | --- |
| `flate2` | `1.1.11` | `MIT OR Apache-2.0` | Pure-Rust RFC 1952/1951 gzip & DEFLATE wrapper (`default-features = false, features = ["rust_backend"]`) |
| `miniz_oxide` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` | Pure-Rust RFC 1951 DEFLATE inflation/deflation engine (`#![forbid(unsafe_code)]`) |
| `crc32fast` | `1.5.6` | `MIT OR Apache-2.0` | IEEE CRC32 checksum (SIMD on native x86/aarch64, pure Rust on WASM) |
| `adler2` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` | Pure-Rust Adler-32 checksum used by `miniz_oxide` |
| `simd-adler32` | `0.3.10` | `MIT` | Adler-32 helper pulled by `miniz_oxide` |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` | Compile-time configuration macro used by `crc32fast` |

### Why `v0.5.0` Evaluates Two Optional Boundary Families

As outlined in the [Roadmap](../roadmap.md), real-world clinical, LMIC, and pipeline adoption surfaces two recurring boundary gaps that sit *outside* Moonwater's plain-text scientific core:

1. **Compressed Output Boundary (`gzip` / `BGZF` vs. `zstd`):** Moonwater currently decompresses gzip/BGZF at the *input* boundary (`moonwater.gzip-decompress` and `--decompress gzip`), but streaming transforms (`vcf-filter`, `vcf-normalize`, `bed-merge`, `seq-filter`, `seq-trim`, `redact`) emit uncompressed plain text. Supporting deterministic compressed output unlocks end-to-end compressed streaming pipelines and `bgzip`/`tabix`-compatible outputs without shelling out to external binaries or breaking [ADR-0008](0008-self-certifying-provenance-receipts.md) SHA-256 receipts.
2. **Read-Only Alignment Summary Inspection (`bam-stats` vs. `cram`):** Clinical and LMIC teams routinely inspect binary alignment files (`.bam`) for basic QC (`flagstat`-style counts, MAPQ and read-length distributions) before downstream analysis. Evaluating whether a strictly read-only alignment inspection boundary belongs in Moonwater—and with what dependency trade-off—requires weighing zero-new-crate ownership against community ecosystem reuse (`noodles`) while rejecting C FFI and network-fetching codecs.

**Non-negotiable invariant:** Regardless of which options are approved below, **all shipped scientific-core crates** (`seqio`, `bedio`, `vcfio`, `gffio`, `wasm-abi`, and all core `seq-*`, `bed-*`, `vcf-*`, `gff-*`, `fastq-pair-check`, and `redact` microtools) **MUST remain at 0 external dependencies and `#![forbid(unsafe_code)]`**, mechanically enforced by `scripts/ci/check-deps.py`.

---

## 2. Compressed Output Boundary (`gzip` / `BGZF` vs. `zstd`)

### Option 1A — Deterministic `moonwater.bgzf-compress` Reusing ADR-0004 `flate2` (Recommended: APPROVE)

Build an optional output-boundary adapter microtool (`moonwater.bgzf-compress`, plus its thin `moonwater-abi-v1` WASM wrapper) reusing the exact `flate2 1.1.11` (`default-features = false, features = ["rust_backend"]`, backed by `miniz_oxide 0.9.1` and `crc32fast 1.5.6`) already pinned in `Cargo.lock` under [ADR-0004](0004-gzip-decompression-adapter-dependency.md).

#### Technical Design & Determinism Contract

- **Zero new external crates:** `Cargo.lock` stays at the exact 6 pure-Rust crates already approved in [ADR-0004](0004-gzip-decompression-adapter-dependency.md). `flate2::write::DeflateEncoder` (pure-Rust `miniz_oxide` DEFLATE) and `flate2::Crc` (delegating to `crc32fast`) already provide every primitive needed—no additional direct or transitive crates are added.
- **Dual explicit format modes:**
  - `format: "bgzf"` (default): SAMv1 §4.1 Blocked GNU Zip Format. Input bytes are partitioned into fixed deterministic uncompressed chunks (standard `bgzip` block payload of `65,280` bytes / `0xFF00`, bounded below the 64 KiB SAMv1 §4.1 limit so every compressed block satisfies `BSIZE = block_len - 1 <= 65,535` even on incompressible data). Each block emits the exact 18-byte BGZF header (`ID1=0x1f`, `ID2=0x8b`, `CM=0x08`, `FLG=0x04` (`FEXTRA`), `MTIME=0`, deterministic `XFL`, `OS=255`, `XLEN=6`, `SI1='B'`, `SI2='C'`, `SLEN=2`, `BSIZE`), raw DEFLATE `CDATA`, `CRC32`, and `ISIZE`, terminated by the standard 28-byte empty BGZF EOF block.
  - `format: "gzip"`: Standard single-member RFC 1952 gzip stream with deterministic fixed header fields (`MTIME = 0`, deterministic `XFL`, `OS = 255`, no `FNAME`/`FCOMMENT`).
- **Explicit scientific configuration ([Article 4](../../CONSTITUTION.md#article-4-explicit-inputs-outputs-and-provenance)):**
  - `format`: `"bgzf" | "gzip"` (explicit default `"bgzf"`).
  - `compressionLevel`: integer `0..=9` (explicit default `6`, where `0` = stored/no compression and `1..=9` = DEFLATE compression levels). No environment variables (such as `GZIP`), timestamps, filenames, or platform OS markers may influence output bytes.
- **Cross-target bit-for-bit reproducibility ([Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees)):** Because `miniz_oxide 0.9.1` is pure deterministic Rust (`#![forbid(unsafe_code)]`) with fixed block boundaries and zero ambient header metadata, identical inputs and configuration produce byte-for-byte identical `.gz`/`.bgz` streams across Linux `x86_64`, macOS `arm64`, `wasm32-wasip1`, and Chrome `wasm32-unknown-unknown`. This preserves end-to-end [ADR-0008](0008-self-certifying-provenance-receipts.md) SHA-256 receipt verification (`moonwater verify-receipt`) even across compressed outputs.
- **Downstream ecosystem compatibility:** Outputs validate cleanly with `samtools`, `bgzip -t`, `tabix`, `bcftools`, `gzip -t`, and `moonwater.gzip-decompress` (round-trip identity: `gzip-decompress(bgzf-compress(x)) == x`).
- **Targets, safety, and footprint:**
  - Supports native, `wasm32-unknown-unknown` (0 host imports), and `wasm32-wasip1`.
  - `#![forbid(unsafe_code)]` across all Moonwater adapter code.
  - Estimated WASM module size: **~120–150 KiB** under `opt-level = "z"` (unmeasured estimate scaled from ADR-0004's measured `122,091 B` `moonwater_gzip_decompress_wasm.wasm`, since `miniz_oxide` deflate adds encoder tables alongside or instead of inflate tables; actual size will be measured upon implementation).
- **Immediate pipeline value:** Directly unlocks compressed end-to-end streaming outputs for `vcf-filter`, `vcf-normalize`, `bed-merge`, `seq-filter`, `seq-trim`, and `redact` in both linear and [ADR-0011](0011-multi-port-recipes-and-dag-execution.md) multi-port recipes.

**Recommendation:** **APPROVE** Option 1A. It adds zero external crates, zero C toolchain requirements, and zero `unsafe` code in Moonwater, while closing the most practical gap in end-to-end genomics pipelines.

---

### Option 1B — `zstd` Framing (`zstd` / `zstd-safe` C FFI vs. Pure-Rust `ruzstd`) (Recommended: DEFER)

We evaluated two candidate paths for Zstandard (RFC 8878) framing:

1. **`zstd` / `zstd-safe` (`zstd-sys` C bindings):**
   - Pulls bundled C `libzstd` source, `cc` / `pkg-config` build scripts, and extensive `unsafe` FFI across the compression boundary.
   - Breaks Moonwater's zero-C-toolchain build requirement and `wasm32-unknown-unknown` browser portability (compiling C `libzstd` to freestanding WASM requires Emscripten/clang cross-toolchains and violates our zero-host-import WASM model).
2. **Pure-Rust `ruzstd`:**
   - Historically decode-focused; its streaming encoder is significantly newer and less battle-tested for bit-exact cross-platform compression determinism than `flate2` + `miniz_oxide`.
   - Adds new external crates to `Cargo.lock` and increases WASM bundle weight for a format with limited native adoption in core genomics tools.
3. **Ecosystem reality:** Standard bioinformatics interchange and indexing (`htslib`, `samtools`, `bcftools`, `bedtools`, `tabix`, `IGV`) overwhelmingly standardize on BGZF/gzip rather than `zstd`. Users archiving outputs in `zstd` on native workstations can pipe Moonwater stdout directly to system `zstd` without expanding Moonwater's dependency surface.

**Recommendation:** **DEFER** `zstd` framing. Revisit only if a mature, audited, `#![forbid(unsafe_code)]` pure-Rust deterministic RFC 8878 encoder emerges with demonstrated genomics demand, or if the maintainer explicitly approves a native-only adapter tier in a future ADR.

---

## 3. Read-Only Alignment Summary Inspection (`bam-stats` vs. `cram`)

### Scope Alignment (Constitution Articles 1–2 & Roadmap Scope Criterion)

Under the [Roadmap](../roadmap.md) Scope Criterion (*Specification vs. Empirical Heuristics*) and Ecosystem Stewardship principles:

- **In scope (closed-form specification):** Read-only alignment summary inspection (`moonwater.bam-stats`, and optionally plain-text `moonwater.sam-stats`) computes exact, deterministic counts from SAMv1 §4.2 record headers and fields:
  - Flag summary counts corresponding to `samtools flagstat` (total primary/secondary/supplementary records, QC-failed, duplicates, mapped, paired, read1/read2, properly paired, both-mapped, singletons, mate-on-different-chrom, mate-on-different-chrom with `MAPQ >= 5`).
  - Exact read-length summary (`min`, `max`, `totalBases`, `mean`/exact integer sums) and exact `MAPQ` (`0..=255`) histogram, plus optional per-reference mapped/unmapped counts (mirroring `samtools idxstats` without requiring a `.bai` index) and CIGAR operation totals.
  - Because every output field is an exact integer function of the SAMv1 binary specification, two independent implementations *must* agree bit-for-bit on every valid BAM file.
- **Explicitly out of scope:** Sequence alignment, duplicate marking, base quality recalibration, variant calling, BAM sorting/indexing, or BAM writing. Those remain the domain of established community tools (`htslib`/`samtools`, `bwa-mem`, `minimap2`, `fgumi`, `noodles`).

Real-world alignment files in clinical and LMIC labs are overwhelmingly BGZF-compressed binary BAM (`.bam`). Below we evaluate three concrete architectural paths for read-only BAM inspection, followed by CRAM.

---

### Option 2A — Pure-Rust Read-Only `moonwater.bam-stats` Reusing ADR-0004 `flate2` (0 New External Crates)

Decode the BGZF container using ADR-0004's already-pinned `flate2 1.1.11` (`MultiGzDecoder` with explicit `max_output_bytes` bomb guard) and parse the SAMv1 §4.2 binary BAM stream directly in a compact, `#![forbid(unsafe_code)]` Moonwater crate.

- **SAMv1 §4.2 binary layout is compact and closed-form:**
  1. 4-byte magic (`b"BAM\x01"`), `u32_le l_text` + `l_text` bytes of SAM header text (validated or skipped in bounded chunks without unbounded retention), `u32_le n_ref`, and `n_ref` reference records (`u32_le l_name`, NUL-terminated `name`, `u32_le l_ref`).
  2. Repeated length-prefixed alignment records: `u32_le block_size`, fixed 32-byte little-endian header (`refID`, `pos`, `l_read_name`, `mapq`, `bin`, `n_cigar_op`, `flag`, `l_seq`, `next_refID`, `next_pos`, `tlen`), followed by `read_name[l_read_name]`, `u32_le[n_cigar_op]` CIGAR ops, `(l_seq + 1) / 2` packed 4-bit SEQ bytes, `l_seq` QUAL bytes, and remaining auxiliary tags (skipped or scanned strictly via checked SAMv1 §4.2.4 tag-type lengths, including `CG:B,I` long-CIGAR overflow awareness per SAMv1 §4.2.2).
- **Strengths:**
  - **0 new external crates** in `Cargo.lock` (exact same 6 ADR-0004 crates).
  - Full **`#![forbid(unsafe_code)]`**, copy-pasteable single-crate source (`shadcn/ui` style), and complete control over checked arithmetic and defensive limits (record-size ceiling, header-size ceiling, decompression-bomb ceiling).
  - Estimated Chrome WASM footprint of **~130–160 KiB** (unmeasured estimate: ADR-0004's `122 KiB` `flate2`/`miniz_oxide` inflate core plus ~10–35 KiB for the compact binary reader and exact accumulators), enabling fast **zero-upload local BAM QC** directly in Chrome on clinical or LMIC workstations.
  - Straightforward differential verification against `samtools flagstat` (and `samtools stats` basic summary fields) on both synthetic edge-case BAMs and public real-world slices.
- **Trade-offs / Risks:**
  - Moonwater owns and maintains the read-only BAM binary parser (~500–800 LOC) rather than reusing an upstream community BAM parser.
  - Requires dedicated malformed-input and fuzzing coverage (truncated blocks, negative/out-of-range `refID`, integer overflow in `l_seq`/`n_cigar_op`/`block_size`, corrupt aux tag lengths, `CG` long-CIGAR tags, trailing garbage after EOF) under [Constitution Article 2](../../CONSTITUTION.md#article-2-evidence-before-claims).

---

### Option 2B — Optional Adapter Wrapping `noodles-bam` + `noodles-bgzf` (`MIT`, Pure Rust, `#![forbid(unsafe_code)]`)

Classify `moonwater-bam-stats` as an Article 10 **Optional Adapter** delegating BGZF and BAM decoding to Michael Macias's `zaeleus/noodles` crates (`noodles-bam` + `noodles-bgzf`, configured with pure-Rust DEFLATE so no C `libz` or `libdeflate` is pulled in).

- **Strengths:**
  - **Strong Ecosystem Stewardship ([Roadmap](../roadmap.md)):** Reuses the flagship community-maintained pure-Rust bioinformatics format suite rather than authoring another BAM binary decoder; benefits from upstream SAMv1 edge-case maintenance (including `CG` long-CIGAR, CSI/BAI compatibility if ever needed, and broad spec conformance).
  - Pure Rust (`MIT` license, `#![forbid(unsafe_code)]` across `noodles` core crates) with support for native, `wasm32-unknown-unknown`, and `wasm32-wasip1` when configured with pure-Rust DEFLATE features (avoiding C `libdeflate` or `flate2/zlib`).
- **Trade-offs / Risks:**
  - **Transitive crate graph expansion:** Pulling `noodles-bam` + `noodles-bgzf` introduces an estimated **~20–35 additional external crates** into `Cargo.lock` (`noodles-core`, `noodles-sam`, `noodles-bam`, `noodles-bgzf`, `noodles-csi`, `bstr`, `bitflags`, `byteorder`, `memchr`, etc.; exact count depends on the pinned release and feature set and MUST be audited from a resolved `Cargo.lock` prior to acceptance).
  - **Larger WASM binary & copy-paste friction:** Shipping full BAM/SAM record abstractions (`noodles-sam` alignment model, header parser, aux value parsers) produces a substantially larger WASM artifact than a dedicated ~600 LOC read-only accumulator and cannot be copied as a self-contained single source module.
  - **Audit & pinning obligation ([Article 10](../../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions)):** Requires auditing every transitive crate's license, `unsafe` usage (e.g., `memchr`/`bstr`), MSRV compatibility, feature flags (verifying no `zlib-rs` unsafe or C `libz` sneaks in), and allowlisting the exact transitive closure in `scripts/ci/check-deps.py`.

---

### Option 2C — `rust-htslib` (C `htslib` FFI) (Recommended: REJECT)

Wrapping `rust-htslib` (which links C `htslib` via `hts-sys`):

- Requires a C compiler toolchain (`cc`, `bindgen`/`cmake`) plus system or vendored C libraries (`libz`, `libbz2`, `liblzma`, and optional `libcurl`/S3/GCS plugins that actively conflict with [Article 3](../../CONSTITUTION.md#article-3-privacy-and-execution-boundaries) zero-network guarantees unless stripped at build time).
- Introduces an extensive `unsafe` C FFI surface across every record read, failing [Article 11](../../CONSTITUTION.md#article-11-one-core-practical-interfaces-and-inspectable-source)'s strict `#![forbid(unsafe_code)]` posture without a compelling safety justification.
- **Cannot run in `wasm32-unknown-unknown`** (Chrome browser workbench) or standard zero-C-toolchain `wasm32-wasip1`, breaking [Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees) target parity and Moonwater's zero-upload clinical browser mission.

**Recommendation:** **REJECT** Option 2C. Users needing full `htslib` capabilities on native servers should invoke `samtools` or `rust-htslib` directly outside Moonwater.

---

### CRAM Inspection (`cram-stats`) (Recommended: DEFER)

We evaluated whether read-only CRAM v3.0/v3.1 inspection should be scoped alongside BAM in `v0.5.0`:

1. **Offline & zero-network conflict ([Article 3](../../CONSTITUTION.md#article-3-privacy-and-execution-boundaries)):** Reference-based CRAM decoding requires resolving reference sequences by MD5 checksum (`M5` tags). Standard CRAM ecosystems (`htslib`, ENA Refget) default to or encourage implicit HTTP fetches when a local reference cache is missing. While an explicit local `reference` port via [ADR-0007](0007-multi-input-contracts-and-wasm-abi-v2.md) `moonwater-abi-v2` could enforce offline execution, that adds mandatory multi-file reference-MD5 indexing complexity before a single alignment record can be counted.
2. **Multi-codec complexity & attack surface ([Article 10](../../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions)):** CRAM containers multiplex multiple specialized compression codecs (`rANS 4x8`, `rANS 4x16`, canonical Huffman, `bzip2`, `lzma`, `fqzcomp`, `name tokenizer`, arithmetic coding). Implementing these in-house is out of scope, and pulling pure-Rust `noodles-cram` plus `bzip2`/`lzma` decoders substantially expands `Cargo.lock`, C/unsafe exposure (for `bzip2-sys`/`lzma`), and WASM module size.

**Recommendation:** **DEFER** CRAM inspection for `v0.5.0`. Recommend `samtools` or `noodles-cram` upstream for CRAM workflows. Revisit only if concrete user demand justifies a dedicated future ADR specifying a mandatory local `reference` input port (`moonwater-abi-v2`), pure-Rust codec subset, and verified zero-network isolation.

---

## 4. Side-by-Side Evaluation Matrix & Maintainer Decision Checklist

### Evaluation Matrix

| Candidate / Option | New Crates in `Cargo.lock` | License | Unsafe Code | Native + Browser WASM + WASI | Offline / Zero-Upload | Maintenance & Audit Risk | Recommendation |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **1A: `bgzf-compress` reusing ADR-0004 `flate2`** | **0** (reuses exact 6 ADR-0004 crates) | `MIT OR Apache-2.0` (existing `miniz_oxide` / `adler2` / `simd-adler32` unchanged) | `#![forbid(unsafe_code)]` in Moonwater + `miniz_oxide` (SIMD in `crc32fast` on native only, already approved in ADR-0004) | Yes — all 3 targets; est. ~120–150 KiB WASM | Yes — 100% offline, deterministic `MTIME=0`, receipt-compatible | Low — small BGZF framing layer (~200–350 LOC) over audited `flate2`/`miniz_oxide` | **APPROVE** |
| **1B: `zstd` (`zstd-safe` C FFI / `ruzstd`)** | `zstd-safe`: C `libzstd` + build scripts; `ruzstd`: ~5–15 crates | `MIT` (`ruzstd` / `zstd`), `BSD-3-Clause` (`libzstd`) | Extensive C FFI (`zstd-safe`); pure Rust (`ruzstd`) | `zstd-safe`: No browser WASM; `ruzstd`: Yes, immature encoder | Yes | High (`zstd-safe` FFI/build) or Moderate (`ruzstd` encoder maturity vs. low genomics demand) | **DEFER** |
| **2A: `bam-stats` pure-Rust decoder reusing ADR-0004 `flate2`** | **0** (reuses exact 6 ADR-0004 crates) | `MIT OR Apache-2.0` (Moonwater) + ADR-0004 baseline | `#![forbid(unsafe_code)]` in Moonwater | Yes — all 3 targets; est. ~130–160 KiB WASM | Yes — 100% offline, local browser BAM QC | Moderate — Moonwater owns & fuzzes ~500–800 LOC read-only SAMv1 §4.2 binary decoder | **Maintainer choice (2A vs. 2B)** |
| **2B: `bam-stats` optional adapter via `noodles-bam` + `noodles-bgzf`** | Est. **~20–35** pure-Rust crates (exact lockfile audit required before merge) | `MIT` (`noodles-*`) + permissive transitive deps (to audit) | `#![forbid(unsafe_code)]` in `noodles` core; transitive crates (`memchr`/`bstr`) require audit | Yes — all 3 targets (with pure-Rust DEFLATE feature); larger WASM bundle | Yes — 100% offline | Moderate — upstream parser maturity vs. larger transitive lockfile & upgrade surface | **Maintainer choice (2A vs. 2B)** |
| **2C: `bam-stats` via `rust-htslib` (C `htslib` FFI)** | C `htslib` + `cc`/`bindgen` + `libz`/`libbz2`/`liblzma` | `MIT` (`rust-htslib`) + `MIT`/`BSD` (`htslib`) | Extensive `unsafe` C FFI | **No** — breaks `wasm32-unknown-unknown` & zero-C builds | Risk of `libcurl`/Refget unless stripped at build time | High — C toolchain, unsafe memory boundary, broken target matrix | **REJECT** |
| **CRAM inspection (`cram-stats`)** | Large (`noodles-cram` + multi-codec `bzip2`/`lzma`/`rANS`) | Mixed permissive (depends on codecs) | Likely `unsafe` if C `bzip2`/`lzma` used | Poor WASM size & codec footprint | Requires mandatory local `reference` port to prevent Refget fetches | High — reference MD5 resolution + multi-codec attack surface | **DEFER** |

*Note: All WASM sizes and transitive crate counts for unimplemented candidates are engineering estimates (not measured artifacts) per [Constitution Article 2](../../CONSTITUTION.md#article-2-evidence-before-claims). Exact byte sizes and `Cargo.lock` closures will be measured and recorded before any implementation PR merges.*

---

### Decision (Recorded 2026-12-10 — Anthony Miller)

On **2026-12-10**, founding maintainer [Anthony Miller](https://github.com/gmAnthony) recorded the following binding disposition under [Constitution Article 10](../../CONSTITUTION.md#article-10-strong-self-containment-deliberate-exceptions) and [Article 12](../../CONSTITUTION.md#article-12-versioning-human-authority-and-release):

1. **Q1 — Compressed Output (`moonwater.bgzf-compress`): APPROVED — Option 1A.**
   - Implement `moonwater.bgzf-compress` (`crates/bgzf-compress` and `crates/bgzf-compress-wasm`, `moonwater-abi-v1`, `#![forbid(unsafe_code)]`) supporting explicit `format: "bgzf" | "gzip"` (default `"bgzf"`) and explicit `compressionLevel: 0..=9` (default `6`).
   - Reuse **only** the already-approved [ADR-0004](0004-gzip-decompression-adapter-dependency.md) pure-Rust `flate2 1.1.11` (`default-features = false, features = ["rust_backend"]`) dependency — **0 new external crates** added to `Cargo.lock`.
   - Extend `APPROVED_ADAPTER_CRATES` in `scripts/ci/check-deps.py` to allow `moonwater-bgzf-compress` and `moonwater-bgzf-compress-wasm`, while keeping `APPROVED_EXTERNAL_CRATES` unchanged (6 pure-Rust crates) and keeping every shipped scientific-core crate at **0 external dependencies**.
2. **Q2 — Read-Only Alignment Inspection (`moonwater.bam-stats`): APPROVED — Option 2A.**
   - Implement `moonwater.bam-stats` as a pure-Rust, `#![forbid(unsafe_code)]`, read-only SAMv1 §4.2 BAM summary adapter reusing ADR-0004 `flate2 1.1.11` with **0 new external crates** in `Cargo.lock` (Option 2B `noodles` not selected for `v0.5.0`; Option 2C `rust-htslib` rejected).
3. **Q3 — Deferred Formats (`zstd`, `CRAM`) & Rejected C FFI (`rust-htslib`): CONFIRMED.**
   - **`zstd` output framing** (Option 1B) and **`CRAM` inspection** are **Deferred**; recommend upstream `zstd`, `samtools`/`htslib`, and `noodles` for those formats.
   - **`rust-htslib` C FFI** (Option 2C) is **Rejected** due to C toolchain requirements, `unsafe` FFI boundaries, and loss of `wasm32-unknown-unknown` browser parity.
   - **Zero new external crates** are added to `Cargo.lock` by this ADR.

---

### Pre-Implementation Gate

Implementation of each approved adapter must satisfy all of the following before merging:

1. **Approved tool contract first:** Publish and approve `specs/tools/<tool>-v1.md` defining exact inputs, outputs, deterministic serialization, explicit scientific config, defensive execution limits, and error codes (`specs/tools/bgzf-compress-v1.md` for `moonwater.bgzf-compress`).
2. **Strict core isolation:** Update `scripts/ci/check-deps.py` so every shipped scientific-core crate continues asserting **0 external dependencies**, `APPROVED_EXTERNAL_CRATES` stays at the exact 6 ADR-0004 crates, and each approved adapter crate is explicitly listed with its ADR-0012 reference.
3. **Safety & malformed-input validation:** Enforce `#![forbid(unsafe_code)]` on all new Moonwater crates, include structured malformed-input/config and invariant tests (plus fuzz targets for binary BAM/BGZF boundaries), and verify exact target parity across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
4. **Differential evidence:** Verify `moonwater.bgzf-compress` outputs against `bgzip`/`gzip` round-trips and `moonwater.gzip-decompress`, and verify `moonwater.bam-stats` exact `flagstat`/summary agreement against pinned `samtools` in `validation/` and the [Differential Characterization](../differential-characterization.md) suite.

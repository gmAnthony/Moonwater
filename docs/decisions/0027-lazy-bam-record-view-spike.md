# ADR-0027: Zero-Copy `BamRecordView` & Deferred Background BAM Verification Spike (Issue #144)

- **Date:** 2026-12-24
- **Status:** Accepted (2026-12-24) — **Tier 2 Deferred Verification Dropped/Deferred; Tier 1 Synchronous Zero-Copy `BamRecordView<'a>` Retained as Optional Follow-Up**
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Tracking issue:** [gmAnthony/Moonwater#144](https://github.com/gmAnthony/Moonwater/issues/144) (gated on [gmAnthony/Moonwater#135](https://github.com/gmAnthony/Moonwater/issues/135))
- **Scope:** `crates/bamio/src/{reader,record}.rs`, `crates/bam-{stats,filter,redact,depth,allele-counts,umi-stats,chimeric}/src/lib.rs`, `crates/cli/src/receipt.rs` (only if Tier 2 / indexed-slice receipts were ever adopted), `docs/decisions/0027-lazy-bam-record-view-spike.md`
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1 (Priorities & Trade-offs), 2 (Evidence Before Claims), 3 (Privacy & Execution Boundaries), 4 (Explicit Inputs, Outputs, and Provenance), 5 (Portability & Numerical Guarantees), 7 (Scientific Configuration and Models), 11 (`#![forbid(unsafe_code)]`), and 12 (Versioning & Human Authority)

---

## 1. Context & Empirical Gate Result (Issue #135)

Issue `#144` proposed evaluating whether read-only and filtering BAM tools could skip eager per-record parsing/validation on unread fields (such as `read_name`, `SEQ`, `QUAL`, and `AUX`) via a zero-copy `BamRecordView` paired with background deferred verification before emitting final outputs/receipts.

Before implementing any concurrency or receipt-contract complexity, we measured the exact single-threaded (`1T`) per-stage cost of `record_parse_validate` on the `108.79 MB` (`800,000` reads, `3,121` BGZF blocks) `tumor_800k.bam` corpus in [`benchmarks/results/v1.7.0-per-stage-breakdown.md`](../../benchmarks/results/v1.7.0-per-stage-breakdown.md) (`stage_profile.json`):

| Tool | `record_parse_validate` (ms) | Core Sum (no `--receipt`) | **`record_parse_validate` % (no receipt)** | With `--receipt` Sum (ms) | **`record_parse_validate` % (with receipt)** | Dominant Stage (no receipt) |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **`bam-stats`** | `77.37 ms` | `1509.30 ms` | **`5.13%`** | `2215.02 ms` | **`3.49%`** | `bgzf_inflate` (`86.74%`) |
| **`bam-filter`** | `85.18 ms` | `9591.57 ms` | **`0.89%`** | `10808.73 ms` | **`0.79%`** | `bgzf_deflate` (`82.49%`) |
| **`bam-redact`** | `88.78 ms` | `13982.08 ms` | **`0.63%`** | `15498.32 ms` | **`0.57%`** | `bgzf_deflate` (`84.14%`) |

**Empirical conclusion:** Across all three BAM workloads, the *entire* `record_parse_validate` stage—including both data copying/zero-filling and structural validation—falls well below the **`10%`** decision gate (`5.13%` on `bam-stats`, `0.89%` on `bam-filter`, `0.63%` on `bam-redact`). Furthermore, auditing `BamReader::next_record` shows that almost all of that `5.13%` is **per-record data movement and zero-filling**, not validation arithmetic (~3–5 ns/record, `< 0.5%` of wall time).

---

## 2. Complete Inventory of Eager Checks in `BamReader::next_record`

Audited in `crates/bamio/src/reader.rs:1089-1254` and `crates/bamio/src/record.rs:593-884`:

| # | Line(s) | Check / Operation | Failure Kind | Mandatory for Framing? | Actual Cost Driver |
| ---: | --- | --- | --- | --- | --- |
| 1 | `reader.rs:1096-1107` | Read 4-byte `block_size` (`read_exact_or_eof`) | `TruncatedBamRecord` | **Yes** | Per-record `read_chunk` dispatch #1 |
| 2 | `reader.rs:1110-1115` | `block_size < 32` | `InvalidRecordFraming` | **Yes** | 1 branch (~0.3 ns) |
| 3 | `reader.rs:1117-1118` | Read 32-byte fixed header (`read_exact_record`) | `TruncatedBamRecord` | **Yes** | Per-record `read_chunk` dispatch #2 + 32 B copy |
| 4 | `reader.rs:1134-1141` | `ref_id < -1 \|\| ref_id >= n_ref` | `InvalidRefId("ref_id")` | No (deferred-eligible if unread) | 2 integer comparisons (~0.5 ns) |
| 5 | `reader.rs:1142-1149` | `next_ref_id < -1 \|\| next_ref_id >= n_ref` | `InvalidRefId("next_ref_id")` | No (deferred-eligible if unread) | 2 integer comparisons (~0.5 ns) |
| 6 | `reader.rs:1150-1155` | `l_read_name == 0` | `InvalidReadName` | No (needed only for NUL check) | 1 branch (~0.3 ns) |
| 7 | `reader.rs:1157-1178` | `min_block_size = 32 + l_read_name + 4*n_cigar_op + ceil(l_seq/2) + l_seq <= block_size` (+ overflow) | `InvalidRecordFraming` | Needed if any variable section after `read_name` is accessed | 6 integer ops (~2 ns) |
| 8 | `reader.rs:1181-1189` | Read `l_read_name` bytes into `buf.read_name[..rn_len]`; check `read_name[rn_len - 1] != 0` | `TruncatedBamRecord` / `InvalidReadName` | No (if `read_name` unread) | Per-record `read_chunk` dispatch #3 + copy |
| 9 | `reader.rs:1192-1213` | Read `n_cigar_op * 4` bytes into `[0u8; 1024]` stack buffer; validate `(word & 0xF) <= 8`; push into `buf.cigar: Vec<u32>` | `TruncatedBamRecord` / `InvalidCigarOp` | No (if CIGAR unread) | **High:** stack zero-init + `read_chunk` #4 + loop decode + `Vec::push` |
| 10 | `reader.rs:1216-1236` | `buf.data.clear(); buf.data.resize(tail_total, 0);` + `read_exact_record(&mut buf.data[..tail_total])` | `TruncatedBamRecord` / `Overflow` | Must advance cursor by `tail_total` | **Highest:** per-record zero-fill (`memset` ~150–250 B) + `read_chunk` #5 + `memcpy` |

**Key architectural insight:** `BamReader::next_record` does **not** eagerly validate `SEQ` nibbles, `QUAL` values, interior NULs in `read_name`, or `AUX` tag framing (`AUX` framing is validated lazily only when `aux_iter()`, `aux_raw_iter()`, or `effective_cigar_ops()` on a `CG`-sentinel is invoked). Thus pure arithmetic checks (#4–#7) cost only ~3–5 ns/record (`~2.4–4.0 ms` across 800,000 reads), whereas **data movement** (5× `read_chunk` calls + `[0u8; 1024]` stack zero-init + `buf.data.resize(..., 0)` + copying unread `read_name`/`SEQ`/`QUAL`/`AUX` bytes out of the inflated BGZF block) accounts for nearly all of the `77–89 ms` measured in `record_parse_validate`.

---

## 3. Per-Tool BAM Field Access Matrix

Audited across all 6 read-only and filter BAM microtools:

| Tool | Fixed 32 B Fields Touched | `read_name` | `cigar` | `seq` | `qual` | `aux` | Bytes Skipped / Untouched per Record (typical 150 bp read ~255 B) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **`bam-stats`** | `flag`, `ref_id`, `next_ref_id`, `mapq`, `l_seq` | Never | Every record (+ `CG` sentinel) | **Never** (75 B) | **Never** (150 B) | Only if `is_cg_sentinel` (~0%) | **~240 B / ~94%** of variable payload copied unnecessarily |
| **`bam-filter`** | `flag`, `mapq`, `l_seq` (+ `ref_id`, `pos` if `regions`) | Passing only (raw copy) | All if `regions`, else passing only (raw copy) | Passing only (raw copy) | Passing only (raw copy) | Parsed only if `stripTags`/`keepTags`; else raw copy | **100%** of rejected records' payload; passing records can avoid re-encode via raw-frame passthrough |
| **`bam-depth`** | `flag`, `ref_id`, `pos`, `mapq` | Never | Passing mapped only | **Never** | **Never** | Only if `is_cg_sentinel` | **~240 B / ~94%** on passing; **100%** on filtered reads |
| **`bam-allele-counts`** | `flag`, `ref_id`, `pos`, `mapq`, `l_seq` | Never | Passing mapped only | Only reads overlapping a VCF SNP site | Only reads overlapping a VCF SNP site | Only if `is_cg_sentinel` | **~94%** on non-overlapping reads (dominant share on targeted panels) |
| **`bam-umi-stats`** | `flag`, `mapq`, `ref_id`, `pos` | Never | **Never** | **Never** | **Never** | Eligible reads (`aux_iter` for `RX`/`MI`) | **~245 B / ~96%** (`read_name`, `cigar`, `seq`, `qual` never touched) |
| **`bam-chimeric`** | `flag`, `ref_id`, `pos`, `mapq` | Never | Eligible reads with `SA:Z:` (~1–2%) | **Never** | **Never** | Eligible reads (`aux_iter` for `SA:Z:`) | **~245 B / ~96%** on non-chimeric reads |

---

## 4. Two-Tier Architecture: Decoupling Zero-Copy Views from Deferred Verification

### Tier 1 (Optional Future Micro-Optimization — Safe Everywhere): Synchronous Zero-Copy `BamRecordView<'a>`

- Expose `BamStream::peek_block()` / `BamReader::next_record_view<'a>(&'a mut self)` that borrows `&'a [u8]` **directly from the current inflated 65,280-byte BGZF block** whenever `block_size + 4 <= remaining_in_block` (~99.6% of records), falling back to a single reusable `spill_buf: Vec<u8>` only for the ~0.4% of records straddling a BGZF block boundary.
- Performs **100% of existing eager checks (#1–#9) synchronously** on the borrowed slice: zero copies of `read_name`, `seq`, `qual`, or `aux`; no `buf.data.resize(..., 0)`; CIGAR words validated in place via `chunks_exact(4)` without `[0u8; 1024]` zero-init or `Vec<u32>` push.
- **Properties:** Zero concurrency complexity, zero commit-barrier semantics, zero ADR-0008 receipt schema changes, works identically across `native` (`1T`/`NT`), `wasm32-wasip1`, and single-threaded browser `wasm32-unknown-unknown`, and enables raw-frame passthrough in `bam-filter`.
- **Honest upside cap:** Because `record_parse_validate` is `5.13%` of `bam-stats` 1T core time (and `~15%` of the serial non-inflate tail at `4T`, where `auto` wall time is `511.62 ms`), Tier 1 yields at most ~`3%–4%` at 1T (or ~`8%–12%` at 4T on read-only BAM tools). It is clean and low-risk, but strictly lower priority than DEFLATE (`#138`/`#139`) and streaming SHA-256 (`#141`).

### Tier 2 (Deferred / Dropped): Background Deferred Verification with Commit Barrier

Although Tier 2 is **recommended for deferral/rejection** based on the `#135` numbers, all five Issue `#144` design requirements are documented completely below so the design is preserved if a future ultra-fast DEFLATE backend ever elevates validation past 10% of wall time.

---

## 5. Resolution of the 5 Issue #144 Design Requirements

### Requirement 1 — Determinism & Earliest-Error Precedence (Constitution Article 4)

Reuse the exact atomic earliest-error fence pattern already proven in Moonwater (`crates/bam-redact/src/lib.rs:570,600,622`, `crates/vcf-to-bcf/src/lib.rs:436,462,469`, and Phase E `VcfPipelineKernel`):

- Each inflated BGZF block `(block_id, start_record_index, bytes)` is shared (`Arc<[u8]>` or recycled refcounted buffer pool) between:
  1. The **consumer thread** (running lazy `BamRecordView` + tool logic), and
  2. The **background verifier thread(s)** (running full structural checks #1–#9 in order).
- A shared `earliest_err: AtomicU64` (initialized to `u64::MAX`) paired with `Mutex<Option<(u64, u8, BamError)>>` stores `(record_index, check_rank, error)`.
- Both consumer and verifier atomically lower `earliest_err.fetch_min(rec_idx, Ordering::AcqRel)` and retain the smallest `(rec_idx, check_rank)` under the deterministic validation rank (`block_size < 32` -> `ref_id` -> `next_ref_id` -> `l_read_name == 0` -> `min_block_size > block_size` -> `read_name NUL` -> `cigar_op > 8` -> tool error).
- Once `rec_idx >= earliest_err.load(Ordering::Acquire)`, both threads stop early; upon join, the exact earliest error is returned deterministically across `1T`, `2T`, `4T`, and `wasm32`.
- BGZF block-level errors (`TruncatedBamRecord`, `InvalidGzip`) occur strictly in `block_id` order inside `ParallelBgzfInflater` before record dispatch, carrying virtual index `records_before_block` in the same total order.

### Requirement 2 — Commit Barrier (ADR-0008 Receipt & Exit Code Safety)

- **Summary tools (`bam-stats`, `bam-umi-stats`, `bam-depth`, `bam-allele-counts`, `bam-chimeric`):** Naturally buffer output until EOF (`emission: summary-at-finish`). The verifier thread(s) MUST join cleanly (`Ok(())`) *before* emitting canonical JSON, writing the ADR-0008 receipt, or returning exit `0`. Any verifier error emits `0` output bytes, writes no receipt, and exits with the contract error code (`2` for input corruption, `4` for limits).
- **Streaming record-emitting tools (`bam-filter`, `bam-redact`):**
  - When writing to `--output PATH`: write to a sibling staging file (or truncate/unlink on failure) before atomic commit.
  - When streaming provisionally to stdout (`-`): withhold **both** the trailing 28-byte `BGZF_EOF_BLOCK` **and** the `--receipt` JSON file (and exit `0`) until the verifier joins cleanly. That guarantees downstream consumers with `--require-bgzf-eof` cannot mistake an aborted provisional stream for a valid BAM, while keeping `--receipt` strictly atomic.

### Requirement 3 — Indexed-Slice Receipt Coverage (`indexed-slice` vs. `full-stream`)

- Random-access queries (`moonwater slice --index <BAI|CSI> --region <R>`, `crates/bamio/src/index.rs`) seek directly to index virtual offsets and intentionally never inflate skipped BGZF blocks. Verifying skipped bytes in the background would degrade `O(region)` access back to `O(file)`.
- If deferred or indexed verification is ever exposed in ADR-0008 receipts, `crates/cli/src/receipt.rs` MUST undergo a **protected contract extension** adding explicit attestation metadata (e.g., `"verificationCoverage": "full-stream" | "indexed-slice"`, plus `"region"` and `"indexSha256"` for sliced runs):
  - `full-stream`: every BGZF block CRC32/ISIZE and every BAM record framing/field invariant in the input stream was verified prior to commit (100% backward compatible with ADR-0008 v1 `verify-receipt`).
  - `indexed-slice`: only the BAM header and BGZF chunks overlapping the requested index region were read and verified; unvisited bytes are explicitly attested as unverified.

### Requirement 4 — Browser / WASM Story (`COOP` / `COEP`)

- Multi-threaded shared-memory verification in browsers (`wasm32` + `Atomics` / `SharedArrayBuffer`) requires `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp` (`window.crossOriginIsolated === true`), which breaks static embeds and third-party hosting environments.
- Therefore, Tier 2 background verification would be **strictly native-only (`#[cfg(not(target_arch = "wasm32"))]`)** by default (and opt-in only under `crossOriginIsolated` workers in browser hosts), whereas **Tier 1 synchronous zero-copy `BamRecordView<'a>` works identically everywhere (`native`, `wasm32-wasip1`, and single-threaded browser WASM)** with zero `SharedArrayBuffer` requirement.

### Requirement 5 — `--strict` Semantics & Soundness Against Corrupt Unread Fields

- **Never allow silent corruption by default (Constitution Articles 2 & 4):** Under default execution, lazy field access MUST never skip unread-field validation unless a commit-barrier verifier runs before exit `0`.
- **`--strict` must be scientific configuration, never an execution setting (Constitution Article 7):** If a future `--strict` mode enforces *additional* SAMv1 invariants not currently checked by `BamReader::next_record` (such as interior NULs in `QNAME`, mapped-read `CIGAR` query-consuming length == `l_seq`, eager `AUX` framing validation on unread tags, or `pos >= -1`), changing which inputs are rejected alters scientific behavior and MUST be recorded in scientific config and ADR-0008 receipts.
- **No `--unsafe-skip-verify` default:** Unverified lazy parsing violates Moonwater's fail-closed input contract and must never be enabled by default (and if ever proposed for exploratory workflows, would require an explicit opt-in scientific flag plus a distinct `"verificationCoverage": "unverified-lazy"` receipt attestation).

---

## 6. Decision Gate Outcome & Recommendation

| Decision Gate Criterion (`#135` `record_parse_validate` % on `tumor_800k.bam`, 1T) | Measured Result | Decision |
| --- | --- | --- |
| `< 10%` of 1T core wall time -> **Defer/Drop Tier 2; Optional Tier 1 only** | `bam-stats`: **`5.13%`** (`77.37 / 1509.30 ms`)<br>`bam-filter`: **`0.89%`** (`85.18 / 9591.57 ms`)<br>`bam-redact`: **`0.63%`** (`88.78 / 13982.08 ms`) | **Defer / Drop Tier 2 deferred verification.** Do not modify ADR-0008 receipt schema or add verifier threads. Keep **Tier 1 synchronous zero-copy `BamRecordView<'a>`** (plus raw-frame passthrough for `bam-filter`) as a clean, optional follow-up after higher-ROI DEFLATE (`#138`/`#139`) and streaming SHA-256 (`#141`) work lands. |
| `>= 10%` of 1T core wall time AND eager arithmetic checks `>= 5%` after removing copies -> Prototype Tier 2 | Not met (all 3 BAM tools well under `10%`, arithmetic checks `< 0.5%`) | Not triggered. |

---

## 7. Consequences

- **No protected contract or receipt changes** are required for Issue `#144`.
- **Zero added concurrency/commit-barrier surface** in `crates/bamio`, keeping the copyable microtool crates clean, auditable, and `#![forbid(unsafe_code)]`.
- Engineering effort stays focused on the measured dominant bottlenecks from `#135`: BGZF DEFLATE/INFLATE (`#138`/`#139`, `82.5%–86.7%`) and streaming SHA-256 (`#141`, `31.9%–85.2%`).

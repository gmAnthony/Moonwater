# Contract: `moonwater.bed-liftover` v1.0.0

- **Tool ID:** `moonwater.bed-liftover`
- **Version:** `1.0.0` (`released`, ADR-0019 Phase 2A; graduated via ADR-0023)
- **Domain:** `intervals`
- **Kind:** `transform`
- **Numerical Profile:** `Exact` (exact `u128` base-10 cross-multiplication for `minMatch`; zero floating-point arithmetic)
- **Dependencies:** Pure Rust `std` + internal `moonwater-bedio` only (**0 external dependencies**, `#![forbid(unsafe_code)]`)
- **WASM ABI:** `moonwater-abi-v2` + `moonwater-stream-v1` (port order `["chains", "intervals"]`, zero host imports)
- **Scientific Validation:** `not-provided`

## Purpose

Deterministically projects 0-based half-open plain-text BED3+ intervals from a source reference assembly (e.g., `GRCh37`/`hg19`) to a destination reference assembly (e.g., `GRCh38`/`hg38`) using a plain-text UCSC `.chain` alignment file, without requiring external C binaries (`liftOver`) or network uploads.

## Inputs & Output

- **Port `chains` (required, materialized into per-chromosome chain index):**
  - Plain-text UCSC `.chain` file (`semantic.intervals.ucsc-chain`).
  - Compressed magic signatures (gzip/BGZF, bzip2, xz, zstd) are rejected at byte 0 (`compressed_input`, exit 2).
  - Blank lines and `#` comment lines are skipped.
  - Each chain begins with a 13-token whitespace-separated header:
    `chain <score:u64> <tName> <tSize:u64> <tStrand:+> <tStart:u64> <tEnd:u64> <qName> <qSize:u64> <qStrand:+|-> <qStart:u64> <qEnd:u64> <id:u64>`
  - Followed by one or more ungapped alignment block lines:
    - Non-final blocks: `<size:u64> <dt:u64> <dq:u64>` (`size > 0`)
    - Final block: `<size:u64>` (`size > 0`)
  - Strict invariant checks (fail-closed exit 2 on violation):
    - `tStrand` must be `+` (per UCSC chain specification); `qStrand` must be `+` or `-`.
    - `tStart < tEnd <= tSize` and `qStart < qEnd <= qSize`.
    - After consuming all block lines in a chain, the final cursor position must equal `(tEnd, qEnd)` exactly.
    - All blocks must fit without integer overflow.
- **Port `intervals` (required, streamed in $O(1)$ per-record RAM):**
  - Plain-text BED3+ stream conforming to `moonwater-bedio` (`semantic.intervals.plain-text-bed3`).
- **Output `lifted`:**
  - Plain-text BED3 or BED3+ stream (`semantic.intervals.plain-text-bed3`), emitted in input order of mapped intervals.

## Coordinate Projection Semantics

Following the UCSC `.chain` specification:
- `tName` / `[tStart, tEnd)` (`tStrand == '+'`) represents the **source** coordinate system (e.g., `hg19`).
- `qName` / `[qStart, qEnd)` (`qStrand` `+` or `-`) represents the **destination** coordinate system (e.g., `hg38`).
- For each ungapped block `(t_blk, q_blk, size)` overlapping an input interval `[s, e)`:
  - Let `ov_s = max(s, t_blk)`, `ov_e = min(e, t_blk + size)`, `ov_len = ov_e - ov_s > 0`.
  - Offsets within the block: `d0 = ov_s - t_blk`, `d1 = ov_e - t_blk`.
  - Projected forward-strand destination sub-interval:
    - If `qStrand == '+'`: `[q_blk + d0, q_blk + d1)`
    - If `qStrand == '-'`: `[qSize - (q_blk + d1), qSize - (q_blk + d0))`
- Across all overlapping blocks of a single candidate chain `C`:
  - `matched_bases = sum(ov_len)`
  - Bounding destination interval `[min_q_start, max_q_end)`
  - Chain `C` qualifies iff `matched_bases > 0` and exact integer cross-multiplication satisfies:
    `matched_bases * minMatchDen >= (e - s) * minMatchNum`.

## Configuration (`schema.moonwater.bed-liftover.v1`)

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `minMatch` | string (exact decimal in `(0, 1]`) | `"0.95"` | Minimum fraction of source interval bases covered by aligned blocks of a qualifying chain (UCSC `liftOver` parity). Up to 9 fractional digits; exact `u128` arithmetic. |
| `unmappedPolicy` | `"drop"` \| `"reject"` | `"drop"` | Action when zero chains satisfy `minMatch`: `"drop"` omits the interval; `"reject"` fails closed with exit 2 (`unmapped_interval`). |
| `multipleMatchPolicy` | `"highest_chain_score"` \| `"reject_ambiguous"` | `"highest_chain_score"` | Action when `>= 2` distinct chains satisfy `minMatch`: `"highest_chain_score"` selects the chain with maximum `score` (tie-break: lowest `id`, then earliest chain in `chains` port); `"reject_ambiguous"` fails closed with exit 2 (`ambiguous_liftover`). |
| `chromMismatchPolicy` | `"reject"` \| `"ignore"` | `"reject"` | Detects silent UCSC (`chr1`) vs Ensembl (`1` / `MT`) contig-naming mismatch when zero source chromosomes match between `chains` and `intervals`. |
| `preserveExtraColumns` | boolean | `true` | When `true`, preserves BED4+ columns verbatim and flips BED6 strand (`+` ↔ `-`) when projecting onto a `qStrand == '-'` chain (leaving `.` or other column-6 tokens untouched). When `false`, emits canonical BED3. |

## Error Contract (ADR-0010)

- Exit 0: success.
- Exit 1: I/O error.
- Exit 2: input error (`compressed_input`, `invalid_chain`, `malformed_chain_header`, `malformed_chain_block`, `chain_coord_mismatch`, `unmapped_interval`, `ambiguous_liftover`, `chrom_naming_mismatch`, or `moonwater-bedio` input errors).
- Exit 3: invalid JSON config or unknown key/value.
- Exit 4: execution limit exceeded (`line_too_long`, `too_many_records`, `too_many_chains`, `too_many_chain_blocks`).

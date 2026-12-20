# Tool Contract: `moonwater.mod-pileup-merge` v1.0.0

- **Tool ID:** `moonwater.mod-pileup-merge`
- **Version:** `1.0.0`
- **Status:** Approved (2026-12-15, [ADR-0018](../../docs/decisions/0018-oncology-realtime-methylation-fusions-and-somatic-panel-qc.md); graduated to `1.0.0` via ADR-0023)
- **Domain:** `alignments`
- **Kind:** `transform` (pure zero-dependency scientific-core crate)
- **Maturity:** `released`
- **Scientific validation:** `not-provided`
- **Numerical profile:** `Exact` (exact `u64` count summation and exact `u128` 6-decimal round-half-to-even `modFraction`, byte-for-byte identical across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- **Shipped-core dependencies:** none (Rust `std` only; 0 external dependencies, 0 internal workspace crate dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in `crates/mod-pileup-merge` and `crates/mod-pileup-merge-wasm`
- **WebAssembly ABI:** `moonwater-abi-v2` + `moonwater-stream-v1` (0 host imports; `STREAM_PORT_ORDER = ["left", "right"]`)
- **License:** `MIT OR Apache-2.0`

## 1. Purpose

`moonwater.mod-pileup-merge` is a deterministic, zero-dependency **commutative monoid accumulator** over 8-column `moonwater.bam-mod-pileup` BED3+ modification pileup tables (`chrom\tstart\tend\tmodFraction\tvalidCov\tmodCount\tunmodCount\tstrand`).

It enables incremental real-time Nanopore methylation accumulation (e.g., 1–5 minute intraoperative sequencing batches in `STURGEON` / `TUCAN` / `LAMPREY`-style workflows) and parallel shard merging without re-decoding prior BAM files: merging the pileup of batch $t$ (`right`) into the cumulative pileup from batches $1 \dots t-1$ (`left`) yields exact site-level counts `(modCount, unmodCount)` identical to running `moonwater.bam-mod-pileup` once over the concatenated BAM of all batches $1 \dots t$ (provided per-batch pileups use `minValidCov: 1` and any coverage floor `minValidCov` is applied on the merged pileup).

## 2. Ports & Semantic Contracts

Streaming ingestion order (`mw_stream_port_order()`): `["left", "right"]`.

| Direction | Port name | Type | Required | Semantic Contract |
| --- | --- | --- | --- | --- |
| Input | `left` | `bytes` v1 | Yes | `semantic.intervals.plain-text-bed3` (8-column `bam-mod-pileup` BED3+ TSV; 0 bytes valid as monoid identity) |
| Input | `right` | `bytes` v1 | Yes | `semantic.intervals.plain-text-bed3` (8-column `bam-mod-pileup` BED3+ TSV; 0 bytes valid as monoid identity) |
| Output | `merged` | `bytes` v1 | Yes | `semantic.intervals.plain-text-bed3` (canonical 8-column `bam-mod-pileup` BED3+ TSV) |

## 3. Scientific Configuration (`schema.moonwater.mod-pileup-merge.v1`)

Strict JSON object accepting only the following keys:

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `minValidCov` | integer `>= 1` | `1` | Minimum merged `validCov = modCount + unmodCount` required to emit a site. Sites with merged `validCov < minValidCov` are omitted. |
| `chromMismatchPolicy` | `"reject" \| "ignore"` | `"reject"` | When `"reject"` and both `left` and `right` contain at least one site, fails closed (`chrom_naming_mismatch`, exit `2`) if one side uses UCSC `chr`-prefixed contigs (`chr1..chr22`, `chrX`, `chrY`, `chrM`, `chrMT`) and the other uses unprefixed Ensembl contigs (`1..22`, `X`, `Y`, `M`, `MT`) with zero exact chromosome overlap between inputs. |
| `duplicateSitePolicy` | `"reject" \| "sum"` | `"reject"` | Policy when the same `(chrom, start, strand)` site appears more than once within a **single** input stream (`left` or `right`). `"reject"` fails closed (`duplicate_site`, exit `2`); `"sum"` adds counts across intra-input duplicates. |
| `chromOrder` | `"lexicographic" \| "first_seen"` | `"lexicographic"` | Deterministic chromosome output ordering. `"lexicographic"` sorts by UTF-8 byte order `(chrom, start, strand)` so `merge(A, B) == merge(B, A)` holds byte-for-byte on all inputs (strict commutative monoid). `"first_seen"` preserves first-seen chromosome order across `left` then `right` (`start` ascending, `'+' < '-'`). |

- `{}` resolves to `{"chromMismatchPolicy":"reject","chromOrder":"lexicographic","duplicateSitePolicy":"reject","minValidCov":1}`.
- Unknown keys, duplicate keys, wrong JSON types, `minValidCov < 1`, non-object JSON, invalid UTF-8, or trailing bytes fail closed with `invalid_config` (exit code `3`).

## 4. Input Validation (Fail-Closed)

Both `left` and `right` ports enforce strict validation:

1. Compressed container magic (`gzip`, `bzip2`, `zstd`, `xz`) at byte offset 0 fails closed (`compressed_input`, exit `2`).
2. NUL bytes or invalid UTF-8 fail closed (`invalid_utf8`, exit `2`).
3. Empty input (`0` bytes) is a valid **monoid identity** (0 sites).
4. Lines are split on `\n` with optional trailing `\r` (`\r\n` tolerated); empty lines fail closed (`empty_line`, exit `2`).
5. Every line MUST contain exactly 8 tab-separated columns:
   `chrom\tstart\tend\tmodFraction\tvalidCov\tmodCount\tunmodCount\tstrand`
   - `chrom`: printable non-whitespace ASCII (`0x21..=0x7E`, non-empty).
   - `start`, `end`: unsigned base-10 `u64` integers satisfying `end == start + 1` (1 bp modified-base site matching `bam-mod-pileup`).
   - `modFraction`: non-empty finite ASCII decimal string (`0.0` to `1.0`, validated as parseable non-negative decimal without NaN/Inf/whitespace; output `modFraction` is always recomputed from exact integer `(modCount, validCov)`).
   - `validCov`, `modCount`, `unmodCount`: unsigned base-10 `u64` integers satisfying `validCov >= 1` and `modCount + unmodCount == validCov` (checked with `checked_add`; mismatch fails closed with `inconsistent_counts`, exit `2`).
   - `strand`: exact `"+"` or `"-"`.
6. Summing `modCount` or `unmodCount` across sites uses `checked_add` (`u64`); overflow fails closed with `overflow` (exit `4`).

## 5. Exact Monoid Algebra & Canonical Output

For each distinct `(chrom, start, strand)` key present in `left ∪ right`:

- `modCount = modCount_left + modCount_right` (0 if absent on one side)
- `unmodCount = unmodCount_left + unmodCount_right` (0 if absent on one side)
- `validCov = modCount + unmodCount`
- Omit site if `validCov < config.minValidCov`.
- Recompute `modFraction` to exactly 6 decimal places via exact `u128` round-half-to-even of `modCount / validCov` (zero IEEE-754 floating-point arithmetic, matching `moonwater.bam-mod-pileup` bit-for-bit).
- Emit one LF-terminated (`\n`) line per surviving site in deterministic order (`(chrom, start, strand)` with `'+' < '-'`):
  `chrom\tstart\tend\tmodFraction\tvalidCov\tmodCount\tunmodCount\tstrand\n`
- If 0 sites survive, output is `0` bytes (`""`) with exit code `0`.

### Algebraic Invariants (Under Default `chromOrder: "lexicographic"`, `minValidCov: 1`)
- **Identity:** `merge(empty, A) == canonical(A)` and `merge(A, empty) == canonical(A)`.
- **Commutativity:** `merge(A, B) == merge(B, A)` byte-for-byte.
- **Associativity:** `merge(merge(A, B), C) == merge(A, merge(B, C))` byte-for-byte.
- **Batch Equivalence:** For any partition of BAM records `R = R_1 ⊔ R_2`, `merge(bam-mod-pileup(R_1), bam-mod-pileup(R_2))` has the exact same per-site counts and `modFraction` strings as `bam-mod-pileup(R)`.

## 6. Execution Limits (Not Scientific Configuration)

| Field | Default (native) | Default (browser WASM) | Failure kind (exit `4`) |
| --- | --- | --- | --- |
| `max_line_bytes` | `1_048_576` (1 MiB) | `1_048_576` (1 MiB) | `line_too_long` |
| `max_records` | `50_000_000` | `2_000_000` | `too_many_records` |
| `max_sites` | `50_000_000` | `1_000_000` | `too_many_sites` |

## 7. Streaming Contract & Complexity (`moonwater-stream-v1`)

- **Memory Class:** Class 2 (`O(S)` bounded-state streaming, `O(targets)-bounded-state`).
- Streams `left` line-by-line into the exact site accumulator, then streams `right` line-by-line into the same accumulator, and emits canonical sorted merged lines on `finish()`.
- **Time:** `O((R_left + R_right) log S)` where `R_left, R_right` are input site rows and `S` is distinct sites.
- **Space:** `O(S + L_max)` where `S` is distinct `(chrom, start, strand)` sites and `L_max` is longest line.
- **Chunk invariance:** `single_shot == stream(1 B) == stream(7 B) == stream(64 KiB)` byte-for-byte on both valid and error inputs.

## 8. PHI-Safe Diagnostics & Error Codes

Error messages NEVER echo raw chromosome names or line contents (Constitution Article 3, ADR-0010).

| Exit / ABI Status | Kinds |
| --- | --- |
| `0` (`STATUS_OK`) | Success |
| `1` (CLI only) | `io_error` |
| `2` (`STATUS_INPUT`) | `compressed_input`, `invalid_utf8`, `empty_line`, `malformed_row`, `invalid_chrom`, `invalid_coord`, `invalid_fraction`, `invalid_count`, `inconsistent_counts`, `invalid_strand`, `duplicate_site`, `chrom_naming_mismatch` |
| `3` (`STATUS_CONFIG`) | `invalid_config`, `invalid_usage` |
| `4` (`STATUS_LIMIT`) | `line_too_long`, `too_many_records`, `too_many_sites`, `overflow` |

# `moonwater.bam-mod-pileup` v0.1.0 — Contract

- **Tool ID:** `moonwater.bam-mod-pileup`
- **Version:** `0.1.0`
- **Domain:** `alignments`
- **Kind:** `transform` (optional format adapter; Constitution Article 10, ADR-0012 Option 2A reusing `moonwater-bamio` and ADR-0004 `flate2 1.1.11` / `miniz_oxide 0.9.1`)
- **Maturity:** `experimental`
- **Numerical profile:** `Exact` (identical canonical BED3+ output bytes across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)
- **ABI:** `moonwater-abi-v1` (zero host imports)
- **License:** `MIT OR Apache-2.0`

## Purpose

Streams a binary SAMv1 §4.2 BAM alignment file (BGZF-compressed or single-/multi-member RFC 1952 gzipped BAM) containing SAMv1 §1.7 base-modification tags (`MM:Z:`/`ML:B:C`, or legacy `Mm:Z:`/`Ml:B:C`), projects per-read modification calls through each read's effective CIGAR alignment onto 0-based genomic reference coordinates, aggregates exact per-site `(modCount, unmodCount)` counts per `(chrom, pos, strand)`, and emits an 8-column BED3+-compatible TSV pileup whose column 4 (`modFraction`) pipes directly into `moonwater.bed-map`.

## Ports & Semantic Contracts

- **Input `alignments`:** `bytes` v1, semantic contract `semantic.alignments.bam-v1` — binary SAMv1 §4.2 BAM alignment stream wrapped in BGZF (SAMv1 §4.1) or RFC 1952 gzip.
- **Output `pileup`:** `bytes` v1, semantic contract `semantic.intervals.plain-text-bed3` — deterministic, LF-terminated 8-column BED3+ TSV (`chrom\tstart\tend\tmodFraction\tvalidCov\tmodCount\tunmodCount\tstrand\n`), directly composable with `moonwater.bed-map` (`valueColumn: 4`, e.g. `operation: "threshold_call"`, `callThreshold: "0.5"`, `dropEmpty: true`), `moonwater.bed-intersect`, and `moonwater.bed-stats`.

## Scientific Configuration (`schema.moonwater.bam-mod-pileup.v1`)

Strict JSON object accepting only the following keys:

| Field | Type | Default | Semantics |
| --- | --- | --- | --- |
| `base` | `"A" \| "C" \| "G" \| "T"` | `"C"` | Canonical unmodified base on the called strand (exact uppercase ASCII). |
| `modCodes` | `string[]` | `["m"]` | Non-empty array of unique single-character ASCII alphabetic (`A-Z`, `a-z`) SAMv1 §1.7 modification codes (case-sensitive; e.g. `["m"]` for 5mC, or `["m", "h"]` to sum 5mC + 5hmC probabilities per read/position, matching `modkit adjust-mods --convert h m`). Empty arrays, duplicate codes, multi-character strings, or non-alphabetic characters fail closed with `invalid_config` (exit `3`). |
| `minMapq` | integer `0..=255` | `0` | Minimum mapping quality. When `minMapq == 0`, all mapped reads (including `mapq == 0` and unavailable `mapq == 255`) pass the MAPQ filter. When `minMapq > 0`, reads with `mapq == 255` (SAMv1 unavailable sentinel) or `mapq < minMapq` are excluded. |
| `primaryOnly` | `boolean` | `true` | When `true`, skips unmapped (`0x4`), secondary (`0x100`), QC-fail (`0x200`), duplicate (`0x400`), supplementary (`0x800`), and `ref_id < 0` or `pos < 0` records. When `false`, still unconditionally skips unmapped (`0x4`), `ref_id < 0`, and `pos < 0` records. |
| `minModProbByte` | integer `0..=255` | `128` | Minimum combined SAMv1 `ML` probability byte (`0..=255`, where `128` corresponds to `>= 50%`) required to classify a call as modified (`modCount += 1`). Must satisfy `maxUnmodProbByte < minModProbByte`. |
| `maxUnmodProbByte` | integer `0..=255` | `127` | Maximum combined SAMv1 `ML` probability byte (`0..=255`, where `127` corresponds to `< 50%`) required to classify a call as canonical unmodified (`unmodCount += 1`). Must satisfy `maxUnmodProbByte < minModProbByte`. |
| `minValidCov` | integer `>= 1` | `1` | Minimum `validCov = modCount + unmodCount` required to emit a genomic site. Sites with `validCov < minValidCov` are omitted. |
| `requireBgzfEof` | `boolean` | `false` | When `false`, accepts valid BGZF or RFC 1952 gzipped BAM streams even if the trailing 28-byte SAMv1 §4.1.2 BGZF EOF marker is absent (while still verifying every member's CRC32/ISIZE and BAM framing). When `true`, absence of the 28-byte EOF marker fails closed with `missing_bgzf_eof` (exit `2`). |

- `{}` resolves to `{"base":"C","maxUnmodProbByte":127,"minMapq":0,"minModProbByte":128,"minValidCov":1,"modCodes":["m"],"primaryOnly":true,"requireBgzfEof":false}`.
- Unknown keys, duplicate keys, wrong JSON types, out-of-range integers, `maxUnmodProbByte >= minModProbByte`, non-object JSON, invalid UTF-8, or trailing bytes fail closed with `invalid_config` (exit code `3`).

## SAMv1 §4.2 BAM Input Validation

Delegates BGZF/gzip inflation and SAMv1 §4.2 binary header/record validation to `moonwater-bamio`:

1. Empty input, plain-text SAM (`@`), CRAM (`CRAM`), uncompressed BAM, or non-gzip bytes fail closed with `invalid_bam_magic` (exit `2`).
2. Corrupt DEFLATE payloads, CRC32/ISIZE mismatches, truncated gzip members, or trailing non-gzip garbage fail closed with `invalid_gzip` (exit `2`).
3. Decompressed magic must be `BAM\x01`; reference names must be valid UTF-8, NUL-terminated, and contain no ASCII tab (`\t`), CR (`\r`), or LF (`\n`) bytes (otherwise `invalid_bam_header`, exit `2`).
4. Every BAM record's framing, `ref_id`/`next_ref_id`, NUL-terminated read name, inline CIGAR ops (`0..=8`), and SAMv1 §4.2.2 `CG:B,I` long CIGARs are strictly validated.
5. `requireBgzfEof: true` verifies the trailing 28-byte SAMv1 §4.1.2 BGZF EOF marker after draining the stream (`missing_bgzf_eof`, exit `2`).

## Exact SAMv1 §1.7 `MM`/`ML` Semantics

### Tag Selection & Precedence

For each alignment record passing read filters (`!is_unmapped`, `ref_id >= 0`, `pos >= 0`, `primaryOnly` flags, and `minMapq`):

1. Scan auxiliary tags via `rec.aux_iter()` (malformed aux framing fails closed with `invalid_aux_data`, exit `2`).
2. Tag preference:
   - If `MM` is present, use `MM` paired with `ML` (ignoring legacy `Mm`/`Ml` if also present).
   - Otherwise, if legacy `Mm` is present, use `Mm` paired with `Ml`.
   - If neither `MM` nor `Mm` is present, skip the read cleanly (valid alignment without base-modification calls).
3. Type validation:
   - The active `MM`/`Mm` tag MUST have SAMv1 type `Z` (`AuxValue::String`).
   - If present, the active `ML`/`Ml` tag MUST have SAMv1 type `B:C` (`AuxValue::ArrayU8`).
   - Duplicate active `MM`/`Mm` or `ML`/`Ml` tags on the same record fail closed with `invalid_mod_tag` (exit `2`).
4. Length validation:
   - Let `N_ml` be the exact sum of `(num_deltas * num_mods)` across all series in the active `MM`/`Mm` tag.
   - If `N_ml == 0`, the active `ML`/`Ml` tag may be absent or empty (`len == 0`); a non-empty `ML`/`Ml` tag fails closed with `invalid_mod_tag` (exit `2`).
   - If `N_ml > 0`, the active `ML`/`Ml` tag MUST be present with exact length `N_ml`; missing or mismatched length fails closed with `invalid_mod_tag` (exit `2`).

### `MM` Grammar & `ML` Consumption

An `MM` string contains zero or more `;`-separated modification series (an empty string `""` is valid with 0 series; a single trailing `;` is standard per SAMv1 §1.7; empty segments such as leading `;` or `;;` fail closed with `invalid_mod_tag`):

```text
<base><strand><mods>[.|?](,<delta>)*
```

- `<base>`: one of `A`, `C`, `G`, `T`, `U`, `N` (`U` is normalized to `T`).
- `<strand>`: `+` (modification on the sequenced molecule strand) or `-` (modification on the opposite strand).
- `<mods>`: either one or more ASCII letters `[A-Za-z]+` (where each character is a distinct modification code, `num_mods = mods.len()`) OR a single unsigned integer ChEBI code `[0-9]+` (`num_mods = 1`, skipped cleanly when matching single-letter `config.modCodes` while still consuming its `ML` entries). Mixing letters and digits fails closed with `invalid_mod_tag`.
- Optional mode character:
  - `.` (implicit mode): skipped occurrences of `<base>` in the read have canonical probability `p = 0`.
  - `?` (explicit mode): skipped occurrences of `<base>` in the read have unknown status and are NOT counted.
  - Omitted mode character defaults to `.` (implicit) per SAMv1 §1.7.
- `(,<delta>)*`: zero or more non-negative base-10 integer skip counts (`delta >= 0`), each counting how many occurrences of `<base>` in the original sequenced molecule `orig_seq` to skip before selecting the next occurrence. A delta advancing past the end of `orig_seq` fails closed with `invalid_mod_tag` (exit `2`).
- For each delta position in a series, `num_mods` consecutive bytes are consumed from `ML` in the exact order listed in `<mods>`. Non-matching series (different base, strand, or mod codes, including numeric ChEBI codes) are still syntax-, delta-, and `ML`-length-validated and advance the `ML` cursor.

### Reverse-Strand & Opposite-Strand Coordinate Mapping (SAMv1 §1.7)

BAM `SEQ` is stored in reference forward orientation (`0..l_seq`). Per SAMv1 §1.7, `MM` deltas always index the **original sequenced molecule** `orig_seq[0..l_seq]`:

| Alignment orientation | `q_bam` from `q_orig` | `orig_seq[q_orig]` | `MM` `<strand>` | Genomic strand | Canonical modified base | Expected BAM `SEQ[q_bam]` for `config.base = C` |
| --- | --- | --- | --- | --- | --- | --- |
| Forward (`flag & 0x10 == 0`) | `q_orig` | `SEQ[q_bam]` | `+` | `+` | `<base>` (or `orig_seq[q_orig]` if `N`) | `C` |
| Forward (`flag & 0x10 == 0`) | `q_orig` | `SEQ[q_bam]` | `-` | `-` | `complement(<base>)` (or `complement(orig_seq[q_orig])` if `N`) | `G` |
| Reverse (`flag & 0x10 != 0`) | `l_seq - 1 - q_orig` | `complement(SEQ[q_bam])` | `+` | `-` | `<base>` (or `orig_seq[q_orig]` if `N`) | `G` |
| Reverse (`flag & 0x10 != 0`) | `l_seq - 1 - q_orig` | `complement(SEQ[q_bam])` | `-` | `+` | `complement(<base>)` (or `complement(orig_seq[q_orig])` if `N`) | `C` |

Equivalently:
- `genomic_strand = if (mm_strand == '+') != is_reverse { '+' } else { '-' }`.
- When `<base> != 'N'`, a series targets `config.base` iff `(if mm_strand == '+' { norm(base) } else { complement(norm(base)) }) == config.base`.
- When `<base> == 'N'`, each position targets `config.base` iff its BAM `SEQ[q_bam]` equals `config.base` (on genomic `+`) or `complement(config.base)` (on genomic `-`).

### Multi-Series Probability Combination & Thresholding

Within a single alignment record:

1. Across all matching series (targeting `config.base` and containing at least one code in `config.modCodes`), for each BAM query index `q_bam`, sum the `ML` probability bytes of every matching requested modification code using saturating `u8` addition (`saturating_add`, clamped at `255`).
2. A query position `q_bam` (on genomic strand `s`) is **called** iff:
   - it was explicitly listed by at least one matching series for `(config.base, s)`, **OR**
   - at least one matching series for `(config.base, s)` is in implicit `.` mode AND `SEQ[q_bam]` matches `(config.base, s)` (in which case an unlisted position has combined probability `p = 0`).
3. Threshold classification for each called, reference-aligned position:
   - `p >= minModProbByte`: `modCount += 1`
   - `p <= maxUnmodProbByte`: `unmodCount += 1`
   - `maxUnmodProbByte < p < minModProbByte`: ambiguous call, filtered out (excluded from `modCount`, `unmodCount`, and `validCov`).

### CIGAR Reference Projection

Each record's effective CIGAR (`rec.effective_cigar_ops()`, transparently supporting SAMv1 §4.2.2 `CG:B,I` long CIGARs) maps `q_bam` to 0-based `ref_pos` starting at `(q_bam = 0, ref_pos = pos as u64)`:

- `M`, `=`, `X`: consume both `q_bam` and `ref_pos`; aligned called bases contribute to `(ref_id, ref_pos, genomic_strand)`.
- `I`, `S`: consume `q_bam` only; inserted and soft-clipped bases have no reference coordinate and are skipped.
- `D`, `N`: consume `ref_pos` only.
- `H`, `P`: consume neither `q_bam` nor `ref_pos`.

All series validation and `ML` length verification complete before updating the pileup map (fail-closed).

## Canonical Output Format (8-Column BED3+ TSV)

Sites are emitted in deterministic sorted order by `(ref_id, start, strand)` where `ref_id` follows the BAM header reference dictionary order, `start` is ascending 0-based genomic position, and `'+' < '-'`.

Only sites with `validCov = modCount + unmodCount >= minValidCov` are emitted. Each site is formatted as one LF-terminated (`\n`) line:

```text
chrom\tstart\tend\tmodFraction\tvalidCov\tmodCount\tunmodCount\tstrand\n
```

- `chrom`: reference name from BAM header dictionary (`references[ref_id].name`).
- `start`: 0-based genomic coordinate (`u64`).
- `end`: `start + 1` (0-based half-open 1 bp interval `[start, start + 1)`).
- `modFraction`: exact 6-decimal `round-half-to-even` representation of `modCount / validCov` computed via exact `u128` integer arithmetic (`0.000000` through `1.000000`, zero IEEE 754 floating-point arithmetic).
- `validCov`: exact `modCount + unmodCount` (`u64`).
- `modCount`: exact modified call count (`u64`).
- `unmodCount`: exact canonical unmodified call count (`u64`).
- `strand`: `+` or `-`.

If no sites meet `minValidCov` (including header-only BAMs or BAMs with no modification tags), output is 0 bytes (`""`) with exit code `0`.

## Execution Limits (Not Scientific Configuration)

- `max_decompressed_bytes` (`u64`):
  - Native CLI default: `4_294_967_296` (4 GiB), overridable via `--max-decompressed-bytes <BYTES>`.
  - Browser WASM (`moonwater-abi-v1`) cap: `67_108_864` (64 MiB).
  - Checked incrementally on every decompressed read chunk; exceeding fails closed with `decompressed_too_large` (exit `4`).
- `max_references` (`usize`): default `10_000_000` (`too_many_references`, exit `4`).
- `max_ref_name_bytes` (`usize`): default `1_048_576` (`ref_name_too_long`, exit `4`).

## PHI-Safe Diagnostics Invariant (Constitution Article 3, ADR-0010)

Error messages MUST NEVER echo raw read names (`QNAME`), biological sequences (`SEQ`), quality strings (`QUAL`), SAM header lines, reference names, or raw `MM`/`ML` tag strings. Diagnostics report only structural coordinates (0-based `record` index when applicable), byte counts/limits, and fixed grammar error descriptions.

## Error Semantics

| Condition | Rust `Error` | Machine `kind` | CLI Exit | WASM Status |
| --- | --- | --- | ---: | ---: |
| Empty input, plain-text SAM, CRAM, non-gzip bytes, or decompressed magic != `BAM\x01` | `Error::InvalidBamMagic` | `invalid_bam_magic` | `2` | `2` |
| Corrupt DEFLATE, bad CRC32/ISIZE, truncated gzip member, or trailing non-gzip garbage | `Error::InvalidGzip` | `invalid_gzip` | `2` | `2` |
| `requireBgzfEof: true` and trailing 28-byte BGZF EOF block absent | `Error::MissingBgzfEof` | `missing_bgzf_eof` | `2` | `2` |
| Truncated BAM header | `Error::TruncatedBamHeader` | `truncated_bam_header` | `2` | `2` |
| Malformed BAM header (invalid ref name, tab/newline in ref name) | `Error::InvalidBamHeader` | `invalid_bam_header` | `2` | `2` |
| Truncated BAM alignment record | `Error::TruncatedBamRecord` | `truncated_bam_record` | `2` | `2` |
| Invalid record framing or read name | `Error::InvalidBamRecord` | `invalid_bam_record` | `2` | `2` |
| Out-of-range `ref_id` or `next_ref_id` | `Error::InvalidRefId` | `invalid_ref_id` | `2` | `2` |
| CIGAR operation code `> 8` | `Error::InvalidCigarOp` | `invalid_cigar_op` | `2` | `2` |
| Malformed auxiliary tag framing | `Error::InvalidAuxData` | `invalid_aux_data` | `2` | `2` |
| Malformed `MM`/`Mm`/`ML`/`Ml` syntax, wrong tag type, delta out of bounds, or `ML` length mismatch | `Error::InvalidModTag` | `invalid_mod_tag` | `2` | `2` |
| Malformed, unknown, duplicate, or invalid JSON config | `Error::InvalidConfig` | `invalid_config` | `3` | `3` |
| Decompressed stream exceeds `max_decompressed_bytes` | `Error::DecompressedTooLarge` | `decompressed_too_large` | `4` | `4` |
| Reference count exceeds `max_references` | `Error::TooManyReferences` | `too_many_references` | `4` | `4` |
| Reference name length exceeds `max_ref_name_bytes` | `Error::RefNameTooLong` | `ref_name_too_long` | `4` | `4` |
| Exact integer counter or coordinate overflow | `Error::Overflow` | `overflow` | `4` | `4` |
| Underlying read/write I/O failure | `Error::Io` | `io_error` | `1` | `4` |

## Analytical Complexity

- **Time:** `O(B_in + B_out + C log S)` where `B_in` is compressed BAM input bytes, `B_out` is decompressed BAM bytes, `C` is total called base positions projected onto the reference, and `S` is distinct called genomic `(ref_id, pos, strand)` sites.
- **Space:** `O(R + L_max + S)` where `R` is reference sequence count in the BAM header, `L_max` is the longest alignment sequence length (`2 * L_max` bytes reused across reads), and `S` is the number of distinct called genomic sites retained in the deterministic `BTreeMap` accumulator.

## Dependency & Safety Classification

- Crate `moonwater-bam-mod-pileup` enforces `#![forbid(unsafe_code)]`.
- Delegates BGZF/gzip + SAMv1 §4.2 binary BAM streaming to `moonwater-bamio` (ADR-0012 Option 2A / ADR-0004 `flate2 1.1.11` / `miniz_oxide 0.9.1` + `crc32fast 1.5.6`; **0 new external crates** in `Cargo.lock`).
- Zero C dependencies; zero WASM host imports; portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.

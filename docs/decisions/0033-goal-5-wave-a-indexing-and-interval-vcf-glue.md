# ADR-0033: Goal 5 Wave A — Indexing, Interval Subtraction, and VCF Concatenation/Query Glue

- **Date:** 2026-12-29
- **Status:** Proposed (Draft contracts awaiting maintainer approval under Constitution Article 12 before any implementation begins)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Milestone:** [Goal 5: Long-read & oncology pipeline plumbing completeness](https://github.com/gmAnthony/Moonwater/milestone/5) (Wave A)
- **Scope:** Five new Tier A `0.1.0` (`experimental`) microtools (`moonwater.bed-subtract`, `moonwater.fasta-index`, `moonwater.tabix-index`, `moonwater.vcf-concat`, `moonwater.vcf-query`), their `-wasm` streaming targets, CLI wiring, independent Python reference oracles, live differential/fuzz suites against `bedtools`, `samtools`, `tabix`, and `bcftools`, and Lean 4 specification proofs.
- **Constitutional basis:** [CONSTITUTION.md](../../CONSTITUTION.md) Articles 1, 2, 3, 4, 5, 6, 9, 10, 11, 12, and 13; [ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md) (`moonwater-stream-v2`); [ADR-0031](0031-shared-bgzf-primitive-crate.md) (`moonwater-bgzf`).

---

## 1. Context

After `v1.7.0` (44 tools, 17 recipes), Moonwater covers core FASTA/FASTQ, BED, VCF/BCF, GFF3/GTF, and BAM QC/filtering/redaction/indexing workflows—including variadic BAM concatenation (`bam-cat`) and BAM indexing (`bam-index`). However, clinical, translational, and LMIC teams running long-read, liquid-biopsy, and somatic/germline panel workflows still hit five recurring single-command container seams between upstream aligners/callers and downstream reporting:

1. **Masking / subtracting low-complexity or exclusion BED regions from panel targets** (`bedtools subtract` seam) — Moonwater ships `bed-merge`, `bed-intersect`, `bed-complement`, and `bed-slop`, but not `A \ B` subtraction.
2. **Generating `.fai` FASTA indices** (`samtools faidx` seam) — Moonwater consumes `.fai` tables in `bed-slop`, `bed-complement`, `bed-windows`, `bed-nuc`, and `vcf-normalize`, but cannot generate a `.fai` index offline or in the browser.
3. **Generating `.tbi` / `.csi` Tabix indices for BGZF VCF/BED/GFF** (`tabix -p` seam) — `moonwater-bamio` reads `.tbi`/`.csi` indices for browser `File.slice()` random-access slicing, and `bam-index` writes `.bai`/`.csi` for BAM, but BGZF-compressed VCF/BED/GFF files still require native `tabix` to index.
4. **Concatenating sharded per-contig / per-region VCFs** (`bcftools concat` seam) — Parallel calling pipelines emit per-chromosome or per-region VCF shards that must be reassembled under one [ADR-0008](0008-self-certifying-provenance-receipts.md) receipt.
5. **Extracting clean flat TSV tables from VCFs** (`bcftools query` seam) — Downstream notebooks, QC dashboards, and tabular reporting need deterministic extraction of fixed columns, `INFO` tags, and per-sample `FORMAT` tags without fragile `awk`/`sed` scripts.

### Four-Gate Anti-Drift Evaluation ([Roadmap](../roadmap.md))

| Gate | Assessment |
| --- | --- |
| **1. Last-Mile Priority Gate** | All five tools directly eliminate `bedtools`/`samtools`/`tabix`/`bcftools` glue steps in active browser-WASM, single-binary CLI, and LMIC container-free pipelines. |
| **2. Seam & Deployment ROI Gate** | Removes 5 separate native-binary boundaries across native CLI, `wasm32-wasip1`, and zero-upload browser Web Workers (`@moonwater/wasm` + OPFS sinks) under one provenance receipt. |
| **3. Honest Oracle Gate** | Every tool implements a closed-form deterministic specification with an already-pinned Ubuntu 24.04 incumbent oracle ([ADR-0032](0032-ci-reference-oracle-incumbents.md)): `bedtools subtract`, `samtools faidx`, `tabix`/`bgzip`, `bcftools concat`, and `bcftools query`. |
| **4. Constitutional Zero-Bloat Gate** | **`0` new external crates** in `Cargo.lock` (`bed-subtract`, `fasta-index`, `vcf-concat`, `vcf-query` reuse strictly zero-dependency `bedio`/`seqio`/`vcfio`; `tabix-index` reuses `moonwater-bgzf` / `moonwater-bamio`'s already-recorded ADR-0004/ADR-0031 boundary), `#![forbid(unsafe_code)]`, and **`0` WASM host imports (`{}`)**. |

---

## 2. Shared Constitutional Invariants for Wave A

- **Initial maturity:** Every Wave A tool ships at **`0.1.0` (`experimental`)** with `scientificValidation: "not-provided"`, graduating to `1.0.0` (`released`) only after a separate six-gate burn-in ADR ([ADR-0023](0023-v1-5-0-tier-a-contract-graduation-and-v1-6-0-release.md)).
- **Bit-identical cross-target parity:** Identical output bytes and SHA-256 receipts across native CLI, `wasm32-wasip1`, and `wasm32-unknown-unknown`.
- **Fail-closed error handling (Error Contract v2, [ADR-0010](0010-error-contract-v2.md)):** Never echo raw read/sample/sequence/PHI payload text in diagnostics; strict exit codes (`1` I/O, `2` invalid input, `3` invalid config, `4` execution limit).
- **Explicit limits vs. scientific config (Constitution Article 4):** Limits (`maxLineBytes`, `maxRecords`, `maxDecompressedBytes`, `maxIndexBytes`, `maxItems`) never alter valid outputs.
- **No silent compressed-input sniffing on plain-text tools:** `bed-subtract`, `fasta-index`, `vcf-concat`, and `vcf-query` reject gzip/BGZF/zstd/bzip2/xz magic bytes with `compressed_input` (exit `2`), matching existing Moonwater plain-text tools; `tabix-index` requires strict SAMv1 §4.1 BGZF framing (`invalid_bgzf`, exit `2`), matching `bam-index`.

---

## 3. Draft Tool Contracts (Pending Maintainer Approval)

### 3.1 `moonwater.bed-subtract@0.1.0`

**Purpose:** Exact half-open interval subtraction `A \ B` over plain-text BED3+ streams, matching `bedtools subtract` semantics on valid inputs with Moonwater's fail-closed guardrails.

- **Core crate dependencies:** `moonwater-bedio` only (`0` external crates).
- **Ports (`moonwater-stream-v1`):**
  - Input port `b` (ingested first; materialized into per-chromosome canonical disjoint merged intervals via `bedio` sweep-line).
  - Input port `a` (streamed second in $O(1)$ per-record memory against `b`'s sorted disjoint index).
  - Output port `subtracted` (plain-text BED3+ `\n`-terminated, preserving input order of `a` and left-to-right split fragment order).
- **Scientific Configuration (`schema.moonwater.bed-subtract.v1`):**
  - `mode`: `"trim"` (default) | `"remove_entire"` (`bedtools subtract -A`).
    - `"trim"`: subtracts every overlapping portion of `b` from each `a` interval, emitting `0`, `1`, or `k` surviving non-empty fragments `[s_i, e_i)` in strictly ascending coordinate order.
    - `"remove_entire"`: drops an entire `a` interval if its covered fraction in `b` meets `minOverlapFraction`; otherwise emits `a` verbatim.
  - `minOverlapFraction`: exact base-10 decimal string in `(0, 1]` (default `null` / absent = any `>= 1` bp overlap, matching `bedtools subtract` default; when set, uses exact 128-bit integer cross-multiplication `overlap_bases * den >= a_len * num` matching `bed-liftover`'s `MinMatch`).
    - Under `"trim"`: subtracts `b` intervals from `a` only when total overlap between `a` and merged `b` meets `minOverlapFraction`; otherwise emits `a` unchanged.
    - Under `"remove_entire"`: removes `a` iff total overlap between `a` and merged `b` meets `minOverlapFraction`.
  - `chromMismatchPolicy`: `"reject"` (default) | `"ignore"` (fails closed with `chrom_naming_mismatch` if `a` and `b` are both non-empty, share `0` exact contigs, and match after `bedio::normalize_chrom`, e.g. `chr1` vs `1`).
  - `preserveExtraColumns`: `boolean` (default `true`; preserves BED4+ columns verbatim on every emitted fragment; `false` emits strict BED3).
- **Error kinds:** `invalid_config`, `compressed_input`, `chrom_naming_mismatch`, `bedio` parse/limit errors (`too_few_fields`, `invalid_start`, `invalid_end`, `empty_or_inverted_interval`, `line_too_long`, `too_many_records`), `io_error`.
- **Incumbent oracle:** `bedtools subtract` (v2.31.1), plus Lean 4 proof in `IntervalAlgebra.lean` (`mem_subtractSorted`: `x ∈ A \ B ↔ x ∈ A ∧ x ∉ B`).

---

### 3.2 `moonwater.fasta-index@0.1.0`

**Purpose:** Single-pass `O(1)`-RAM plain-text FASTA `.fai` index writer producing the exact 5-column SAMtools/htslib `.fai` TSV (`NAME\tLENGTH\tOFFSET\tLINEBASES\tLINEWIDTH`).

- **Core crate dependencies:** `0` external crates (pure Rust streaming byte scanner).
- **Ports (`moonwater-stream-v1`):**
  - Input port `fasta` (plain-text FASTA, LF or CRLF line endings; UTF-8 header names).
  - Output port `index` (5-column `\t`-separated, `\n`-terminated `.fai` TSV in exact input contig order).
- **Exact `.fai` contract (matching `samtools faidx`):**
  - `NAME`: whitespace-delimited first token after `>` on each header line (must be non-empty, unique across the file, and contain no tabs or control characters).
  - `LENGTH`: exact total sequence base count for that contig (excluding `\r` and `\n`).
  - `OFFSET`: exact 0-based raw byte offset of the first base byte of the sequence (immediately following the header line's `\n`, counting `\r` bytes verbatim if CRLF).
  - `LINEBASES`: number of base bytes on the first non-empty sequence line (`0` for an empty 0-bp sequence record).
  - `LINEWIDTH`: total raw byte width of the first sequence line including its line terminator (`\n` = `+1`, `\r\n` = `+2`; `0` for a 0-bp record, or `LINEBASES` if the single line has no trailing newline at EOF).
  - **Strict random-access invariant (fail closed, matching `samtools faidx`):**
    - Every non-final sequence line of a contig must have identical `LINEBASES` and identical `LINEWIDTH` (mixing LF and CRLF or inconsistent interior wrapping breaks `.fai` offset arithmetic and fails closed with `inconsistent_line_width`, exit `2`).
    - The final sequence line of a contig may be shorter (`1 <= len <= LINEBASES`) and may omit trailing newline only at EOF.
    - Blank lines inside a sequence record fail closed (`blank_line_in_sequence`, exit `2`).
    - Duplicate sequence names fail closed (`duplicate_sequence_name`, exit `2`).
    - Comment/text bytes before the first `>` fail closed (`missing_fasta_header`, exit `2`).
- **Scientific Configuration (`schema.moonwater.fasta-index.v1`):**
  - `allowEmptySequences`: `boolean` (default `false`; when `false`, 0-bp FASTA entries fail closed with `empty_sequence`; when `true`, emits `NAME\t0\tOFFSET\t0\t0` matching `samtools faidx`).
- **Error kinds:** `invalid_config`, `compressed_input`, `invalid_utf8`, `missing_fasta_header`, `empty_sequence_name`, `duplicate_sequence_name`, `empty_sequence`, `inconsistent_line_width`, `blank_line_in_sequence`, `line_too_long`, `too_many_records`, `overflow`, `io_error`.
- **Incumbent oracle:** `samtools faidx` (1.19.2), plus round-trip verification via `moonwater-bedio::Genome` and `bed-nuc`.

---

### 3.3 `moonwater.tabix-index@0.1.0`

**Purpose:** Single-pass streaming BGZF `.tbi` (Tabix v1, `TBI\x01`) and `.csi` (CSIv1, `CSI\x01`) index generator for BGZF-compressed coordinate-sorted VCF, BED, and GFF3/GTF streams.

- **Core crate dependencies:** `moonwater-bgzf` (+ `moonwater-bamio` bin/virtual-offset helpers — `0` new external crates in `Cargo.lock`).
- **Ports (`moonwater-stream-v1`):**
  - Input port `records` (BGZF-compressed coordinate-sorted VCF, BED, or GFF3/GTF).
  - Output port `index` (BGZF-compressed `.tbi` or `.csi` binary index with canonical 28-byte `BGZF_EOF_BLOCK`).
- **Scientific Configuration (`schema.moonwater.tabix-index.v1`):**
  - `preset`: `"vcf"` | `"bed"` | `"gff"` (required — explicit format contract, never guessed from filename):
    - `"vcf"`: `format_flags = 2` (VCF), `col_seq = 1`, `col_beg = 2`, `col_end = 0` (computed as `pos + len(REF)` or `INFO/END` for symbolic `<DEL>`/`<DUP>`/`<INV>`/`<CNV>` when valid integer `END >= pos`), `meta_char = '#'`, `skip_lines = 0`.
    - `"bed"`: `format_flags = 0` (0-based half-open generic), `col_seq = 1`, `col_beg = 2`, `col_end = 3`, `meta_char = '#'`, `skip_lines = 0`.
    - `"gff"`: `format_flags = 0x10000` (1-based closed generic), `col_seq = 1`, `col_beg = 4`, `col_end = 5`, `meta_char = '#'`, `skip_lines = 0`.
  - `indexFormat`: `"tbi"` (default) | `"csi"`.
    - `"tbi"`: BGZF-compressed `TBI\x01`, fixed `minShift = 14`, `depth = 5`, 16 KiB `ioffset` linear index, pseudo-bin `37450`, `n_no_coor = 0`. Fails closed with `coordinate_exceeds_tbi_limit` if any coordinate exceeds $2^{29} = 536,870,912$.
    - `"csi"`: BGZF-compressed `CSI\x01`, configurable `minShift` (`1..=30`, default `14`) and `depth` (`1..=10`, default `5`, `minShift + 3 * depth <= 62`), auxiliary Tabix header block (`format`, `col_seq`, `col_beg`, `col_end`, `meta`, `skip`, `l_nm`, `names`), per-bin `loffset`, and metadata pseudo-bin.
  - `compressionLevel`: `0..=9` (default `6`, matching `bam-index`).
  - `requireBgzfEof`: `boolean` (default `false`; when `true`, fails closed with `missing_bgzf_eof`).
- **Strict sort-order & framing verification:**
  - Enforces strict BGZF framing (`invalid_bgzf`, exit `2` on plain gzip or plain text).
  - Enforces contiguous chromosome grouping (same chromosome cannot reappear after another chromosome began, `unsorted_records`, exit `2`) and monotonic non-decreasing start coordinates within each chromosome (`unsorted_records`, exit `2`).
- **Incumbent oracle:** `tabix -p vcf|bed|gff` and `tabix -C -p vcf|bed|gff` (htslib 1.19), verified via both structure parsing (`moonwater-bamio::index::TbiIndex`/`CsiIndex`) and randomized `tabix <file> <region>` vs. `moonwater slice` query equivalence.

---

### 3.4 `moonwater.vcf-concat@0.1.0`

**Purpose:** Variadic streaming concatenation of ordered plain-text VCF 4.x shards (e.g., per-chromosome or per-interval caller shards) into one valid VCF 4.x stream under a single [ADR-0008](0008-self-certifying-provenance-receipts.md) receipt.

- **Core crate dependencies:** `moonwater-vcfio` only (`0` external crates).
- **Ports (`moonwater-stream-v2`, [ADR-0026](0026-variadic-streaming-ports-bam-cat-and-bam-index.md)):**
  - Input port `variants` (`variadic: true`, `minItems: 1`, ordered explicitly via repeated `--input-port variants=...` or `--input-list variants=...`).
  - Output port `concatenated` (plain-text VCF 4.x with `\n` line endings).
- **Scientific Configuration (`schema.moonwater.vcf-concat.v1`):**
  - `headerPolicy`: `"strict"` (default) | `"first"`.
    - `"strict"`: emits shard #1's header verbatim and verifies every subsequent shard has (a) exact same `#CHROM` sample column list in exact order (`sample_header_mismatch`), and (b) no `##INFO`/`##FORMAT`/`##FILTER` IDs declared with conflicting `Type`/`Number` definitions (`header_definition_conflict`).
    - `"first"`: emits shard #1's header verbatim and requires only exact `#CHROM` sample column equality (matching `bcftools concat` fast path).
  - `allowOverlaps`: `boolean` (default `false`).
    - `false` (default): enforces non-overlapping monotonic shard boundaries — if shard `k+1` emits a record on the same chromosome with `POS < last_pos` (or `POS <= last_pos` when `allowDuplicatePositions: false`), or re-introduces a previously finished chromosome, fails closed with `overlapping_shards` (exit `2`).
    - `true`: allows arbitrary shard record order without cross-shard coordinate monotonicity checks (for intentionally unsorted concatenation; still does not sort).
  - `allowDuplicatePositions`: `boolean` (default `true`; allows multiple distinct alleles/records at the same `(CHROM, POS)` across shard boundary when `allowOverlaps: false`, matching standard VCF multi-record representation).
- **Memory & streaming:** Streams each shard in $O(\text{header} + L_{\max})$ RAM via `moonwater-stream-v2` (`mw_stream_end_item`), emitting shard #1's header immediately and concatenating all subsequent shards' body lines directly.
- **Error kinds:** `invalid_config`, `compressed_input`, `invalid_utf8`, `sample_header_mismatch`, `header_definition_conflict`, `overlapping_shards`, `vcfio` parse/limit errors, `too_many_items`, `io_error`.
- **Incumbent oracle:** `bcftools concat --no-version -Ov` (1.19).

---

### 3.5 `moonwater.vcf-query@0.1.0`

**Purpose:** Deterministic, streaming plain-text VCF 4.x → TSV feature extractor replacing fragile `bcftools query -f` shell quoting with an explicit, structured, schema-validated column list.

- **Core crate dependencies:** `moonwater-vcfio` only (`0` external crates).
- **Ports (`moonwater-stream-v1`):**
  - Input port `variants` (plain-text VCF 4.x).
  - Output port `table` (canonical UTF-8 TSV with `\n` line endings).
- **Scientific Configuration (`schema.moonwater.vcf-query.v1`):**
  - `columns`: required non-empty ordered array of structured field selectors:
    - Fixed site columns: `"CHROM"`, `"POS"`, `"ID"`, `"REF"`, `"ALT"`, `"QUAL"`, `"FILTER"`.
    - `INFO` selectors: `"INFO/<KEY>"` (emits raw value; for `Type=Flag`, emits `"1"` when present and `"0"` when absent).
    - `FORMAT` selectors: `"FORMAT/<KEY>"` (requires VCF to have `>= 1` sample column; fails closed with `no_samples_for_format_column` if absent).
  - `sampleMode`: `"long"` (default when any `FORMAT/*` column is selected) | `"wide"`.
    - `"long"`: emits one row per `(variant, selected_sample)` with an explicit `SAMPLE` column inserted before the first `FORMAT/*` column (or at a fixed position — see Open Decision #5 below).
    - `"wide"`: emits one row per variant, expanding each `"FORMAT/<KEY>"` across selected samples as `<SAMPLE>:<KEY>` columns in exact sample order.
  - `samples`: optional `string[]` (default `null` = all VCF samples in header order; when provided, selects strictly those samples in the requested order and fails closed with `unknown_sample` if any requested sample is absent from `#CHROM`).
  - `includeHeader`: `boolean` (default `true`; emits exact TSV column header row matching the output columns).
  - `missingValue`: `string` (default `"."`; must contain no `\t`, `\r`, or `\n`).
  - `allowUndeclaredTags`: `boolean` (default `true`; when `false`, fails closed with `undeclared_tag` if an `INFO/<KEY>` or `FORMAT/<KEY>` selector is not declared in the VCF header).
- **Streaming & determinism:** Strictly $O(\text{header} + L_{\max})$ RAM, preserving exact input variant order, zero floating-point reformatting (values emitted verbatim as exact VCF strings).
- **Error kinds:** `invalid_config`, `compressed_input`, `invalid_utf8`, `no_samples_for_format_column`, `unknown_sample`, `undeclared_tag`, `vcfio` parse/limit errors, `io_error`.
- **Incumbent oracle:** `bcftools query -f ...` (1.19).

---

## 4. Open Contract Decisions for Maintainer Approval

Before any Wave A Rust implementation begins, please confirm or adjust these five specific contract choices:

1. **`bed-subtract` — `minOverlapFraction` semantics under `mode: "trim"`:** Should `minOverlapFraction` apply to the *union* of all `b` intervals overlapping `a` (proposed above, matching `bedtools subtract -f` when `b` is merged), or per individual `b` record? (Recommended: union of merged `b` so `bed-subtract` depends strictly on the mathematical point-set of `b` and satisfies exact set-algebra laws.)
2. **`fasta-index` — `allowEmptySequences` default:** Default `false` (fail closed on 0-bp FASTA entries) or `true` (emit `0\tOFFSET\t0\t0`, matching `samtools faidx`)? (Recommended: `false` to fail closed on accidental blank contigs, with opt-in `true` for exact `samtools faidx` compatibility.)
3. **`tabix-index` — symbolic VCF `INFO/END`:** For symbolic VCF records (`<DEL>`, `<DUP>`, `<INV>`, `<CNV>`), should `tabix-index` use `INFO/END` as the interval end coordinate (matching htslib `tabix -p vcf`), and fail closed if `INFO/END < POS`? (Recommended: yes.)
4. **`vcf-concat` — `headerPolicy: "strict"` vs. header merging:** Should `vcf-concat` stay strictly single-pass `O(1)`-RAM by emitting shard #1's header verbatim (proposed above, matching `bam-cat` in ADR-0026), rather than buffering all shards to union `##contig` headers? (Recommended: yes — preserves browser `O(1)`-RAM streaming via `moonwater-stream-v2`.)
5. **`vcf-query` — `SAMPLE` column placement in `sampleMode: "long"`:** Should `"SAMPLE"` be an explicit selector in `columns` (required when `sampleMode == "long"`), or auto-inserted? (Recommended: explicit `"SAMPLE"` selector when `sampleMode == "long"` so `columns` is the 100% literal, self-documenting output header with zero hidden columns.)

---

## 5. Planned Verification & Delivery Order

Once approved, Wave A will be implemented sequentially (one PR per tool or tight pair, each with unit + `deep_coverage` tests, `wasm32-unknown-unknown` & `wasm32-wasip1` parity, independent Python oracle, live incumbent differential + fuzz cases, and Lean 4 proofs where applicable):

1. `moonwater.bed-subtract@0.1.0` + Lean 4 `IntervalAlgebra.lean` subtraction proofs
2. `moonwater.fasta-index@0.1.0`
3. `moonwater.vcf-query@0.1.0`
4. `moonwater.vcf-concat@0.1.0` (reusing `moonwater-stream-v2`)
5. `moonwater.tabix-index@0.1.0` (reusing `moonwater-bgzf` / `moonwater-bamio`)

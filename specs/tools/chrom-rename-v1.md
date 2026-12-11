# Tool Contract: `moonwater.chrom-rename` v0.1.0

- **Tool ID:** `moonwater.chrom-rename`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-11)
- **Kind:** `transform`
- **Domain:** `io`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **Maturity:** `experimental`
- **Scientific validation:** `not-provided`
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** none (Rust `std` only; 0 external dependencies, 0 internal workspace crate dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in `crates/chrom-rename`
- **WebAssembly ABI:** `moonwater-abi-v2` (0 host imports; portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`)

## 1. Purpose

`moonwater.chrom-rename` deterministically renames chromosome / contig
identifiers across plain-text **BED3+**, **VCF 4.x**, **GFF3/GTF**, and
**`.chrom.sizes` / `.fa.fai`** files using an explicit two-column tab-separated
alias mapping (`old_name\tnew_name`), while preserving all non-contig columns
and metadata verbatim and normalizing line endings cleanly to `\n`.

It addresses one of the most frequent sources of silent empty-overlap bugs in
bioinformatics pipelines: mixing contig naming conventions across files from
different assemblies or providers (for example UCSC `chr1` / `chrM`, Ensembl
`1` / `MT`, and RefSeq `NC_060925.1` / `NC_000001.11`).

### When to use
- Harmonizing contig names across BED3+, VCF 4.x, GFF3/GTF, or `.chrom.sizes` /
  `.fa.fai` files before interval intersection, mapping, variant filtering, or
  annotation projection (for example before `moonwater.bed-map`,
  `moonwater.vcf-bed-intersect`, `moonwater.bed-windows`, or
  `moonwater.gff-to-bed`).
- Rewriting VCF `##contig=<...,ID=OLD,...>` meta-header entries and GFF3
  `##sequence-region <old> <start> <end>` directives alongside data records.
- Composing in typed Moonwater recipes and the Visual Recipe Composer under
  Decision 4A format-resolved port typing.
- Copying `crates/chrom-rename/src/lib.rs` directly into an external Rust crate
  (`moonwater vendor moonwater.chrom-rename --out <DIR>`, single-file layout).

### When not to use
- On compressed inputs (`.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly without
  decompressing at the boundary first (for example via `--decompress gzip` on
  `moonwater chrom-rename` or `moonwater.gzip-decompress`). Both `input` and
  `aliases` reject compressed container signatures at byte offset 0 with exit
  code `2`.
- On binary formats (BAM, CRAM, BCF) or FASTA/FASTQ sequence files.
- When you need coordinate liftover across different genome builds rather than
  identical-coordinate contig renaming.
- When embedded `##FASTA` sequences at the tail of a GFF3 file must be retained
  and renamed (see §5.3).

## 2. Inputs, Outputs, and Decision 4A Dynamic Port Typing

### Declared ports (`moonwater-abi-v2`)

| Direction | Port name | Type | Required | Declared Semantic Contract |
| --- | --- | --- | --- | --- |
| Input | `input` | `bytes` v1 | Yes | `semantic.genomics.plain-text-record-v1` |
| Input | `aliases` | `bytes` v1 | Yes | `semantic.genomics.chrom-alias-map-v1` |
| Output | `renamed` | `bytes` v1 | Yes | `semantic.genomics.plain-text-record-v1` |

### Approved Decision 4A: Format-Resolved Semantic Port Typing

In `moonwater check-recipe`, `web/src/catalog/validate.ts`,
`web/src/workbench/recipeRunner.ts`, and the Visual Recipe Composer
(`web/src/composer/`), `moonwater.chrom-rename`'s `input` and `renamed` ports
resolve from the generic `semantic.genomics.plain-text-record-v1` contract to
the exact concrete semantic contract selected by the step's validated
`config.format`:

| `config.format` | Effective Semantic Contract (`input` and `renamed`) |
| --- | --- |
| `"bed"` | `semantic.intervals.plain-text-bed3` |
| `"vcf"` | `semantic.variants.plain-text-vcf4` |
| `"gff"` | `semantic.annotations.gff3-or-gtf` |
| `"chrom_sizes"` | `semantic.genomics.chrom-sizes` |

Consequently:
- Wiring `chrom-rename (format="bed").renamed -> bed-map.targets` or
  `bed-merge.merged -> chrom-rename (format="bed").input` passes recipe
  validation (`composition: "compatible"`).
- Wiring `chrom-rename (format="vcf").renamed -> vcf-filter.variants` passes.
- Wiring `chrom-rename (format="gff").renamed -> gff-to-bed.annotations` passes.
- Wiring `chrom-rename (format="chrom_sizes").renamed -> bed-windows.genome`
  passes.
- Wiring `chrom-rename (format="vcf").renamed -> bed-map.targets` or
  `chrom-rename (format="bed").renamed -> vcf-filter.variants` fails closed as
  an incompatible semantic contract.
- Any `bytes` v1 output still upcasts cleanly into `semantic.io.raw-bytes` (such
  as `moonwater.bgzf-compress`).

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`schema.moonwater.chrom-rename.v1`)

| Field | Type | Values | Required in JSON | Default | Meaning |
| --- | --- | --- | --- | --- | --- |
| `format` | `enum` | `"bed"`, `"vcf"`, `"gff"`, `"chrom_sizes"` | **Yes** | `"bed"` (catalog UI default) | Explicit input/output format. Never auto-detected or sniffed. |
| `unmappedPolicy` | `enum` | `"reject"`, `"keep"`, `"drop"` | No | `"reject"` | Policy when a data record's contig is absent from `aliases`. |

Validation rules:
- Input JSON must be a strict JSON object with no trailing bytes, no unknown
  keys, and no duplicate keys; invalid JSON or unknown keys fail closed with
  `InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).
- `format` MUST be explicitly present in JSON passed to `parse_config` (never
  silently defaulted or sniffed from file contents). Omitting `format` fails
  closed with exit code `3`.
- `unmappedPolicy` is optional and defaults to `"reject"` when omitted.
  - `"reject"`: fails closed (`unmapped_chrom`, exit code `2`, `0` output bytes)
    if any data record's contig is missing from `aliases`.
  - `"keep"`: emits unmapped data records with their original contig name
    unchanged.
  - `"drop"`: omits unmapped data records from output.

### Execution settings (`Limits` — never alter valid scientific outputs)

| Field | Default (native) | Default (browser WASM) | Meaning |
| --- | --- | --- | --- |
| `max_line_bytes` | `1_048_576` (1 MiB) | `1_048_576` (1 MiB) | Maximum length of any single line (excluding `\r`/`\n`) in `aliases` or `input`. |
| `max_records` | `50_000_000` | `500_000` | Maximum alias entries in `aliases` and maximum data records in `input` (enforced independently per stream). |
| `max_input_bytes` | `268_435_456` (256 MiB) | `16_777_216` (16 MiB) | Maximum bytes read per input port (`aliases` and `input` independently). |
| `max_output_bytes` | `1_073_741_824` (1 GiB) | `33_554_432` (32 MiB) | Maximum buffered output bytes written to `renamed`. |

Exceeding any execution limit fails closed with exit code `4`
(`STATUS_LIMIT = 4`) and writes `0` bytes to the output stream.

## 4. Alias Map Grammar (`semantic.genomics.chrom-alias-map-v1`)

The `aliases` port is a plain-text, UTF-8/ASCII 2-column tab-separated table:

```text
# comment line (skipped)
NC_060925.1	chr1
1	chr1
MT	chrM
```

Exact rules:
1. Compressed container magic at byte offset 0 (`gzip` `1f 8b`, `bzip2` `BZh`,
   `zstd` `28 b5 2f fd`, `xz` `fd 37 7a 58 5a 00`) is rejected with
   `compressed_input` (exit code `2`).
2. Both `\r\n` and `\n` line endings are accepted (trailing final newline
   optional). Lines containing NUL (`0x00`) or invalid binary control bytes
   outside printable ASCII are rejected with exit code `2`.
3. Blank lines (0 bytes after stripping `\r`/`\n`) and `#` comment lines
   (first byte `#`) are skipped.
4. Every remaining line MUST split on `\t` into **exact column count `2`**
   (`old_name\tnew_name`). Any line with `!= 2` tab-separated fields (including
   space-only lines or 3+ column lines) fails closed (`invalid_alias_columns`,
   exit code `2`).
5. Both `old_name` and `new_name` MUST be non-empty printable non-whitespace
   ASCII (`0x21..=0x7E`, matching `moonwater-bedio`, `moonwater-vcfio`, and
   `moonwater-gffio`). Empty names, spaces/whitespace inside names, control
   characters, or non-ASCII bytes fail closed (`invalid_alias_name`, exit code
   `2`).
6. Duplicate `old_name` keys in `aliases` fail closed (`duplicate_alias_key`,
   exit code `2`), even if both rows map to the same `new_name`.
7. Distinct `old_name` keys MAY map to the same `new_name` (for example both
   `NC_060925.1 -> chr1` and `1 -> chr1` in one shared alias table). For
   `format == "chrom_sizes"`, if the input table actually produces duplicate
   output contig names, `chrom_sizes` fails closed with
   `duplicate_output_chrom` (see §5.4).

## 5. Exact Per-Format Rewriting Semantics

All four formats share these invariants:
- Compressed container magic (`gzip`, `bzip2`, `zstd`, `xz`) at byte offset 0
  fails closed with `compressed_input` (exit code `2`, `0` output bytes).
- Both `\r\n` and `\n` input line endings are accepted; all emitted lines are
  terminated with `\n`.
- All non-contig columns are preserved verbatim without re-formatting numbers,
  scores, attributes, or extra columns.
- Output is assembled in a bounded buffer (capped by `max_output_bytes`) and
  written to the output sink only after the entire input stream succeeds,
  guaranteeing strictly **`0` output bytes** on any error (`unmapped_chrom`,
  `duplicate_output_chrom`, malformed input, or limit violation).

### 5.1 BED (`format == "bed"`)

- Blank lines (`""`), `#` comment lines (`#...`), and UCSC header lines
  (`track `, `track\t`, `browser `, `browser\t`) are preserved verbatim
  (normalized to `\n`).
- Every other line is a data record and MUST satisfy:
  - At least 3 tab-separated fields (`chrom`, `start`, `end`, optional cols 4+).
  - `chrom` (column 1) is non-empty printable non-whitespace ASCII
    (`0x21..=0x7E`).
  - `start` (column 2) and `end` (column 3) are strict unsigned ASCII `u64`
    integers satisfying `0 <= start < end`.
  - Any violation fails closed with exit code `2`.
- Column 1 (`chrom`) is looked up in `aliases`:
  - Mapped (`old -> new`): emit `new` followed by verbatim `\t` and columns
    `2..N`, then `\n`.
  - Unmapped under `"reject"`: fail closed (`unmapped_chrom`, exit code `2`,
    `0` output bytes).
  - Unmapped under `"keep"`: emit the line verbatim + `\n`.
  - Unmapped under `"drop"`: omit the line.

### 5.2 VCF 4.x (`format == "vcf"`)

- Requires a valid VCF header matching `moonwater-vcfio`:
  - Leading blank lines before `##fileformat=` are skipped (matching `vcfio`);
    empty input or a first non-empty line not matching `##fileformat=VCFv<tok>`
    (with non-empty printable ASCII suffix) fails closed (`missing_fileformat`,
    exit code `2`).
  - Zero or more `##...` meta-information lines follow; empty lines inside the
    header fail closed (`empty_line`, exit code `2`).
  - A mandatory column header line `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO`
    (optionally followed by `\tFORMAT` and one or more non-empty non-control
    UTF-8 sample names) terminates the header. Missing or malformed `#CHROM`
    header fails closed (`missing_header` / `invalid_header`, exit code `2`).
- **`##contig=<...>` meta-header rewriting:**
  - For any header line starting with `##contig=<` and ending with `>`, scan
    top-level comma-separated `KEY=VALUE` entries inside `<...>` while
    respecting double-quoted strings (`"..."` with `\"` escapes) so commas
    inside quoted values are not treated as separators.
  - If a top-level `ID=<old>` field is present with non-empty `<old>`:
    - If `<old>` is in `aliases` (`old -> new`): rewrite ONLY the `<old>` span
      to `<new>`, preserving all surrounding fields, ordering, and bytes inside
      `<...>` verbatim.
    - If `<old>` is NOT in `aliases`:
      - Under `unmappedPolicy == "drop"`: omit this `##contig` line.
      - Under `unmappedPolicy == "reject"` or `"keep"`: preserve this
        `##contig` line verbatim. (Unused decoy/alt contigs listed in the VCF
        header do **not** falsely fail `"reject"` when every actual variant
        record is mapped.)
  - All other `##...` meta-header lines and the `#CHROM...` header line are
    preserved verbatim + `\n`.
- **Variant data lines:**
  - Empty lines or `#`-prefixed lines after `#CHROM` fail closed (exit code `2`).
  - Each data line MUST have `>= 8` tab-separated fields matching the `#CHROM`
    header column count, with valid printable non-whitespace ASCII `CHROM`
    (`0x21..=0x7E`) and strict positive unsigned ASCII `u64` `POS` (`>= 1`).
    Malformed lines fail closed with exit code `2`.
  - Column 1 (`CHROM`) is rewritten per `aliases` & `unmappedPolicy` (`reject`
    fails closed with `unmapped_chrom`, `keep` preserves verbatim, `drop` omits).
    Columns `2..N` are preserved verbatim.

### 5.3 GFF3 / GTF (`format == "gff"`)

- Blank lines are preserved verbatim (`\n`).
- **`##FASTA` directive (consistent with `moonwater-gffio`):**
  - When a line equals `##FASTA` (after stripping `\r`/`\n`), feature parsing
    terminates cleanly (EOF), matching `moonwater_gffio::GffReader` in GFF3
    mode. The `##FASTA` line and any trailing embedded FASTA sequences are
    omitted so the renamed GFF stream never contains stale, un-renamed FASTA
    sequence headers.
- **`##sequence-region` directive rewriting:**
  - For any line starting with `##sequence-region ` or `##sequence-region\t`,
    extract the first non-whitespace token `<old>` immediately after the
    whitespace following `##sequence-region`:
    - If `<old>` is in `aliases` (`old -> new`): replace only the `<old>` token
      span with `<new>`, preserving exact surrounding whitespace and
      `<start> <end>` verbatim.
    - If `<old>` is NOT in `aliases`: omit the directive line under `"drop"`,
      and preserve it verbatim under `"reject"` or `"keep"`.
- All other `#` comment/directive lines (`##gff-version 3`, `###`, `# ...`) are
  preserved verbatim + `\n`.
- **Feature data lines:**
  - Must have **exact column count `9`** tab-separated fields (`seqid`,
    `source`, `type`, `start`, `end`, `score`, `strand`, `phase`, `attributes`).
  - `seqid` (column 1) must be non-empty printable non-whitespace ASCII
    (`0x21..=0x7E`).
  - `start` (column 4) and `end` (column 5) must be strict unsigned ASCII `u64`
    integers satisfying 1-based closed `1 <= start <= end`.
  - Malformed lines fail closed with exit code `2`.
  - Column 1 (`seqid`) is rewritten per `aliases` & `unmappedPolicy`; columns
    `2..9` are preserved verbatim.

### 5.4 Chromosome sizes / FASTA index (`format == "chrom_sizes"`)

- Blank lines and `#` comment lines are skipped (not emitted, matching
  `moonwater_bedio::Genome` / `bed-windows` / `bed-slop` / `bed-complement`).
- Every remaining line is a contig entry and MUST satisfy:
  - At least 2 tab-separated fields (supports both 2-column UCSC `.chrom.sizes`
    and 5-column SAMtools `.fa.fai`, preserving columns `2..N` verbatim).
  - Column 1 (`chrom`) is non-empty printable non-whitespace ASCII
    (`0x21..=0x7E`).
  - Column 2 (`size`) is a strict positive unsigned ASCII `u64` integer
    (`>= 1`).
  - Malformed lines fail closed with exit code `2`.
- Column 1 is rewritten per `aliases` & `unmappedPolicy`:
  - Mapped -> target contig is `new`.
  - Unmapped under `"reject"` -> fail closed (`unmapped_chrom`, exit code `2`,
    `0` output bytes).
  - Unmapped under `"keep"` -> target contig is `old`.
  - Unmapped under `"drop"` -> omit line (does not claim an output contig name).
- **Output contig uniqueness invariant:**
  - Every emitted contig name is tracked in a set. If an emitted line would
    produce a contig name already emitted earlier (whether from two source
    contigs mapped to the same target name, duplicate source rows, or an
    unmapped `"keep"` contig colliding with a renamed contig), execution fails
    closed with `duplicate_output_chrom` (exit code `2`, `0` output bytes).

## 6. Exit Codes and PHI-Safe Diagnostics (ADR-0010)

| Exit / ABI Status | Meaning |
| --- | --- |
| `0` (`STATUS_OK`) | Success; canonical renamed stream written to output. |
| `1` | Host I/O error (native CLI only). |
| `2` (`STATUS_INPUT`) | Compressed input, malformed alias map (`invalid_alias_columns`, `invalid_alias_name`, `duplicate_alias_key`), malformed BED/VCF/GFF/chrom_sizes input, `unmapped_chrom` under `unmappedPolicy="reject"`, or `duplicate_output_chrom` in `chrom_sizes`. Strictly `0` output bytes written. |
| `3` (`STATUS_CONFIG`) | Invalid or incomplete JSON configuration (including missing `format` or unknown keys), or invalid CLI usage. |
| `4` (`STATUS_LIMIT`) | Execution limit exceeded (`line_too_long`, `too_many_records`, `input_too_large`, `output_too_large`). Strictly `0` output bytes written. |

**PHI-safe diagnostics:** Error messages report only structural error kinds,
port names (`input` / `aliases`), 1-based line numbers, 0-based record indices,
and numeric limits—never echoing raw data line payloads or user identifiers.

## 7. Validation Plan

- **Independent Python reference oracle:**
  `validation/chrom-rename/verify_reference.py` implements the complete
  contract independently in pure Python stdlib and verifies byte-for-byte
  equivalence across:
  1. Standalone `moonwater-chrom-rename` CLI,
  2. Unified `moonwater run moonwater.chrom-rename` CLI,
  3. Unified `moonwater chrom-rename` subcommand (including `--decompress gzip`
     and `--receipt`),
  4. Release WASM module (`moonwater-abi-v2`, 0 host imports) executed in Node.js,
  across all 4 formats (`bed`, `vcf`, `gff`, `chrom_sizes`), all 3
  `unmappedPolicy` values (`reject`, `keep`, `drop`), CRLF normalization,
  VCF `##contig` and GFF `##sequence-region` / `##FASTA` rules, and all
  fail-closed error cases (verifying exit codes and `0` stdout bytes).
- **Decision 4A composition tests:**
  - Rust CLI integration tests (`crates/cli/tests/chrom_rename.rs`) verify
    valid multi-port DAG recipes (`chrom-rename -> bed-map`,
    `chrom-rename -> vcf-filter`, `chrom-rename -> gff-to-bed`,
    `chrom-rename -> bed-windows`) pass `check-recipe` AND execute end-to-end
    via `run-recipe`, while mismatched recipes (`chrom-rename (vcf) -> bed-map`)
    fail closed with `incompatible_recipe`.
  - TypeScript Composer tests (`web/src/composer/composer.test.ts`) verify
    live port badges, `chrom-alias-map` external input typing, compatible vs
    incompatible edge checks, `resolveRecipePipeline`, and `validateCatalog`.
- **Portability checks:**
  Native Rust tests, `wasm32-unknown-unknown` release build (0 host imports),
  and `wasm32-wasip1` test execution under Node.js.

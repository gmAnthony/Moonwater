# Tool Contract: `moonwater.redact` v0.1.0

- **Tool ID:** `moonwater.redact`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-09)
- **Kind:** `transform`
- **Domain:** `privacy`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio`, `moonwater-bedio`, `moonwater-vcfio` (internal workspace crates; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crates (`crates/redact`, `crates/seqio`, `crates/bedio`, `crates/vcfio`)
- **Scientific validation:** `not-provided`

## 1. Purpose and Honest Privacy Disclaimer

`moonwater.redact` is a deterministic, grammar-preserving non-cryptographic
anonymizer (*"keep the grammar, remove the biology"*) for plain-text FASTA,
FASTQ, BED3+, and VCF 4.x files. Given an explicit input `format` and an
explicit unsigned 64-bit `seed`, it replaces identifying biological content
(sequence bases, read/sequence headers and descriptions, UCSC track/browser
comments, VCF meta-information lines, sample IDs, variant IDs, INFO values,
genotypes, and optionally contig names and genomic coordinates) while
preserving structural syntax, lengths, mate-pair suffixes, `N`-base positions,
interval widths/overlaps, variant classes (`SNP`, `indel`, `MNP`, `other`),
`QUAL`/`FILTER` values, ploidy, phasing separators, and missingness.

> **Honest Privacy Disclaimer (Constitution Articles 2 & 3):**
> `moonwater.redact` is a **non-cryptographic structural scrambler** designed
> to help researchers and clinical bioinformaticians share small structural bug
> reproducers safely without exposing raw biological sequences or obvious
> identifying metadata. It is **NOT** a cryptographic encryption tool, **NOT**
> a de-identification guarantee against statistical linkage attacks (for
> example, preserving `QUAL`, `FILTER`, read lengths, or contig lengths may
> still be distinctive in rare datasets), and **NOT** a legal HIPAA Safe Harbor
> or GDPR anonymization certification. Users remain responsible for reviewing
> redacted outputs before sharing them outside authorized environments.

### When to use
- Creating shareable, deterministic structural bug reproducers from sensitive
  FASTA, FASTQ, BED, or VCF 4.x files locally via CLI or offline in the browser
  WASM workbench (zero uploads, zero network requests).
- Redacting paired-end R1/R2 FASTQ files independently with the same `seed` and
  `preserveMateSuffix: true` so the pair remains synchronized under
  `moonwater.fastq-pair-check`.
- Redacting a VCF and a BED file independently with the same `seed` and
  `coordinateShift: "random_offset"` so matching contigs receive the identical
  deterministic offset `Δ_c`, preserving exact interval overlaps under
  `moonwater.vcf-bed-intersect`.

### When not to use
- As a legal HIPAA Safe Harbor / GDPR de-identification substitute or
  cryptographic cipher.
- On compressed inputs (`.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly without
  decompressing at the pipeline boundary first (for example via
  `moonwater.gzip-decompress`). All three format parsers reject compressed
  container signatures at byte offset 0 with exit code `2`.
- On binary formats (BAM, CRAM, BCF) or when BED columns 4–12 must be retained
  verbatim (BED output is canonical BED3 so column 4 names cannot leak
  clinical or gene identifiers).

## 2. Inputs and Outputs

### Input port
- **`input`**: `bytes` v1
  - Semantic contract: `semantic.privacy.plain-text-genomics-record` —
    plain-text FASTA, FASTQ, BED3+, or VCF 4.x bytes matching the explicitly
    configured `format` parameter, validated strictly by `moonwater-seqio`,
    `moonwater-bedio`, or `moonwater-vcfio`. Compressed container magic bytes
    at offset 0 are rejected deterministically with exit code `2`.

### Output port
- **`redacted`**: `bytes` v1
  - Semantic contract: `semantic.privacy.plain-text-genomics-record` —
    canonical plain-text output in the same declared format (normalized to LF
    `\n` line endings) that parses cleanly in downstream Moonwater tools
    (`seq-stats`, `fastq-pair-check`, `bed-stats`, `vcf-stats`, `vcf-filter`,
    `vcf-bed-intersect`).

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)

| Field | Type | Bounds / Values | Required in JSON | Default | Applicable formats | Meaning |
| --- | --- | --- | --- | --- | --- | --- |
| `format` | `enum` | `"fasta"`, `"fastq"`, `"bed"`, `"vcf"` | **Yes** | `"fastq"` (catalog UI default) | All | Explicit input/output format. Never auto-detected. |
| `seed` | `integer` | `0..=u64::MAX` (`0..=9007199254740991` in browser/JSON schema) | **Yes** | `42` (catalog UI default) | All | Explicit unsigned 64-bit PRNG seed. Zero ambient randomness or clocks. |
| `qualities` | `enum` | `"keep"`, `"scramble"` | No | `"keep"` | `fastq` | `"keep"` preserves quality bytes verbatim; `"scramble"` replaces each quality byte with a deterministic Phred+33 ASCII byte in `33..=73` (`!`..`I`, Q0..Q40). |
| `preserveMateSuffix` | `boolean` | `false`, `true` | No | `true` | `fasta`, `fastq` | When `true`, preserves `/1` or `/2` mate suffixes (detected from legacy `/1`/`/2` ID endings or Casava 1.8+ `1:`/`2:` description tokens) on emitted IDs (`read_000001/1`, `seq_000001/2`). |
| `chromPolicy` | `enum` | `"keep"`, `"pseudonymize"` | No | `"keep"` | `bed`, `vcf` | `"keep"` preserves contig names verbatim; `"pseudonymize"` maps distinct contigs in order of first appearance to `contig_1`, `contig_2`, ... (synchronized across VCF `##contig` headers, data records, and breakend mates). |
| `coordinateShift` | `enum` | `"random_offset"`, `"none"` | No | `"random_offset"` | `bed`, `vcf` | `"random_offset"` adds a deterministic per-contig positive integer offset `Δ_c` in `[1_000, 1_000_000]` derived from `(seed, original_chrom)` to every BED `[start, end)`, VCF `POS`, VCF `##contig` `length`, and VCF breakend mate position. Checked `u64` overflow fails with exit code `4`. |
| `infoPolicy` | `enum` | `"clear"`, `"preserve_shape"` | No | `"clear"` | `vcf` | `"clear"` replaces `INFO` with `.` and strips `##INFO` meta-lines; `"preserve_shape"` preserves `INFO` flag/key names with redacted typed placeholders (`1`, `1.0`, `X`, `redacted`, `.`) and sanitized `##INFO` meta-lines. |

Validation rules:
- `format` and `seed` MUST be explicitly present in JSON configuration
  (`parse_config`). Omitting either field fails with `InvalidConfig` (exit
  code `3`, WASM `STATUS_CONFIG = 3`).
- Optional fields (`qualities`, `preserveMateSuffix`, `chromPolicy`,
  `coordinateShift`, `infoPolicy`) default to the values listed above when
  omitted from JSON, and are strictly type- and enum-checked whenever present.
- Format-specific options are accepted and validated across all formats (so
  switching `format` in interactive UIs does not invalidate unrelated fields)
  and act as documented no-ops on non-applicable formats.
- Unknown keys, duplicate keys, negative or fractional `seed`, nested
  objects/arrays, invalid UTF-8, or trailing bytes fail deterministically with
  `InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — maximum single FASTA/FASTQ record size forwarded
  to `moonwater-seqio` (default `1 GiB` native; `16 MiB` browser WASM).
- `max_line_bytes: usize` — maximum BED/VCF line length forwarded to
  `moonwater-bedio` / `moonwater-vcfio` (default `1 MiB`).
- `max_records: usize` — maximum records processed in any format (default
  `50_000_000` native; `500_000` browser WASM).
- Exceeding any execution limit or encountering a `u64` coordinate-shift
  overflow returns a structured limit error (exit code `4`, WASM
  `STATUS_LIMIT = 4`).

## 4. Exact Deterministic PRNG (`SplitMix64`) and Per-Contig Offset

All randomness is strictly determined by `seed: u64` using the exact 64-bit
**SplitMix64** generator (all arithmetic wrapping modulo `2^64`):

```text
state_0 = seed

next_u64():
    state = (state + 0x9E3779B97F4A7C15) mod 2^64
    z = state
    z = ((z XOR (z >> 30)) * 0xBF58476D1CE4E5B9) mod 2^64
    z = ((z XOR (z >> 27)) * 0x94D049BB133111EB) mod 2^64
    return (z XOR (z >> 31)) mod 2^64
```

Uniform selection from a table of length `n > 0` uses exact unsigned remainder:

```text
index = next_u64() mod n
```

A single stream-level `SplitMix64::new(seed)` instance is advanced strictly in
record and token order as specified below.

### Deterministic Per-Contig Coordinate Offset (`contig_offset`)

When `coordinateShift == "random_offset"`, the offset `Δ_c` for an original
contig name `chrom` (UTF-8 bytes `b_0, b_1, ..., b_{k-1}`) is computed
independently of the stream PRNG using 64-bit FNV-1a seeded with `seed`
followed by one `SplitMix64` draw:

```text
h = 0xCBF29CE484222325 XOR seed
for byte b in chrom.as_bytes():
    h = ((h XOR b) * 0x00000100000001B3) mod 2^64
rng_c = SplitMix64(h)
delta_c = 1_000 + (rng_c.next_u64() mod 999_001)   // inclusive [1_000, 1_000_000]
```

Because `Δ_c` depends exclusively on `(seed, original_chrom)`, redacting a BED
file and a VCF file separately with the same `seed` shifts every shared contig
by the exact same `Δ_c`, preserving interval containment and overlaps across
files.

## 5. Exact Per-Format Grammar-Preserving Rules

### 5.1 Shared Nucleotide Scrambling Rule

For each byte `b` in a nucleotide sequence (FASTA sequence, FASTQ sequence,
VCF `REF`, VCF nucleotide `ALT`, or VCF breakend anchor bases):

| Input byte `b` | PRNG draws | Output table / rule |
| --- | --- | --- |
| `A`, `C`, `G`, `T` | 1 (`mod 4`) | `['A', 'C', 'G', 'T']` |
| `a`, `c`, `g`, `t` | 1 (`mod 4`) | `['a', 'c', 'g', 't']` |
| `U` | 1 (`mod 4`) | `['A', 'C', 'G', 'U']` |
| `u` | 1 (`mod 4`) | `['a', 'c', 'g', 'u']` |
| `N`, `n` | 0 | Preserved verbatim (`N` / `n`) |
| `R,Y,S,W,K,M,B,D,H,V` | 1 (`mod 10`) | `['R','Y','S','W','K','M','B','D','H','V']` |
| `r,y,s,w,k,m,b,d,h,v` | 1 (`mod 10`) | `['r','y','s','w','k','m','b','d','h','v']` |
| Any other byte (e.g. `-`, `*`, `.`) | 0 | Preserved verbatim as structural token |

### 5.2 Mate Suffix Detection (`preserveMateSuffix`)

Given a FASTA or FASTQ header split at its first ASCII space (`0x20`) or tab
(`0x09`) into `(id, description)`:

1. If `id` ends with `"/1"` → mate `'1'`.
2. Else if `id` ends with `"/2"` → mate `'2'`.
3. Else if `description` is present: strip leading ASCII spaces/tabs (`0x20`,
   `0x09`); if the remainder starts with `"1:"` → mate `'1'`; if it starts with
   `"2:"` → mate `'2'`.
4. Otherwise → no mate suffix.

### 5.3 FASTA (`format: "fasta"`)

- Parsed with `moonwater_seqio::FastaReader::with_limits`.
- For each 1-based record index `i = 1, 2, ...` (checked against `max_records`):
  - Header: `seq_{i:06}` (6-digit zero-padded, expanding naturally beyond
    `999999`), plus `/1` or `/2` when `preserveMateSuffix == true` and a mate
    suffix is detected. All original header bytes and descriptions are dropped.
  - Sequence: scrambled byte-by-byte via §5.1 using the stream `SplitMix64`.
  - Emitted via `moonwater_seqio::FastaWriter` with `LineWidth::Unwrapped`
    (`>{header}\n{seq}\n`, or `>{header}\n` when `seq` is empty).

### 5.4 FASTQ (`format: "fastq"`)

- Parsed with `moonwater_seqio::FastqReader::with_limits`.
- For each 1-based record index `i = 1, 2, ...` (checked against `max_records`):
  - Header: `read_{i:06}`, plus `/1` or `/2` when `preserveMateSuffix == true`
    and a mate suffix is detected. All original header bytes and descriptions
    are dropped.
  - Sequence: scrambled byte-by-byte via §5.1 using the stream `SplitMix64`.
  - Separator line: bare `+`.
  - Quality line (exact same length as sequence):
    - `qualities == "keep"`: original quality bytes emitted verbatim (0 PRNG
      draws).
    - `qualities == "scramble"`: for each quality byte, emit
      `33 + (rng.next_u64() mod 41)` (printable Phred+33 ASCII `33..=73`,
      `'!'..='I'`, Q0..=Q40).
  - Emitted via `moonwater_seqio::FastqWriter` (`@{header}\n{seq}\n+\n{qual}\n`).

### 5.5 BED (`format: "bed"`)

- Parsed with `moonwater_bedio::BedReader::with_limits`, which validates strict
  0-based half-open `[start, end)` BED3+ intervals, rejects compressed input,
  and automatically strips blank lines, `#` comment lines, and UCSC
  `track`/`browser` header lines.
- For each validated record:
  - `chrom`: kept verbatim when `chromPolicy == "keep"`; mapped to `contig_1`,
    `contig_2`, ... in order of first appearance when
    `chromPolicy == "pseudonymize"`.
  - `start`, `end`: unchanged when `coordinateShift == "none"`; each shifted by
    `+ contig_offset(seed, original_chrom)` with checked `u64` addition when
    `coordinateShift == "random_offset"` (overflow → `Error::CoordinateOverflow`,
    exit code `4`).
  - Columns 4+ (such as `name`, which frequently carries gene or patient tags)
    are stripped; canonical BED3 (`{chrom}\t{start}\t{end}\n`) is emitted via
    `moonwater_bedio::write_bed3`.

### 5.6 VCF 4.x (`format: "vcf"`)

- Parsed with `moonwater_vcfio::VcfReader::with_limits`, enforcing strict VCF
  4.x headers and exact column counts across all rows.

#### Header redaction
1. Always emit `##fileformat=VCFv4.2\n`.
2. Iterate original `##...` meta-information lines in order (stripping all
   free-text, command, path, reference, date, sample, and pedigree meta-lines):
   - **`##contig=<...>`**: parse `ID` (and optional unsigned integer `length`)
     from top-level comma-separated `KEY=VALUE` entries inside `<...>`. If `ID`
     is a non-empty valid ASCII token (printable non-whitespace ASCII
     `0x21..=0x7E` without `,`, `>`, `=`), map `ID` through the shared contig
     mapper (`keep` or `pseudonymize`), and if `length` is present, add
     `contig_offset(seed, original_id)` when `coordinateShift == "random_offset"`
     (checked `u64` overflow → exit code `4`). Emit
     `##contig=<ID={mapped},length={len}>\n` or `##contig=<ID={mapped}>\n`.
   - **`##FILTER=<...>`**: if a valid ASCII `ID` is present (deduplicated),
     emit `##FILTER=<ID={id},Description="Redacted filter">\n`.
   - **`##INFO=<...>`**: ONLY when `infoPolicy == "preserve_shape"`: if a valid
     ASCII `ID` is present (deduplicated), extract `Number` (default `"."`) and
     `Type` (`Integer`, `Float`, `Flag`, `Character`, `String`; default
     `"String"`), record `ID -> Type` for record redaction, and emit
     `##INFO=<ID={id},Number={number},Type={type},Description="Redacted info">\n`.
     When `infoPolicy == "clear"`, strip all `##INFO` meta-lines.
3. If `header.column_count >= 9`, emit
   `##FORMAT=<ID=GT,Number=1,Type=String,Description="Genotype">\n`.
4. Emit `#CHROM` header:
   - 8 columns: `#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n`.
   - `>= 9` columns: append `\tFORMAT` followed by `\tSAMPLE_001`, `\tSAMPLE_002`,
     ... for `1..=header.sample_count` (3-digit zero-padded, expanding
     naturally beyond `999`), terminated by `\n`.

#### Data record redaction (1-based record index `i = 1, 2, ...`)
1. **`CHROM`**: mapped via the shared contig mapper (`keep` or `pseudonymize`).
2. **`POS`**: unchanged if `coordinateShift == "none"`; otherwise
   `pos.checked_add(contig_offset(seed, original_chrom))` (overflow → exit code
   `4`).
3. **`ID`**: `.` if original `ID == "."`, otherwise `var_{i:06}` (6-digit
   zero-padded, expanding naturally beyond `999999`).
4. **`REF`**: scrambled byte-by-byte via §5.1 using the stream `SplitMix64` →
   `new_ref`.
5. **`ALT`**: if original `ALT == "."`, emit `.`; otherwise transform each
   comma-separated allele `alt` in order:
   - `.` or `*` → preserved verbatim (0 PRNG draws).
   - Symbolic `<...>` (`alt.starts_with('<') && alt.ends_with('>')`): preserve
     verbatim if in the standard VCF 4.x set
     `{"<DEL>", "<INS>", "<DUP>", "<INV>", "<CNV>", "<BND>", "<NON_REF>", "<*>"}`;
     otherwise emit `<SYM>` (0 PRNG draws; prevents custom symbolic allele
     leakage).
   - Breakend (`alt` contains `[` or `]`): if `alt` has exactly two occurrences
     of the same bracket delimiter `d` (`[` or `]`) enclosing
     `mate_chrom:mate_pos` (split at the last `:`) with non-empty `mate_chrom`
     and positive `u64` `mate_pos`:
     - Scramble nucleotide prefix before the first `d` via §5.1.
     - Map `mate_chrom` through the shared contig mapper and shift `mate_pos`
       by `contig_offset(seed, mate_chrom)` when `coordinateShift == "random_offset"`
       (checked `u64` overflow → exit code `4`).
     - Scramble nucleotide suffix after the second `d` via §5.1.
     - Emit `{prefix}{d}{mapped_chrom}:{shifted_pos}{d}{suffix}`.
     - Otherwise (malformed bracketed token), emit `<BND>` (0 PRNG draws).
   - Standard nucleotide allele: scramble byte-by-byte via §5.1 → `new_alt`.
     **Collision avoidance:** if `new_alt.len() == new_ref.len()` and
     `new_alt.eq_ignore_ascii_case(&new_ref)`, find the last byte in `new_alt`
     among `A,C,G,T,U,a,c,g,t,u` and cycle it deterministically by one step
     (`A→C→G→T→A`, `a→c→g→t→a`, `U→A`, `u→a`; 0 extra PRNG draws) so SNPs stay
     SNPs and MNPs stay MNPs.
6. **`QUAL`**: preserved verbatim.
7. **`FILTER`**: preserved verbatim.
8. **`INFO`**:
   - When `infoPolicy == "clear"`: emit `.`.
   - When `infoPolicy == "preserve_shape"`: if original `INFO == "."`, emit `.`;
     otherwise split on `;` (skipping empty segments):
     - Flag entry (no `=`): emit key name verbatim if valid ASCII key token
       (`0x21..=0x7E` excluding `;`, `=`, `,`), else `"KEY"`.
     - Key-value entry (`K=V`, split at first `=`): sanitize key name as above;
       split `V` on `,` to preserve vector arity; for each sub-value `sub`:
       - `"."` → `"."`
       - Declared `##INFO` `Type=Integer` → `"1"`
       - Declared `##INFO` `Type=Float` → `"1.0"`
       - Declared `##INFO` `Type=Character` → `"X"`
       - Declared `##INFO` `Type=String` or `Type=Flag` → `"redacted"`
       - Undeclared key: `"1"` if `sub` is a signed/unsigned ASCII integer,
         `"1.0"` if `sub` is a finite ASCII decimal/scientific float, else
         `"redacted"`.
     - Emit `{K}={joined_placeholders}`. If no segments remain, emit `.`.
9. **`FORMAT` and sample columns** (when `header.column_count >= 9`):
   - Emit `FORMAT` as `GT`.
   - Locate `GT` index among `:`-separated tokens of the original `FORMAT`
     column. For each sample column, extract that `:`-separated subfield (or
     `"."` if absent/empty).
   - Let `num_alleles = 1 + alt_count` (`alt_count = 0` when `ALT == "."`, else
     count of comma-separated `ALT` alleles).
   - Split the `GT` token on `/` and `|` while preserving exact separator
     characters:
     - `"."` → `"."` (0 PRNG draws)
     - Any non-`.` allele token → draw `rng.next_u64() mod num_alleles` and
       emit its base-10 integer string.
   - Re-join with original `/` and `|` separators.

## 6. Exit Codes and PHI-Safe Diagnostics

| Exit / ABI Status | Meaning |
| --- | --- |
| `0` (`STATUS_OK`) | Success; canonical redacted stream written to stdout / output buffer. |
| `1` | Host I/O error (native CLI only). |
| `2` (`STATUS_INPUT`) | Invalid input syntax or compressed input signature rejected by `seqio`/`bedio`/`vcfio`. |
| `3` (`STATUS_CONFIG`) | Invalid or incomplete scientific configuration JSON / CLI arguments. |
| `4` (`STATUS_LIMIT`) | Execution limit exceeded (`max_record_bytes`, `max_line_bytes`, `max_records`) or `u64` coordinate-shift overflow. |

**PHI-safe diagnostics (ADR-0010):** Error messages emitted by `moonwater.redact`
never echo raw sequence bytes, quality strings, read headers, contig names,
variant IDs, `INFO` values, or sample payloads—only structural kinds, line
numbers, record indices, and numeric limits.

## 7. Validation Plan

- **Independent Python reference oracle:** `validation/redact/verify_reference.py`
  implements the exact bit-for-bit `SplitMix64`, `contig_offset`, and all four
  formats independently in pure Python stdlib and cross-checks Rust outputs
  byte-for-byte across all catalog fixtures and randomized stress inputs.
- **Downstream composability checks:** Verified end-to-end that redacted paired
  FASTQ passes `moonwater.fastq-pair-check`, redacted BED preserves interval
  counts/lengths under `moonwater.bed-stats`, redacted VCF preserves site and
  variant-class counts under `moonwater.vcf-stats`, and co-redacted BED+VCF
  preserve exact overlap counts under `moonwater.vcf-bed-intersect`.
- **Zero-PHI-sentinel checks:** Automated tests inject recognizable sentinel
  strings across every header, description, comment, contig, sample name, rsID,
  INFO value, and symbolic allele and verify zero occurrences in redacted
  outputs.
- **Chunking & target invariance:** Verified identical output across 1-byte
  buffered reads, native CLI, `wasm32-wasip1`, and browser Chrome WASM
  (`web/e2e/redact.spec.ts`).

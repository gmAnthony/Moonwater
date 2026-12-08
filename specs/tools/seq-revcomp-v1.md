# Tool Contract: `moonwater.seq-revcomp` v0.1.0

- **Tool ID:** `moonwater.seq-revcomp`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-08, Anthony Miller)
- **Kind:** `transform`
- **Domain:** `sequence`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-seqio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in the scientific core crate (`crates/seq-revcomp`)

## 1. Purpose

Stream-compute the exact DNA or RNA reverse-complement of plain-text FASTA or
FASTQ records using full IUPAC ambiguity tables, preserving record order,
verbatim headers, and sequence case, and reversing FASTQ quality strings in
lockstep with their sequences.

### When to use
- Reverse-complementing DNA or RNA contigs, primers, or reads in FASTA/FASTQ
  with explicit alphabet selection (`dna` vs `rna`) and explicit handling of
  non-IUPAC bytes (`reject` vs `keep`).
- Composing streaming pipelines with `moonwater.seq-filter` and
  `moonwater.seq-stats` in $O(1)$ record memory.

### When not to use
- Compressed inputs (`.gz`, `.bz2`, `.xz`, `.zst`) directly: inspect with
  `moonwater.seq-detect` and decompress at the caller/pipeline boundary first.
- Protein/amino-acid sequences (reverse-complement is biologically undefined
  for peptides).
- Mixed DNA+RNA sequences where both `T` and `U` appear in the same stream
  unless `unknownBytePolicy: "keep"` is intentionally chosen and documented.

## 2. Inputs and Outputs

### Input port
- **`sequences`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq`

### Output port
- **`revcomp`**: `bytes` v1
  - Semantic contract: `semantic.sequence.plain-text-fasta-or-fastq`
  - Exact canonical plain-text FASTA (using `\n` line endings and `lineWidth`)
    or four-line FASTQ (using `\n` line endings and bare `+`), preserving
    original record order, verbatim headers, and sequence case, with each
    sequence reverse-complemented and each FASTQ quality string reversed
    byte-for-byte.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`Config`)
| Field | Type | Bounds / Values | Default | Meaning |
| --- | --- | --- | --- | --- |
| `format` | `enum` | `"fasta"`, `"fastq"` | `"fasta"` | Explicit input and output format (never auto-guessed). |
| `alphabet` | `enum` | `"dna"`, `"rna"` | `"dna"` | Explicit IUPAC complement alphabet (`A <-> T` for `"dna"`, `A <-> U` for `"rna"`). |
| `unknownBytePolicy` | `enum` | `"reject"`, `"keep"` | `"reject"` | Policy for printable ASCII sequence bytes outside the selected IUPAC alphabet (e.g., `U` in DNA, `T` in RNA, gaps `-`, `.`, `*`). `"reject"` fails with exit code `2`; `"keep"` reverses the byte unchanged. |
| `lineWidth` | `integer` | `0..=1_000_000` | `0` | FASTA sequence wrap width: `0` means unwrapped single-line FASTA; `n > 0` wraps at `n` bases. Must be `0` when `format == "fastq"`. |

Validation rules:
- `format == "fastq"` with `lineWidth > 0` is rejected as `InvalidConfig`
  (prevents silently ignored wrapping parameters).
- Missing required fields, unknown keys, duplicate keys, nested objects/arrays,
  or trailing bytes are rejected as `InvalidConfig` (exit code `3`).

### Execution settings (`Limits` — never change scientific results)
- `max_record_bytes: usize` — forwarded to `moonwater-seqio::ReaderLimits`
  (default `1 GiB` native; `5 MiB` in browser WASM).

## 4. Exact IUPAC Complement Tables and Streaming Semantics

ASCII case is preserved for every IUPAC base (`A` ↔ `T` / `a` ↔ `t`, etc.).

### DNA (`alphabet: "dna"`)
| Input | Complement | Meaning |
| --- | --- | --- |
| `A` / `a` | `T` / `t` | Adenine ↔ Thymine |
| `T` / `t` | `A` / `a` | Thymine ↔ Adenine |
| `C` / `c` | `G` / `g` | Cytosine ↔ Guanine |
| `G` / `g` | `C` / `c` | Guanine ↔ Cytosine |
| `R` / `r` | `Y` / `y` | Purine (A,G) ↔ Pyrimidine (C,T) |
| `Y` / `y` | `R` / `r` | Pyrimidine (C,T) ↔ Purine (A,G) |
| `S` / `s` | `S` / `s` | Strong (G,C) ↔ Strong (G,C) |
| `W` / `w` | `W` / `w` | Weak (A,T) ↔ Weak (A,T) |
| `K` / `k` | `M` / `m` | Keto (G,T) ↔ Amino (A,C) |
| `M` / `m` | `K` / `k` | Amino (A,C) ↔ Keto (G,T) |
| `B` / `b` | `V` / `v` | Not A (C,G,T) ↔ Not T (A,C,G) |
| `V` / `v` | `B` / `b` | Not T (A,C,G) ↔ Not A (C,G,T) |
| `D` / `d` | `H` / `h` | Not C (A,G,T) ↔ Not G (A,C,T) |
| `H` / `h` | `D` / `d` | Not G (A,C,T) ↔ Not C (A,G,T) |
| `N` / `n` | `N` / `n` | Any base ↔ Any base |

### RNA (`alphabet: "rna"`)
Identical to the DNA table above, replacing `T`/`t` with `U`/`u` (`A` ↔ `U`,
`a` ↔ `u`). `T`/`t` is outside the RNA IUPAC alphabet and follows
`unknownBytePolicy`; symmetrically, `U`/`u` is outside the DNA IUPAC alphabet
and follows `unknownBytePolicy`.

### Record transformation
For each record read in input order:
1. Scan `record.seq` from index `0` to `len - 1`:
   - If the byte is in the selected IUPAC table, replace it with its complement.
   - Otherwise, if `unknownBytePolicy == "keep"`, leave the byte unchanged; if
     `unknownBytePolicy == "reject"`, abort with `InvalidAlphabetByte` (reporting
     the 0-based `record` index, 0-based byte `position`, offending byte, and
     selected `alphabet`).
2. Reverse `record.seq` in place.
3. For FASTQ records, reverse `record.qual` in place byte-for-byte (preserving
   every raw quality character without Phred decoding or offset assumptions).
4. Write the transformed record immediately through `FastaWriter` or
   `FastqWriter`.
5. Empty input produces `0` output bytes; empty sequences produce empty
   sequences (and empty FASTQ quality lines).

### Complexity and invariance
- **Time complexity:** `O(B)` where `B` = total input bytes (single streaming
  pass with in-place complement and reversal).
- **Space (RAM) complexity:** `O(L_max)` where `L_max` = largest single record
  in bytes (`O(1)` records in memory using one reused record buffer bounded by
  `max_record_bytes`, independent of total input size). Analytical scaling
  contract; not a measured benchmark.
- **Invariance:** Exact byte-for-byte output across chunk sizes (including
  1-byte `BufReader`), native targets, `wasm32-wasip1`, and browser WASM.
- **Involution law:** For any valid input under the configured alphabet and
  policy, applying `moonwater.seq-revcomp` twice (with `lineWidth: 0`) produces
  canonical FASTA/FASTQ identical to the first-pass normalized records.
- **Comparison policy:** `policy.exact.raw-bytes`.

## 5. Reference Oracle and Validation Plan

1. Hand-derived exact DNA and RNA FASTA/FASTQ cases covering all 30 IUPAC
   symbols (15 uppercase + 15 lowercase), empty input, empty sequences,
   odd/even sequence lengths, FASTA line wrapping, CRLF normalization, FASTQ
   quality reversal, `@`-leading quality lines, `unknownBytePolicy: "reject"`
   vs `"keep"` (including `U` in DNA, `T` in RNA, and `-` gaps), and
   `InvalidConfig` cases (`lineWidth > 0` on FASTQ).
2. Randomized property/invariant tests: involution (`revcomp(revcomp(x)) == x`)
   over 150 randomized FASTA and FASTQ inputs, length and GC-count preservation,
   base-count swap (`A <-> T` for DNA, `A <-> U` for RNA, `C <-> G`), and 1-byte
   `BufReader` chunk invariance.
3. Independent Python reference verifier
   (`validation/seq-revcomp/verify_reference.py`) checking standalone
   `moonwater-seq-revcomp`, involution, and the composed 3-step recipe
   (`recipes/filter-revcomp-stats.json`).

# Tool Contract: `moonwater.bed-windows` v0.1.0

- **Tool ID:** `moonwater.bed-windows`
- **Version:** `0.1.0`
- **Status:** Approved (2026-12-11)
- **Kind:** `transform`
- **Domain:** `intervals`
- **Numerical profile:** `Exact` ([Constitution Article 5](../../CONSTITUTION.md#article-5-portability-and-numerical-guarantees))
- **Maturity:** `experimental`
- **Scientific validation:** `not-provided`
- **License:** `MIT OR Apache-2.0` ([ADR-0001](../../docs/decisions/0001-licensing-source-model-and-first-tool.md))
- **Shipped-core dependencies:** `moonwater-bedio` (internal workspace crate; 0 external dependencies)
- **Unsafe code:** `#![forbid(unsafe_code)]` in `crates/bed-windows` and `crates/bedio`
- **WebAssembly ABI:** `moonwater-abi-v1` (single input port `genome`, 0 host imports)

## 1. Purpose

`moonwater.bed-windows` partitions every chromosome in a plain-text reference
genome size table (UCSC `.chrom.sizes` or SAMtools `.fa.fai`) into exact,
deterministic, 0-based half-open `[start, end)` BED3 (or BED4 with
`emitName: true`) tiling, sliding, or gapped genomic windows.

### When to use
- Generating contiguous non-overlapping genome tiling windows (`stepSize == windowSize`)
  for binned coverage, depth, GC-content, variant-density, or CNV segmentation pipelines.
- Generating overlapping sliding windows (`stepSize < windowSize`) with exact
  terminal clamping (Approved Decision 1A: stops as soon as `end == L`, avoiding
  redundant proper-subset trailing suffix windows).
- Generating gapped windows (`stepSize > windowSize`) or filtering out short
  chromosome tail windows via `minWindowSize`.
- Emitting `bedtools makewindows -i srcwinnum`-compatible BED4 window names
  (`{chrom}_{idx}`, 1-based per contig) when `emitName: true`.
- Copying `crates/bed-windows/src/lib.rs` directly into a Rust codebase as a
  zero-external-dependency, `#![forbid(unsafe_code)]` microtool.

### When not to use
- On compressed inputs (`.gz`, BGZF, `.bz2`, `.xz`, `.zst`) directly without
  decompressing at the caller/pipeline boundary first (for example via
  `moonwater.gzip-decompress` or `--decompress gzip`). `moonwater-bedio`
  rejects compressed container magic bytes at offset 0 with exit code `2`.
- When partitioning arbitrary BED intervals (`bedtools makewindows -b`) rather
  than full chromosome spans from a genome table, or when requesting a fixed
  number of windows per contig (`-n`) or reversed numbering (`-reverse`).

## 2. Inputs and Outputs

### Input port
- **`genome`** (required): `bytes` v1
  - Semantic contract: `semantic.genomics.chrom-sizes` — plain-text
    tab-separated chromosome-size table compatible with BOTH UCSC
    `.chrom.sizes` (`<chrom>\t<size>`) and SAMtools `.fa.fai`
    (`<chrom>\t<size>\t<offset>\t<linebases>\t<linewidth>`), parsed strictly
    via `moonwater-bedio::Genome::from_reader`:
    - Compressed container signatures (`gzip`, `bzip2`, `zstd`, `xz`) at byte
      offset 0 are rejected (`compressed_input`, exit code `2`).
    - LF (`\n`) and CRLF (`\r\n`) line endings are accepted; blank lines and
      `#` comment lines are skipped deterministically.
    - Each non-empty data line must contain at least 2 tab-separated fields:
      column 1 is `chrom` (non-empty printable non-whitespace ASCII
      `0x21..=0x7E`), column 2 is `size` (unsigned base-10 `u64` integer
      with `size >= 1`); any extra columns beyond column 2 (such as `.fa.fai`
      columns 3–5) are allowed and ignored.
    - Duplicate chromosome names are rejected (`duplicate_chrom`, exit code `2`).
    - An empty genome file (0 contigs, or only comments/blank lines) is
      rejected (`empty_genome`, exit code `2`).

### Output port
- **`windows`** (required): `bytes` v1
  - Semantic contract: `semantic.intervals.plain-text-bed3` — plain-text
    headerless 0-based half-open BED3 (`chrom\tstart\tend\n`) when
    `emitName: false`, or BED4 (`chrom\tstart\tend\t{chrom}_{idx}\n`) when
    `emitName: true`, with LF (`\n`) line endings.
  - Emitted in exact `genome` contig insertion order and strictly ascending
    `start` coordinate within each contig.
  - Comparison policy: `policy.exact.raw-bytes`.
  - When every contig in `genome` has length `< minWindowSize`, output is 0
    bytes (exit code `0`).
  - Strictly **fail-closed**: the entire `genome` stream is validated and exact
    output byte count is verified against `max_output_bytes` before writing a
    single byte to output. Any error emits 0 output bytes.

## 3. Scientific Configuration vs. Execution Settings

### Scientific configuration (`schema.moonwater.bed-windows.v1`)

| Field | Type | Bounds / Values | Required in JSON | Default | Meaning |
| --- | --- | --- | --- | --- | --- |
| `windowSize` | `integer` | `1..=u64::MAX` (`1..=1000000000` in browser/JSON schema) | **Yes** | `50` (catalog UI default) | Target window width in base pairs (`>= 1`). |
| `stepSize` | `integer` | `1..=u64::MAX` (`1..=1000000000` in browser/JSON schema) | No | `windowSize` | Step size in base pairs (`>= 1`). `< windowSize` produces sliding overlapping windows; `== windowSize` produces contiguous non-overlapping tiling; `> windowSize` produces gapped windows. |
| `minWindowSize` | `integer` | `1..=windowSize` (`1..=1000000000` in browser/JSON schema) | No | `1` | Minimum emitted window length (`>= 1`). A candidate window `[start, end)` is emitted iff `end - start >= minWindowSize`. Must satisfy `minWindowSize <= windowSize`. |
| `emitName` | `boolean` | `false \| true` | No | `false` | When `false`, emit BED3 (`chrom\tstart\tend\n`). When `true`, emit BED4 (`chrom\tstart\tend\t{chrom}_{idx}\n`) where `idx` is 1-based per contig counting emitted windows. |

Validation rules (`parse_config` and `Config::validate`):
- Must be a valid UTF-8 JSON object.
- `windowSize` MUST be explicitly present and `>= 1`.
- If `stepSize` is omitted, it resolves to `windowSize`; if present, it must be
  an integer `>= 1`.
- If `minWindowSize` is omitted, it resolves to `1`; if present, it must be an
  integer `>= 1` and `<= windowSize`. If `minWindowSize > windowSize`, fail
  closed with `invalid_config` (exit code `3`).
- If `emitName` is omitted, it resolves to `false`; if present, it must be a
  JSON boolean (`true` or `false`).
- Unknown keys, duplicate keys, wrong JSON types, negative/zero/fractional
  numbers, leading zeros in JSON integers, `u64` overflow, non-object JSON,
  invalid UTF-8, or trailing bytes fail deterministically with
  `Error::InvalidConfig` (exit code `3`, WASM `STATUS_CONFIG = 3`).

### Execution settings (`Limits` — never change scientific results)
- `max_line_bytes: usize` — maximum single `genome` line length forwarded to
  `moonwater-bedio` (default `1 MiB` native and browser WASM).
- `max_records: usize` — maximum number of contigs permitted in `genome`
  (default `50_000_000` native; `500_000` browser WASM).
- `max_input_bytes: usize` — maximum total bytes read from `genome` (default
  `256 MiB` native; `64 MiB` browser WASM).
- `max_output_bytes: usize` — maximum total BED output bytes allowed (default
  `1 GiB` native; `64 MiB` browser WASM). Checked analytically (`O(G)` lower
  bound) and exactly before emitting any output byte so even adversarial inputs
  such as `chr1\t1000000000000000` with `windowSize: 1` fail immediately with
  `output_too_large` (exit code `4`) and 0 output bytes.

## 4. Exact Algorithm & Approved Decision 1A

Zero floating-point arithmetic is used anywhere. All coordinate arithmetic uses
saturating/checked 64-bit unsigned integers (`u64`) so arbitrarily large
`windowSize`, `stepSize`, or contig lengths (`up to u64::MAX`) never overflow
or panic.

### Approved Decision 1A (Sliding-window termination)

For each contig `(chrom, L)` in exact `genome` file insertion order:

```text
pos = 0
idx = 0
while pos < L:
    end = min(pos.saturating_add(windowSize), L)
    if (end - pos) >= minWindowSize:
        idx += 1
        if emitName:
            emit "{chrom}\t{pos}\t{end}\t{chrom}_{idx}\n"
        else:
            emit "{chrom}\t{pos}\t{end}\n"
    if end == L:
        break
    pos = match pos.checked_add(stepSize):
        Some(next) => next
        None       => break
```

### Exactness invariants
1. **Valid 0-based half-open coordinates:** Every emitted window `[start, end)`
   satisfies `0 <= start < end <= L`, `end - start <= windowSize`, and
   `end - start >= minWindowSize`.
2. **Contig order and monotonicity:** Contigs appear in exact `genome` file
   order; within each contig, `start` strictly increases by `stepSize` and
   `end` strictly increases (no duplicate windows and no proper-subset trailing
   suffix windows).
3. **Complete coverage when `stepSize <= windowSize` and `minWindowSize == 1`:**
   For every contig of length `L`, the union of emitted windows equals `[0, L)`.
4. **No redundant suffix windows (Decision 1A):** As soon as a window reaches
   `end == L`, iteration on that contig stops immediately. For example, for
   `L = 100, windowSize = 50, stepSize = 25, minWindowSize = 1`, the emitted
   windows are `[0, 50), [25, 75), [50, 100)` (3 windows), NOT `[75, 100)`.
5. **BED4 naming:** When `emitName: true`, the 4th column is `{chrom}_{idx}`
   where `idx` is 1-based per contig counting emitted windows (`chr1_1`,
   `chr1_2`, ...).

### Documented comparison with `bedtools makewindows` v2.31.1
- **`stepSize >= windowSize` and `minWindowSize == 1`** (contiguous tiling
  `s == w` and gapped windows `s > w`, both BED3 and `-i srcwinnum` BED4):
  **100% byte-for-byte identical** to `bedtools makewindows -g <genome> -w <w> [-s <s>] [-i srcwinnum]`.
- **`stepSize < windowSize`** (sliding overlapping windows):
  **Documented deliberate divergence (Approved Decision 1A).**
  `bedtools makewindows` v2.31.1 continues stepping `pos += stepSize` while
  `pos < L` even after a window has already reached `end == L`, emitting
  redundant proper-subset trailing suffix windows (e.g., for `L=100, w=50, s=25`,
  `bedtools` emits `[0,50), [25,75), [50,100), [75,100)`). Under Approved
  Decision 1A, `moonwater.bed-windows` stops immediately when `end == L`,
  emitting the exact prefix of `bedtools makewindows` per contig up to and
  including the first window with `end == L`.
- **`minWindowSize > 1`**: `bedtools makewindows` v2.31.1 has no equivalent
  minimum-window-length filter flag.

## 5. Complexity

- **Time:** `O(B_g + W)` where `B_g` is `genome` input bytes and `W` is the
  number of candidate windows evaluated (bounded by `max_output_bytes`;
  oversized outputs are rejected in `O(G)` time via exact analytical window
  counting before scanning).
- **Space (RAM):** `O(B_g)` (stores only the parsed `Genome` table of `G`
  contigs plus a fixed-size line formatting buffer; streams output directly
  after the exact `max_output_bytes` pre-check without buffering output in RAM).

## 6. Exit Codes and PHI-Safe Diagnostics

| Exit / ABI Status | Kind | Meaning |
| --- | --- | --- |
| `0` (`STATUS_OK`) | — | Success; canonical BED3 (or BED4) written to output (`windows`). |
| `1` | `io_error` | Underlying host I/O error reading `genome` or writing `windows`. |
| `2` (`STATUS_INPUT`) | `compressed_input`, `empty_genome`, `too_few_fields`, `invalid_chrom`, `invalid_chrom_size`, `duplicate_chrom` | Malformed, empty, duplicate-contig, zero-length, or compressed `genome` input. Always emits 0 output bytes. |
| `3` (`STATUS_CONFIG`) | `invalid_config`, `invalid_usage` | Missing required `windowSize`, `windowSize == 0`, `stepSize == 0`, `minWindowSize == 0`, `minWindowSize > windowSize`, invalid JSON/types/unknown/duplicate keys, or invalid CLI flags. Always emits 0 output bytes. |
| `4` (`STATUS_LIMIT`) | `input_too_large`, `output_too_large`, `line_too_long`, `too_many_records` | Execution limit exceeded (`max_input_bytes`, `max_output_bytes`, `max_line_bytes`, or `max_records`). Always emits 0 output bytes. |

## 7. Conformance & Reference Verification

- **Independent Python reference oracle (`validation/bed-windows/verify_reference.py`):**
  independently parses `.chrom.sizes` / `.fa.fai` and implements Approved
  Decision 1A in pure Python stdlib, cross-checking byte-for-byte identity
  across:
  1. Independent Python oracle
  2. Standalone `moonwater-bed-windows` native CLI
  3. Unified `moonwater run moonwater.bed-windows` and `moonwater bed-windows` CLI
  4. Compiled WebAssembly `moonwater_bed_windows_wasm.wasm` (`moonwater-abi-v1`, 0 host imports)
  5. Live `bedtools makewindows` (`bedtools v2.31.1`) when available on `PATH`
     (exact byte-for-byte match for `stepSize >= windowSize, minWindowSize == 1`,
     and exact documented Decision 1A prefix relation for `stepSize < windowSize`).
- **Unit & integration tests (`crates/bed-windows/tests/windows.rs`, `crates/cli/tests/bed_windows.rs`):**
  contiguous tiling, Decision 1A sliding termination, gapped windows,
  `minWindowSize` tail dropping & whole-contig dropping, `emitName` BED4,
  `u64::MAX` overflow safety, `.fa.fai` 5-column input, CRLF & `#` comment
  handling, 1-byte chunked reader invariance, fail-closed `max_input_bytes` /
  `max_output_bytes` limits (0 stdout bytes), ADR-0008 receipts + verification,
  ADR-0010 structured JSON stderr, `--decompress gzip`, `moonwater copy`, and
  `moonwater vendor`.
- Scientific validation state: `not-provided` (component conformance only).

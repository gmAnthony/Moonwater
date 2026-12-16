# Contract: `genomic-index-v1` (Pure-Rust `.fai`, `.bai`, `.tbi`, `.csi` Indexing & Random-Access Slicing)

- **Status:** Approved ([ADR-0017](../../docs/decisions/0017-v1-2-0-browser-edge-streaming-bam-transforms-and-indexing.md) Pillar 5)
- **Numerical profile:** Exact (integer coordinates, 64-bit packed virtual offsets, zero floating-point arithmetic)
- **Dependencies:**
  - `.fai` (`moonwater_seqio::fai`): `0` external dependencies, `#![forbid(unsafe_code)]`, portable across native, `wasm32-unknown-unknown`, and `wasm32-wasip1`.
  - `.bai` / `.tbi` / `.csi` (`moonwater_bamio::index`): reuses solely the ADR-0004/ADR-0012 pure-Rust `flate2` (`miniz_oxide` + `crc32fast`) boundary, `#![forbid(unsafe_code)]`, portable across native and WebAssembly.
  - `@moonwater/wasm` (`packages/moonwater-wasm/src/indexing.ts`): `0` runtime npm dependencies, using standard Web `Blob.slice()` and `DecompressionStream`/`CompressionStream('deflate-raw')`.

## 1. SAMtools `.fai` FASTA Index (`moonwater_seqio::fai`)

- **Table grammar:** 5 tab-separated columns per contig: `NAME\tLENGTH\tOFFSET\tLINEBASES\tLINEWIDTH`.
- **Fail-closed invariants:** Rejects compressed magic bytes, empty `.fai` tables, blank lines, duplicate contig names, non-printable ASCII contig names, `LINEBASES == 0` on non-empty contigs, `LINEWIDTH < LINEBASES`, and `LINEWIDTH - LINEBASES > 2`.
- **Exact byte-range math for 0-based half-open `[start, end)` (`start < end <= LENGTH`):**
  - `start_byte = OFFSET + (start / LINEBASES) * LINEWIDTH + (start % LINEBASES)`
  - `last_byte  = OFFSET + ((end - 1) / LINEBASES) * LINEWIDTH + ((end - 1) % LINEBASES)`
  - `byte_len   = last_byte - start_byte + 1`
- **Stale-index detection:** `FaiEntry::decode_raw_slice` validates every decoded base byte (`0x21..=0x7E`, rejecting `>` header markers) and every inter-line newline byte (`\r`/`\n` at exact `LINEWIDTH` boundaries).
- **GRCh38-safe execution setting (`--reference-fai`):** Accepted by `moonwater.vcf-normalize` (`O(window)` ~64 KiB cache) and `moonwater.bed-nuc` (`O(1)` 256 KiB chunked scan). Strictly an execution setting (Constitution Articles 4 & 5): produces 100% bit-for-bit identical scientific output and ADR-0008 receipts to non-indexed execution.

## 2. SAMv1 §5.2 `.bai`, Tabix `.tbi`, and CSIv1 `.csi` Binary Indices (`moonwater_bamio::index`)

- **Magic-byte auto-detection (no filename-extension guessing):**
  - Uncompressed `BAI\x01` → SAMv1 §5.2 BAM index (`min_shift = 14`, `depth = 5`, 16 KiB `ioffset` linear index, pseudo-bin `37450`).
  - BGZF-compressed `TBI\x01` → Tabix index (`min_shift = 14`, `depth = 5`, Tabix column/format header + NUL-terminated contig names + `ioffset`).
  - BGZF-compressed `CSI\x01` → CSIv1 index (arbitrary valid `min_shift` / `depth` with `min_shift + depth * 3 <= 62`, per-bin `loffset`, optional Tabix-in-CSI `aux` metadata, metadata pseudo-bin `((1 << (3 * depth + 3)) - 1) / 7 + 1`).
- **Virtual offsets (SAMv1 §4.1.1):** 64-bit unsigned integer `coffset << 16 | uoffset` where `coffset` is the 48-bit compressed BGZF block file offset and `uoffset` is the 16-bit in-block uncompressed offset.
- **Exact `reg2bins` + lower-bound pruning + chunk coalescing:** Candidate bins from generalized CSIv1 §3 `reg2bins(beg, end, min_shift, depth)` are pruned against `ioffset` (`.bai`/`.tbi`) or ancestor `loffset` (`.csi`) and coalesced (`next.start <= cur.end`) so every record is visited at most once in original file order.
- **Region slicing parity (`moonwater slice` & `@moonwater/wasm`):**
  - **BAM (`.bai` / BAM `.csi`):** Reads only header at offset 0 and indexed BGZF chunks; preserves matching raw BAM records losslessly (including SAMv1 §4.2.2 `CG:B,I` long CIGARs and placed-unmapped 1-bp span `[pos, pos + 1)`), emitting a valid deterministic BGZF BAM with trailing 28-byte `BGZF_EOF_BLOCK` (`samtools view -b` parity; `--threads N` deterministic parallel BGZF output).
  - **Tabix (`.tbi` / Tabix `.csi`):** Reads optional leading `skip` + `meta`-prefixed header lines (`--no-header` omits headers) and indexed BGZF chunks; evaluates exact VCF (`POS` + `REF.len()` / `INFO/END`), 0-based BED (`format & 0x10000`), and 1-based GFF/generic overlap (`tabix` / `tabix -h` parity).
- **Explicit non-claims:** Component conformance only (`scientificValidation: "not-provided"`).

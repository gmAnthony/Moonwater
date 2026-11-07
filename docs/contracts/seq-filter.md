# seq-filter 0.1.0 (draft contract)

Status: draft, not approved, not implemented.

## Purpose

Stream FASTA or FASTQ records from input to output, keeping only records that
pass every configured threshold. Use it to drop short, long, or low-quality
reads before alignment. It never modifies a kept record: no trimming, no
renaming, no case changes.

## Scientific parameters

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--min-len` | u64 | none | Keep records with length ≥ value |
| `--max-len` | u64 | none | Keep records with length ≤ value |
| `--min-mean-qual` | decimal, 0 to 93, at most 3 fractional digits | none | FASTQ only. Keep records whose mean quality is ≥ value |

With no thresholds set the tool is an identity filter (after normalization by
the shared writer) and says so on standard error. `--min-len` greater than
`--max-len` is a usage error. `--min-mean-qual` on FASTA input is a usage
error, not a silent no-op.

### Mean quality

**DECISION:** which mean. The proposal is the arithmetic mean of Phred scores,
`sum(q_i) / len`, with `q_i = byte - 33` (Phred+33 only). This is what
`seqkit seq -Q` uses. The alternative, mean error probability converted back
to Phred, is a different scientific behavior and would be a separate named
variant.

The comparison `sum(q_i) / len >= t` is evaluated exactly as
`sum(q_i) * 1000 >= t_milli * len` in u128, where `t_milli` is the threshold
parsed as an integer number of thousandths. No floating point is used.
seqkit computes the mean in float64, so records whose mean lies within
floating-point error of the threshold may differ. Any such cases found by the
goldens are recorded here with their scope.

A zero-length FASTQ record has no defined mean quality. **DECISION:** the
proposal is to drop it when `--min-mean-qual` is set, and to report the count
of such records on standard error.

Quality bytes outside `!` (33) to `~` (126) are a format error.

## Output

Records in input order, written with the shared Moonwater writers:

- FASTA: header verbatim, sequence on a single line (`LineWidth::Unwrapped`).
  `--wrap N` wraps at N bytes. This is output formatting, not a scientific
  parameter, and does not change which records are kept.
- FASTQ: four-line records, bare `+` separator line.

Standard error ends with one summary line: records read, kept, and dropped.

## Streaming and resources

Constant memory beyond one record, bounded by the shared parser's record size
limit. Output order equals input order. No buffering beyond the writer.

## Numerical profile

Exact. The kept set and the output bytes are identical across targets.

## Reference and authority

Reference: `seqkit seq -m <min> -M <max> -Q <q> -w 0` (version to be pinned,
**DECISION**). Goldens compare output bytes after the same line-wrapping. This
written contract is authoritative; seqkit's float threshold behavior near the
boundary is a documented potential divergence.

## Errors

| Code | When |
| --- | --- |
| `E_USAGE` | Unknown flag, bad value, `--min-len` > `--max-len`, quality flag on FASTA |
| `E_FORMAT_DETECT` | First byte is neither `>` nor `@` |
| `E_GZIP_UNSUPPORTED` | Input begins with gzip magic bytes |
| `E_PARSE` | Any shared-parser error, passed through with its location |
| `E_QUAL_RANGE` | A quality byte outside 33 to 126 |
| `E_IO` | Read or write failure |

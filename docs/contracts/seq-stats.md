# seq-stats 0.1.0 (draft contract)

Status: draft, not approved. Implemented in `tools/seq-stats`; no golden yet.

## Purpose

Summarize one FASTA or FASTQ stream: how many records, how many bases, and the
length distribution. Use it to sanity-check a file between pipeline steps. Do
not use it for quality reports; it computes no quality statistics in 0.1.

## Inputs

- One FASTA or FASTQ stream (see [shared conventions](README.md)).
- `--format auto|fasta|fastq` (default `auto`).

## Output

Tab-separated, one header line and one data line, LF line endings, columns in
this fixed order:

| Column | Type | Meaning |
| --- | --- | --- |
| `format` | `FASTA`, `FASTQ`, or `-` | Detected or declared format; `-` when `auto` saw empty input |
| `num_seqs` | u64 | Number of records |
| `sum_len` | u64 | Total sequence bytes across records |
| `min_len` | u64 | Shortest record length; `0` if no records |
| `max_len` | u64 | Longest record length; `0` if no records |
| `n50` | u64 | See definition below; `0` if `sum_len` is 0 |
| `gc` | u64 | Count of `G`, `C`, `g`, `c`, `S`, `s` bytes |
| `n` | u64 | Count of `N` and `n` bytes |

Sequence length is the number of sequence bytes after the shared parser
removes line breaks. No alphabet validation beyond the shared parser's
contract is performed; IUPAC codes other than `S` and `N` are counted in
`sum_len` only.

**DECISION:** whether `S` (G or C) counts toward `gc`. seqkit counts it in
`GC(%)`; the proposal follows seqkit.

### N50 definition

Sort record lengths in descending order. Accumulate lengths. `n50` is the
length of the first record at which the running total times 2 is greater than
or equal to `sum_len`. All arithmetic is in u128 to rule out overflow.

## Streaming and resources

Single pass over input. Memory grows with the number of records (one u64 per
record, for N50). Per-record memory is bounded by the shared parser's maximum
record size. Overflow of any u64 counter is a structured error, not a wrap.

## Numerical profile

Exact. Output bytes are identical across targets for the same input.

## Reference and authority

Reference: `seqkit stats -T -a` (version to be pinned, **DECISION**). The
golden compares `num_seqs`, `sum_len`, `min_len`, `max_len`, and `N50`.
seqkit's `sum_gap` counts gap characters rather than `N`, so our `n` column is
checked by hand-derived examples only. `gc` is checked against seqkit's
`GC(%)` only as a consistency check (`gc / sum_len * 100` rounded as seqkit
rounds), not as a golden. `avg_len`, quartiles, `Q20(%)`, and `Q30(%)` are
floating point and out of scope for 0.1.

This written contract is authoritative. Where seqkit differs, the divergence
is recorded here with its measured scope.

Known differences to verify against the pinned seqkit:

- seqkit's empty-input output (`0` vs blank fields).
- seqkit's N50 definition on ties and on even totals.

## Errors

| Code | When |
| --- | --- |
| `E_USAGE` | Unknown flag, bad `--format` value |
| `E_FORMAT_DETECT` | First byte is neither `>` nor `@` |
| `E_COMPRESSED_INPUT` | Input begins with a gzip, bzip2, xz, or zstd signature |
| `E_PARSE` | Any shared-parser error, passed through with its location |
| `E_OVERFLOW` | A counter would exceed u64 |
| `E_ALLOC` | Memory for the length list cannot be reserved |
| `E_IO` | Read or write failure |

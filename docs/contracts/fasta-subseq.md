# fasta-subseq 0.1.0 (draft contract)

Status: draft, not approved. Implemented in `tools/fasta-subseq`; no golden yet.

## Purpose

Extract named regions from a FASTA stream, for example a gene or amplicon
from a reference. It reads the input once, without an index. It does not
reverse-complement, translate, or handle strand in 0.1.

## Inputs

- One FASTA stream: `-i/--input <file>`, or standard input when absent or `-`.
- Regions as positional arguments, `--regions <file>` (one region per line;
  surrounding whitespace ignored, blank lines skipped), or both. Arguments
  come first, then the files, in order.

### Region syntax

`name`, or `name:start-end`, with `start` and `end` as 1-based, closed
(inclusive) coordinates, matching `samtools faidx`. Commas inside numbers are
not accepted. `name` matches the record id: header bytes up to the first
whitespace, as defined by the shared crate's `id()`.

**DECISION:** a name that itself contains `:`. The proposal, as implemented:
if the text after the last `:` is not range-shaped (digits, `-`, `,`), the
whole string is a name. If it is a valid `start-end`, both readings are kept
and an exact whole-record id match wins at the end of input; otherwise the
range applies. A range-shaped but malformed suffix (`a:5`, `a:5-`, `a:1,000-2`)
is `E_REGION_SYNTAX`. `{name}` and `{name}:start-end` remove the ambiguity, as
in samtools. samtools' open-ended forms (`name:5`, `name:5-`) and thousands
separators are not supported in 0.1.

## Output

One FASTA record per requested region, in request order. Header is
`>name:start-end` for a ranged request and `>name` for a whole-record request.
Sequence is wrapped at 60 bytes by default, matching samtools; `--wrap N` or
`--wrap 0` (unwrapped) changes formatting only.

### Edge cases

| Case | Behavior |
| --- | --- |
| `end` > record length | **DECISION.** Proposal: clip to record length, emit header with the requested coordinates as samtools does, and warn on standard error |
| `start` > record length | **DECISION.** Proposal: error `E_REGION_RANGE` (samtools emits an empty record) |
| `start` = 0, or `start` > `end` | `E_REGION_SYNTAX` |
| Name not found | `E_REGION_NOT_FOUND`, reported after the input ends, listing missing names |
| Duplicate record id in input | `E_DUPLICATE_ID` (ambiguous extraction) |
| Same region requested twice | Emitted twice, in request order |

## Streaming and resources

Single pass. Because output follows request order and input order may differ,
extracted subsequences are held until the input ends, and nothing is written
before then, so an error never leaves partial output. Memory is bounded
by the sum of requested region lengths plus one input record. For whole-record
requests that is the full record. A `--max-buffer` execution setting (bytes,
default 1 GiB) rejects requests that would exceed it with `E_BUFFER_LIMIT`
rather than degrading. Record ids are tracked to detect duplicates, so memory
also grows with the number of input records.

## Numerical profile

Exact.

## Reference and authority

Reference: `samtools faidx <fasta> <regions...>` (version to be pinned,
**DECISION**). Goldens compare output bytes at 60-byte wrapping. This written
contract is authoritative; the out-of-range differences listed above are
deliberate and documented.

## Errors

| Code | When |
| --- | --- |
| `E_USAGE` | Unknown flag, no regions |
| `E_REGION_SYNTAX` | Malformed region string |
| `E_REGION_RANGE` | Start past the end of the record |
| `E_REGION_NOT_FOUND` | A requested name never appears |
| `E_DUPLICATE_ID` | Two input records share an id |
| `E_BUFFER_LIMIT` | Held output would exceed `--max-buffer` |
| `E_COMPRESSED_INPUT` | Input begins with a gzip, bzip2, xz, or zstd signature |
| `E_PARSE` | Any shared-parser error, passed through with its location |
| `E_IO` | Read or write failure |

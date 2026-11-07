# Moonwater command-line microtools

Draft tools. Each follows a written contract in `docs/contracts/` that has not
been approved yet. None is released, and none has a reference golden yet.

| Tool | Does | Contract |
| --- | --- | --- |
| `seq-stats` | Summarize a FASTA or FASTQ stream as one TSV row | [seq-stats.md](../docs/contracts/seq-stats.md) |
| `seq-filter` | Keep records by length and mean quality | [seq-filter.md](../docs/contracts/seq-filter.md) |
| `fasta-subseq` | Extract named regions from FASTA in one pass | [fasta-subseq.md](../docs/contracts/fasta-subseq.md) |

All three read plain text from standard input (or a file), write results to
standard output, and send diagnostics to standard error. They use only the
in-repo crates `moonwater-seqio` and `moonwater-cli-support`.

```bash
cargo build --release -p seq-stats -p seq-filter -p fasta-subseq
zcat reads.fastq.gz | target/release/seq-filter --min-len 50 --min-mean-qual 20 \
  | target/release/seq-stats
target/release/fasta-subseq -i ref.fa chr1:1001-2000 'chrM'
cargo test -p moonwater-cli-support -p seq-stats -p seq-filter -p fasta-subseq
```

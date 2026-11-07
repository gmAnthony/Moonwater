//! seq-stats: summarize one FASTA or FASTQ stream.
//!
//! Contract: `docs/contracts/seq-stats.md` (draft). Numerical profile: Exact.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};

use moonwater_cli_support::{
    no_value, open_input, print_version, select_format, Arg, Args, Code, Format, FormatChoice,
    ToolError,
};
use moonwater_seqio::{FastaReader, FastaRecord, FastqReader, FastqRecord};

pub const TOOL: &str = "seq-stats";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Version of the scientific behavior, independent of the package version.
pub const ALGORITHM: &str = "seq-stats/1";

/// The output header. Column order is part of the contract.
pub const HEADER: &str = "format\tnum_seqs\tsum_len\tmin_len\tmax_len\tn50\tgc\tn\n";

/// Running totals for one stream.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub num_seqs: u64,
    pub sum_len: u64,
    pub min_len: u64,
    pub max_len: u64,
    pub gc: u64,
    pub n: u64,
    lengths: Vec<u64>,
}

fn overflow(what: &str, record: u64) -> ToolError {
    ToolError::new(Code::Overflow, format!("{what} exceeds 2^64 - 1")).at_record(record)
}

impl Stats {
    /// Add one record's sequence.
    pub fn add(&mut self, seq: &[u8]) -> Result<(), ToolError> {
        let record = self.num_seqs.saturating_add(1);
        let len = u64::try_from(seq.len()).map_err(|_| overflow("record length", record))?;
        let mut gc = 0u64;
        let mut n = 0u64;
        for &b in seq {
            match b {
                b'G' | b'g' | b'C' | b'c' | b'S' | b's' => gc += 1,
                b'N' | b'n' => n += 1,
                _ => {}
            }
        }
        self.lengths.try_reserve(1).map_err(|_| {
            ToolError::new(Code::Alloc, "cannot allocate memory for record lengths")
                .at_record(record)
        })?;
        let num_seqs = self
            .num_seqs
            .checked_add(1)
            .ok_or_else(|| overflow("num_seqs", record))?;
        let sum_len = self
            .sum_len
            .checked_add(len)
            .ok_or_else(|| overflow("sum_len", record))?;
        let gc_total = self
            .gc
            .checked_add(gc)
            .ok_or_else(|| overflow("gc", record))?;
        let n_total = self.n.checked_add(n).ok_or_else(|| overflow("n", record))?;
        self.min_len = if self.num_seqs == 0 {
            len
        } else {
            self.min_len.min(len)
        };
        self.max_len = self.max_len.max(len);
        self.num_seqs = num_seqs;
        self.sum_len = sum_len;
        self.gc = gc_total;
        self.n = n_total;
        self.lengths.push(len);
        Ok(())
    }

    /// N50: sort lengths in descending order, accumulate, and return the
    /// first length at which twice the running total reaches `sum_len`.
    /// Zero when `sum_len` is zero.
    pub fn n50(&self) -> u64 {
        if self.sum_len == 0 {
            return 0;
        }
        let mut sorted = self.lengths.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        let target = u128::from(self.sum_len);
        let mut running: u128 = 0;
        for len in sorted {
            running += u128::from(len);
            if running * 2 >= target {
                return len;
            }
        }
        // Not reached: the running total ends at sum_len.
        0
    }

    /// The data line, without the header. `format` is `-` for empty input
    /// whose format was left to detection.
    pub fn row(&self, format: Option<Format>) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            format.map_or("-", Format::name),
            self.num_seqs,
            self.sum_len,
            self.min_len,
            self.max_len,
            self.n50(),
            self.gc,
            self.n
        )
    }
}

/// Summarize a stream whose format is already chosen.
pub fn summarize<R: BufRead>(format: Option<Format>, input: R) -> Result<Stats, ToolError> {
    let mut stats = Stats::default();
    match format {
        None => {}
        Some(Format::Fasta) => {
            let mut reader = FastaReader::new(input);
            let mut rec = FastaRecord::default();
            while reader.read_record(&mut rec)? {
                stats.add(&rec.seq)?;
            }
        }
        Some(Format::Fastq) => {
            let mut reader = FastqReader::new(input);
            let mut rec = FastqRecord::default();
            while reader.read_record(&mut rec)? {
                stats.add(&rec.seq)?;
            }
        }
    }
    Ok(stats)
}

/// Run on a stream and write the TSV result.
pub fn run<R: BufRead, W: Write>(
    choice: FormatChoice,
    input: R,
    mut out: W,
) -> Result<(), ToolError> {
    let (format, input) = select_format(choice, input)?;
    let stats = summarize(format, input)?;
    out.write_all(HEADER.as_bytes())?;
    out.write_all(stats.row(format).as_bytes())?;
    out.flush()?;
    Ok(())
}

const HELP: &str = "\
seq-stats: summarize a FASTA or FASTQ stream (draft contract, not validated)

Usage: seq-stats [--format auto|fasta|fastq] [FILE]

Reads FILE, or standard input when FILE is absent or '-'. Plain text only.
Writes one TSV header line and one data line:
  format num_seqs sum_len min_len max_len n50 gc n

Options:
  --format F     auto (default), fasta, or fastq
  -h, --help     show this help
  -V, --version  show tool and algorithm versions
";

pub fn main(mut args: Args) -> Result<(), ToolError> {
    let mut choice = FormatChoice::Auto;
    let mut path = None;
    while let Some(arg) = args.next_arg()? {
        match arg {
            Arg::Flag(f, v) if f == "format" => choice = FormatChoice::parse(&args.value(&f, v)?)?,
            Arg::Flag(f, v) if f == "h" || f == "help" => {
                no_value(&f, &v)?;
                io::stdout().lock().write_all(HELP.as_bytes())?;
                return Ok(());
            }
            Arg::Flag(f, v) if f == "V" || f == "version" => {
                no_value(&f, &v)?;
                return print_version(TOOL, VERSION, ALGORITHM);
            }
            Arg::Flag(f, _) => return Err(ToolError::usage(format!("unknown option '--{f}'"))),
            Arg::Positional(p) if path.is_none() => path = Some(p),
            Arg::Positional(_) => return Err(ToolError::usage("at most one input file")),
        }
    }
    let input = open_input(path.as_deref())?;
    run(choice, input, io::BufWriter::new(io::stdout().lock()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats_of(seqs: &[&[u8]]) -> Stats {
        let mut s = Stats::default();
        for seq in seqs {
            s.add(seq).unwrap();
        }
        s
    }

    #[test]
    fn hand_derived_n50() {
        // Lengths 2, 3, 4, 5, 6: total 20. Descending running totals 6, 11 -> 11*2 >= 20.
        let s = stats_of(&[b"AA", b"AAA", b"AAAA", b"AAAAA", b"AAAAAA"]);
        assert_eq!(s.n50(), 5);
        // Exactly half: lengths 5, 5 -> running 5, 5*2 >= 10.
        assert_eq!(stats_of(&[b"AAAAA", b"CCCCC"]).n50(), 5);
        // One record.
        assert_eq!(stats_of(&[b"ACG"]).n50(), 3);
        // Only empty records.
        assert_eq!(stats_of(&[b"", b""]).n50(), 0);
    }

    #[test]
    fn counts() {
        let s = stats_of(&[b"ACGTN", b"ggccss", b"nNxRY", b""]);
        assert_eq!(s.num_seqs, 4);
        assert_eq!(s.sum_len, 16);
        assert_eq!(s.min_len, 0);
        assert_eq!(s.max_len, 6);
        assert_eq!(s.gc, 2 + 6);
        assert_eq!(s.n, 1 + 2);
    }

    #[test]
    fn empty_stats() {
        let s = Stats::default();
        assert_eq!(s.row(None), "-\t0\t0\t0\t0\t0\t0\t0\n");
        assert_eq!(s.row(Some(Format::Fastq)), "FASTQ\t0\t0\t0\t0\t0\t0\t0\n");
    }

    #[test]
    fn n50_is_order_independent() {
        let a = stats_of(&[b"A", b"AAAAAAA", b"AAA", b"AA"]);
        let b = stats_of(&[b"AA", b"AAA", b"AAAAAAA", b"A"]);
        assert_eq!(a.n50(), b.n50());
        assert_eq!(a.n50(), 7);
    }

    #[test]
    fn run_fasta_and_fastq() {
        let mut out = Vec::new();
        run(
            FormatChoice::Auto,
            &b">a x\nACGT\nGG\n>b\n\n>c\nN\n"[..],
            &mut out,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{HEADER}FASTA\t3\t7\t0\t6\t6\t4\t1\n")
        );
        let mut out = Vec::new();
        run(
            FormatChoice::Auto,
            &b"@r1\nACG\n+\nIII\n@r2\nA\n+r2\nI\n"[..],
            &mut out,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{HEADER}FASTQ\t2\t4\t1\t3\t3\t2\t0\n")
        );
    }
}

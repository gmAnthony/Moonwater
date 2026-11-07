//! seq-filter: keep FASTA or FASTQ records by length and mean quality.
//!
//! Contract: `docs/contracts/seq-filter.md` (draft). Numerical profile: Exact.
//! The mean-quality comparison uses integer arithmetic only.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::num::NonZeroUsize;

use moonwater_cli_support::{
    no_value, note, open_input, parse_u64, print_version, select_format, Arg, Args, Format,
    FormatChoice, ToolError,
};
use moonwater_seqio::{
    FastaReader, FastaRecord, FastaWriter, FastqReader, FastqRecord, FastqWriter, LineWidth,
};

pub const TOOL: &str = "seq-filter";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Version of the scientific behavior, independent of the package version.
/// `phred33-arith-mean` names the mean-quality definition (pending approval).
pub const ALGORITHM: &str = "seq-filter/1 (mean quality: phred33-arith-mean)";

/// Highest Phred+33 score representable in printable ASCII (`~` is 126).
const MAX_QUAL_MILLI: u64 = 93_000;

/// Scientific parameters. `None` means the threshold is not applied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    pub min_len: Option<u64>,
    pub max_len: Option<u64>,
    /// Minimum mean Phred+33 quality, in thousandths.
    pub min_mean_qual_milli: Option<u64>,
}

/// Why a record was or was not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Keep,
    TooShort,
    TooLong,
    LowQuality,
    /// Zero-length record with a quality threshold set: no mean exists.
    NoQuality,
}

/// Parse a quality threshold: digits, optionally `.` and 1 to 3 more digits,
/// at most 93. Returns thousandths.
pub fn parse_quality_threshold(value: &str) -> Result<u64, ToolError> {
    let bad = || {
        ToolError::usage(format!(
            "--min-mean-qual must be a decimal from 0 to 93 with at most 3 \
             fractional digits, not '{value}'"
        ))
    };
    let (int, frac) = match value.split_once('.') {
        Some((i, f)) => (i, f),
        None => (value, ""),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if int.is_empty() || int.len() > 2 || !digits(int) || frac.len() > 3 || !digits(frac) {
        return Err(bad());
    }
    if value.contains('.') && frac.is_empty() {
        return Err(bad());
    }
    let int: u64 = int.parse().map_err(|_| bad())?;
    let mut milli = int * 1000;
    let mut scale = 100;
    for b in frac.bytes() {
        milli += u64::from(b - b'0') * scale;
        scale /= 10;
    }
    if milli > MAX_QUAL_MILLI {
        return Err(bad());
    }
    Ok(milli)
}

impl Filter {
    pub fn is_identity(&self) -> bool {
        *self == Filter::default()
    }

    fn check_len(&self, len: u64) -> Decision {
        if self.min_len.is_some_and(|m| len < m) {
            Decision::TooShort
        } else if self.max_len.is_some_and(|m| len > m) {
            Decision::TooLong
        } else {
            Decision::Keep
        }
    }

    pub fn fasta(&self, seq: &[u8]) -> Decision {
        self.check_len(seq.len() as u64)
    }

    /// `qual` holds raw Phred+33 bytes. The shared reader guarantees they are
    /// printable ASCII (33 to 126) and as long as the sequence.
    pub fn fastq(&self, seq: &[u8], qual: &[u8]) -> Decision {
        let by_len = self.check_len(seq.len() as u64);
        if by_len != Decision::Keep {
            return by_len;
        }
        let Some(t) = self.min_mean_qual_milli else {
            return Decision::Keep;
        };
        if qual.is_empty() {
            return Decision::NoQuality;
        }
        // mean = sum / len >= t / 1000  <=>  sum * 1000 >= t * len, exactly.
        let sum: u128 = qual.iter().map(|&b| u128::from(b.saturating_sub(33))).sum();
        if sum * 1000 >= u128::from(t) * qual.len() as u128 {
            Decision::Keep
        } else {
            Decision::LowQuality
        }
    }
}

/// Per-run counts, reported on standard error.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub read: u64,
    pub kept: u64,
    pub no_quality: u64,
}

impl Counts {
    fn record(&mut self, d: Decision) -> bool {
        self.read += 1;
        match d {
            Decision::Keep => {
                self.kept += 1;
                true
            }
            Decision::NoQuality => {
                self.no_quality += 1;
                false
            }
            _ => false,
        }
    }

    pub fn summary(&self) -> String {
        let mut s = format!(
            "read {}, kept {}, dropped {}",
            self.read,
            self.kept,
            self.read - self.kept
        );
        if self.no_quality > 0 {
            s.push_str(&format!(
                " ({} zero-length records had no mean quality)",
                self.no_quality
            ));
        }
        s
    }
}

/// Output formatting. Not a scientific parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    /// FASTA line width; `None` means unwrapped. Rejected for FASTQ.
    pub wrap: Option<NonZeroUsize>,
    pub wrap_given: bool,
}

pub fn run<R: BufRead, W: Write>(
    choice: FormatChoice,
    filter: Filter,
    output: Output,
    input: R,
    out: W,
) -> Result<Counts, ToolError> {
    let (format, input) = select_format(choice, input)?;
    let mut counts = Counts::default();
    match format {
        None => {}
        Some(Format::Fasta) => {
            if filter.min_mean_qual_milli.is_some() {
                return Err(ToolError::usage(
                    "--min-mean-qual needs FASTQ input; FASTA has no qualities",
                ));
            }
            let width = output.wrap.map_or(LineWidth::Unwrapped, LineWidth::Wrap);
            let mut reader = FastaReader::new(input);
            let mut writer = FastaWriter::new(out, width);
            let mut rec = FastaRecord::default();
            while reader.read_record(&mut rec)? {
                if counts.record(filter.fasta(&rec.seq)) {
                    writer.write(&rec)?;
                }
            }
            writer.flush()?;
        }
        Some(Format::Fastq) => {
            if output.wrap_given {
                return Err(ToolError::usage("--wrap applies to FASTA output only"));
            }
            let mut reader = FastqReader::new(input);
            let mut writer = FastqWriter::new(out);
            let mut rec = FastqRecord::default();
            while reader.read_record(&mut rec)? {
                if counts.record(filter.fastq(&rec.seq, &rec.qual)) {
                    writer.write(&rec)?;
                }
            }
            writer.flush()?;
        }
    }
    Ok(counts)
}

const HELP: &str = "\
seq-filter: keep FASTA or FASTQ records by length and mean quality
(draft contract, not validated)

Usage: seq-filter [OPTIONS] [FILE]

Reads FILE, or standard input when FILE is absent or '-'. Plain text only.
Writes kept records, unchanged and in input order, to standard output.

Scientific parameters (each is off unless given):
  --min-len N         keep records with length >= N
  --max-len N         keep records with length <= N
  --min-mean-qual Q   FASTQ only: keep records whose arithmetic mean Phred+33
                      quality is >= Q (0 to 93, up to 3 decimals); zero-length
                      records are dropped when this is set

Output and input:
  --wrap N            FASTA line width; 0 or absent means one line per sequence
  --format F          auto (default), fasta, or fastq
  -h, --help          show this help
  -V, --version       show tool and algorithm versions
";

pub fn main(mut args: Args) -> Result<(), ToolError> {
    let mut choice = FormatChoice::Auto;
    let mut filter = Filter::default();
    let mut output = Output {
        wrap: None,
        wrap_given: false,
    };
    let mut path = None;
    while let Some(arg) = args.next_arg()? {
        match arg {
            Arg::Flag(f, v) => match f.as_str() {
                "format" => choice = FormatChoice::parse(&args.value(&f, v)?)?,
                "min-len" => filter.min_len = Some(parse_u64(&f, &args.value(&f, v)?)?),
                "max-len" => filter.max_len = Some(parse_u64(&f, &args.value(&f, v)?)?),
                "min-mean-qual" => {
                    filter.min_mean_qual_milli = Some(parse_quality_threshold(&args.value(&f, v)?)?)
                }
                "wrap" => {
                    let n = parse_u64(&f, &args.value(&f, v)?)?;
                    let n = usize::try_from(n)
                        .map_err(|_| ToolError::usage("--wrap value is too large"))?;
                    output.wrap = NonZeroUsize::new(n);
                    output.wrap_given = true;
                }
                "h" | "help" => {
                    no_value(&f, &v)?;
                    io::stdout().lock().write_all(HELP.as_bytes())?;
                    return Ok(());
                }
                "V" | "version" => {
                    no_value(&f, &v)?;
                    return print_version(TOOL, VERSION, ALGORITHM);
                }
                _ => return Err(ToolError::usage(format!("unknown option '--{f}'"))),
            },
            Arg::Positional(p) if path.is_none() => path = Some(p),
            Arg::Positional(_) => return Err(ToolError::usage("at most one input file")),
        }
    }
    if let (Some(lo), Some(hi)) = (filter.min_len, filter.max_len) {
        if lo > hi {
            return Err(ToolError::usage(format!(
                "--min-len {lo} is greater than --max-len {hi}"
            )));
        }
    }
    if filter.is_identity() {
        note(TOOL, "no thresholds set; every record is kept");
    }
    let input = open_input(path.as_deref())?;
    let counts = run(
        choice,
        filter,
        output,
        input,
        io::BufWriter::new(io::stdout().lock()),
    )?;
    note(TOOL, counts.summary());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonwater_cli_support::Code;

    #[test]
    fn thresholds_parse_exactly() {
        assert_eq!(parse_quality_threshold("0").unwrap(), 0);
        assert_eq!(parse_quality_threshold("20").unwrap(), 20_000);
        assert_eq!(parse_quality_threshold("20.5").unwrap(), 20_500);
        assert_eq!(parse_quality_threshold("20.05").unwrap(), 20_050);
        assert_eq!(parse_quality_threshold("20.005").unwrap(), 20_005);
        assert_eq!(parse_quality_threshold("93").unwrap(), 93_000);
        for bad in [
            "", ".5", "5.", "93.001", "100", "-1", "1e1", "20.0005", " 2", "2,5",
        ] {
            assert!(parse_quality_threshold(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn length_bounds_are_inclusive() {
        let f = Filter {
            min_len: Some(2),
            max_len: Some(3),
            ..Filter::default()
        };
        assert_eq!(f.fasta(b"A"), Decision::TooShort);
        assert_eq!(f.fasta(b"AC"), Decision::Keep);
        assert_eq!(f.fasta(b"ACG"), Decision::Keep);
        assert_eq!(f.fasta(b"ACGT"), Decision::TooLong);
    }

    #[test]
    fn mean_quality_boundary_is_exact() {
        // 'I' = 40, '+' = 10. Mean of "I+" is 25 exactly.
        let at = |q: &str| Filter {
            min_mean_qual_milli: Some(parse_quality_threshold(q).unwrap()),
            ..Filter::default()
        };
        assert_eq!(at("25").fastq(b"AC", b"I+"), Decision::Keep);
        assert_eq!(at("25.001").fastq(b"AC", b"I+"), Decision::LowQuality);
        // Mean of "III+" (40,40,40,10) = 32.5.
        assert_eq!(at("32.5").fastq(b"ACGT", b"III+"), Decision::Keep);
        assert_eq!(at("32.501").fastq(b"ACGT", b"III+"), Decision::LowQuality);
        // Mean of 3 bytes "I++" = 60/3 = 20; 1/3-type means: "5++" = (20+10+10)/3 = 13.333...
        assert_eq!(at("13.333").fastq(b"ACG", b"5++"), Decision::Keep);
        assert_eq!(at("13.334").fastq(b"ACG", b"5++"), Decision::LowQuality);
        // Zero-length records have no mean.
        assert_eq!(at("0").fastq(b"", b""), Decision::NoQuality);
        // Without a quality threshold a zero-length record is kept.
        assert_eq!(Filter::default().fastq(b"", b""), Decision::Keep);
    }

    fn run_str(
        choice: FormatChoice,
        filter: Filter,
        wrap: Option<usize>,
        input: &str,
    ) -> Result<(String, Counts), ToolError> {
        let mut out = Vec::new();
        let output = Output {
            wrap: wrap.and_then(NonZeroUsize::new),
            wrap_given: wrap.is_some(),
        };
        let counts = run(choice, filter, output, input.as_bytes(), &mut out)?;
        Ok((String::from_utf8(out).unwrap(), counts))
    }

    #[test]
    fn fasta_records_pass_through_unwrapped() {
        let f = Filter {
            min_len: Some(3),
            ..Filter::default()
        };
        let (out, c) = run_str(FormatChoice::Auto, f, None, ">a desc\nAC\nGT\n>b\nAC\n").unwrap();
        assert_eq!(out, ">a desc\nACGT\n");
        assert_eq!(
            c,
            Counts {
                read: 2,
                kept: 1,
                no_quality: 0
            }
        );
        let (out, _) = run_str(FormatChoice::Auto, f, Some(3), ">a\nACGTA\n").unwrap();
        assert_eq!(out, ">a\nACG\nTA\n");
    }

    #[test]
    fn fastq_records_keep_bytes_and_normalize_plus_line() {
        let f = Filter {
            min_mean_qual_milli: Some(30_000),
            ..Filter::default()
        };
        let input = "@r1 x\nACG\n+r1 x\nIII\n@r2\nACG\n+\n###\n@r3\n\n+\n\n";
        let (out, c) = run_str(FormatChoice::Auto, f, None, input).unwrap();
        assert_eq!(out, "@r1 x\nACG\n+\nIII\n");
        assert_eq!(
            c,
            Counts {
                read: 3,
                kept: 1,
                no_quality: 1
            }
        );
        assert!(c.summary().contains("1 zero-length records"));
    }

    #[test]
    fn misuse_is_a_usage_error() {
        let q = Filter {
            min_mean_qual_milli: Some(0),
            ..Filter::default()
        };
        let e = run_str(FormatChoice::Auto, q, None, ">a\nA\n").unwrap_err();
        assert_eq!(e.code, Code::Usage);
        let e = run_str(
            FormatChoice::Auto,
            Filter::default(),
            Some(60),
            "@a\nA\n+\nI\n",
        )
        .unwrap_err();
        assert_eq!(e.code, Code::Usage);
    }

    #[test]
    fn empty_input_is_empty_output() {
        let (out, c) = run_str(FormatChoice::Auto, Filter::default(), None, "").unwrap();
        assert_eq!((out.as_str(), c.read), ("", 0));
    }
}

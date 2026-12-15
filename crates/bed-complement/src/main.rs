//! Native standalone CLI for `moonwater.bed-complement`.
//!
//! Computes the exact genomic complement of unsorted plain-text BED3+ intervals
//! (`-i`/`--intervals`) against a `.chrom.sizes`/`.fa.fai` genome table
//! (`-g`/`--genome`) and writes canonical disjoint BED3 to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bed_complement::{
    complement_intervals, ChromMismatchPolicy, ChromOrder, Config, Error, Limits,
};

const USAGE: &str = "\
Usage: moonwater-bed-complement -i <BED> -g <GENOME> [OPTIONS]

Computes the exact genomic complement [0, L_c) \\ union(intervals_c) of unsorted
plain-text BED3+ intervals against a .chrom.sizes or .fa.fai genome table,
emitting canonical disjoint BED3 to stdout. Either -i or -g (but not both) may
be `-` to read from stdin.

Required inputs:
  -i, --intervals <PATH>         Plain-text BED3+ file (or `-` for stdin)
  -g, --genome <PATH>            Plain-text .chrom.sizes / .fa.fai file (or `-` for stdin)

Scientific configuration:
  --chrom-order <ORDER>          genome | lexicographic (default: genome)
  --chrom-mismatch <POLICY>      reject | ignore (default: reject)

Execution settings (never change scientific results):
  --max-records <COUNT>          Maximum entries per input stream (default: 50000000)
  --max-line-bytes <BYTES>       Maximum bytes per input line (default: 1048576)
  --report-stderr                Print genome/interval/emitted summary to stderr
  -h, --help                     Show this help text
";

struct CliArgs {
    intervals_path: String,
    genome_path: String,
    config: Config,
    limits: Limits,
    report_stderr: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut intervals_path: Option<String> = None;
    let mut genome_path: Option<String> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut report_stderr = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "-i" | "--intervals" => {
                if intervals_path.is_some() {
                    return Err("duplicate -i/--intervals option".to_string());
                }
                intervals_path = Some(
                    iter.next()
                        .ok_or_else(|| "-i/--intervals requires a file path or `-`".to_string())?,
                );
            }
            "-g" | "--genome" => {
                if genome_path.is_some() {
                    return Err("duplicate -g/--genome option".to_string());
                }
                genome_path = Some(
                    iter.next()
                        .ok_or_else(|| "-g/--genome requires a file path or `-`".to_string())?,
                );
            }
            "--chrom-order" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--chrom-order requires genome or lexicographic".to_string())?;
                config.chrom_order = ChromOrder::parse(&value).map_err(|e| e.to_string())?;
            }
            "--chrom-mismatch" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--chrom-mismatch requires reject or ignore".to_string())?;
                config.chrom_mismatch_policy =
                    ChromMismatchPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--max-records" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                limits.max_records = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{value}`"))?;
            }
            "--max-line-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-line-bytes requires an integer".to_string())?;
                limits.max_line_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-line-bytes `{value}`"))?;
            }
            other => {
                return Err(format!("unknown argument `{other}`"));
            }
        }
    }

    let intervals_path =
        intervals_path.ok_or_else(|| "missing required -i/--intervals <PATH>".to_string())?;
    let genome_path =
        genome_path.ok_or_else(|| "missing required -g/--genome <PATH>".to_string())?;
    if intervals_path == "-" && genome_path == "-" {
        return Err("at most one of -i or -g may read from stdin (`-`)".to_string());
    }

    Ok(Some(CliArgs {
        intervals_path,
        genome_path,
        config,
        limits,
        report_stderr,
    }))
}

fn open_input(path: &str) -> Result<Box<dyn BufRead>, (u8, String)> {
    if path == "-" {
        Ok(Box::new(BufReader::with_capacity(256 * 1024, io::stdin())))
    } else {
        let file = File::open(path).map_err(|e| (1, format!("failed to open `{path}`: {e}")))?;
        Ok(Box::new(BufReader::with_capacity(256 * 1024, file)))
    }
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let intervals_reader = open_input(&args.intervals_path)?;
    let genome_reader = open_input(&args.genome_path)?;
    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let report = complement_intervals(
        intervals_reader,
        genome_reader,
        writer,
        &args.config,
        &args.limits,
    )
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::Io(_) => 1,
            Error::BedIo { source, .. } if source.kind() == moonwater_bedio::ErrorKind::Io => 1,
            Error::Genome(source) if source.kind() == moonwater_bedio::GenomeErrorKind::Io => 1,
            Error::BedIo { .. }
            | Error::Genome(_)
            | Error::ChromNamingMismatch { .. }
            | Error::UnknownChrom { .. }
            | Error::CoordinateOutOfBounds { .. } => 2,
            Error::Overflow => 4,
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!(
            "genome_chroms={} intervals_read={} emitted_records={} emitted_bases={}",
            report.genome_chroms,
            report.intervals_read,
            report.emitted_records,
            report.emitted_bases
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code)
        }
    }
}

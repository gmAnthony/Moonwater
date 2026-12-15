//! Native CLI for `moonwater.bed-merge`.
//!
//! Sorts and merges plain-text BED3+ intervals into canonical BED3 on stdout,
//! composing directly with `moonwater-bed-stats` or any standard UNIX pipe.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bed_merge::{merge_intervals, Config, Error, Limits, MAX_DISTANCE};

const USAGE: &str = "\
Usage: moonwater-bed-merge [OPTIONS] [FILE]

Sorts unsorted plain-text BED3+ intervals by (chrom ASCII, start, end) and
merges overlapping, book-ended, or within-distance intervals into canonical BED3.
Reads from stdin when FILE is omitted or `-`; writes canonical BED3 to stdout.

Scientific configuration:
  --distance <N>               Max gap in bp to merge (default: 0; range: 0..=1000000000)

Execution settings (never change scientific results):
  --max-records <COUNT>        Maximum input BED intervals (default: 50000000)
  --max-line-bytes <BYTES>     Maximum bytes per input line (default: 1048576)
  --report-stderr              Print read/merged interval counts to stderr
  -h, --help                   Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    report_stderr: bool,
    path: Option<String>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut report_stderr = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "--distance" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--distance requires an integer".to_string())?;
                config.distance = value.parse::<u64>().map_err(|_| {
                    format!("invalid --distance `{value}` (expected 0..={MAX_DISTANCE})")
                })?;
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
            "-" => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some("-".to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            file => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some(file.to_string());
            }
        }
    }

    config.validate().map_err(|e| e.to_string())?;

    Ok(Some(CliArgs {
        config,
        limits,
        report_stderr,
        path,
    }))
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());
    let report = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            merge_intervals(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            merge_intervals(
                BufReader::with_capacity(256 * 1024, file),
                writer,
                &args.config,
                &args.limits,
            )
        }
    }
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::BedIo(b) if b.kind() == moonwater_bedio::ErrorKind::Io => 1,
            _ => 2,
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!(
            "read={} merged={} chroms={} merged_bases={}",
            report.records_read, report.merged_records, report.chrom_count, report.merged_bases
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

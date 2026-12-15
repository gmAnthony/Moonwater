//! Native standalone CLI for `moonwater.bed-intersect`.
//!
//! Intersects or overlap-filters two unsorted plain-text BED3+ files (`-a` and `-b`)
//! and writes canonical sorted BED3 to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bed_intersect::{intersect_intervals, Config, Error, Limits, Mode};

const USAGE: &str = "\
Usage: moonwater-bed-intersect -a <PATH> -b <PATH> [OPTIONS]

Deterministically intersects or overlap-filters two unsorted plain-text BED3+
interval sets and writes canonical sorted BED3 to stdout.
Either -a or -b (but not both) may be `-` to read from stdin.

Required inputs:
  -a, --a <PATH>               Primary query BED3+ file (or `-` for stdin)
  -b, --b <PATH>               Target/mask BED3+ file (or `-` for stdin)

Scientific configuration:
  --mode <MODE>                intersect | keep-a | exclude-a (default: intersect)

Execution settings (never change scientific results):
  --max-records <COUNT>        Maximum BED intervals per input stream (default: 50000000)
  --max-line-bytes <BYTES>     Maximum bytes per input line (default: 1048576)
  --report-stderr              Print read/emitted interval counts to stderr
  -h, --help                   Show this help text
";

struct CliArgs {
    path_a: String,
    path_b: String,
    config: Config,
    limits: Limits,
    report_stderr: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut path_a: Option<String> = None;
    let mut path_b: Option<String> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut report_stderr = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "-a" | "--a" => {
                if path_a.is_some() {
                    return Err("duplicate -a/--a option".to_string());
                }
                path_a = Some(
                    iter.next()
                        .ok_or_else(|| "-a/--a requires a file path or `-`".to_string())?,
                );
            }
            "-b" | "--b" => {
                if path_b.is_some() {
                    return Err("duplicate -b/--b option".to_string());
                }
                path_b = Some(
                    iter.next()
                        .ok_or_else(|| "-b/--b requires a file path or `-`".to_string())?,
                );
            }
            "--mode" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--mode requires intersect, keep-a, or exclude-a".to_string())?;
                config.mode = Mode::parse(&value).map_err(|e| e.to_string())?;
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

    let path_a = path_a.ok_or_else(|| "missing required -a/--a <PATH>".to_string())?;
    let path_b = path_b.ok_or_else(|| "missing required -b/--b <PATH>".to_string())?;
    if path_a == "-" && path_b == "-" {
        return Err("at most one of -a or -b may read from stdin (`-`)".to_string());
    }

    Ok(Some(CliArgs {
        path_a,
        path_b,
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

    let reader_a = open_input(&args.path_a)?;
    let reader_b = open_input(&args.path_b)?;
    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let report = intersect_intervals(reader_a, reader_b, writer, &args.config, &args.limits)
        .map_err(|err| {
            let code = match &err {
                Error::InvalidConfig(_) => 3,
                e if e.is_limit() => 4,
                Error::Io(_) => 1,
                Error::BedIo { source, .. } if source.kind() == moonwater_bedio::ErrorKind::Io => 1,
                Error::BedIo { .. } => 2,
                Error::Overflow => 4,
            };
            (code, err.to_string())
        })?;

    if args.report_stderr {
        eprintln!(
            "records_a={} records_b={} emitted={} chroms={} emitted_bases={}",
            report.records_a,
            report.records_b,
            report.emitted_records,
            report.chrom_count,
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

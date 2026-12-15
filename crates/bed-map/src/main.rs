//! Native standalone CLI for `moonwater.bed-map`.
//!
//! Maps and aggregates numeric values from a plain-text BED3+/BED4+ stream
//! (`-b`/`--values`) onto target BED3+ intervals (`-a`/`--targets`), preserving
//! target row order and verbatim BED3+ columns on stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bed_map::{map_intervals, ChromMismatchPolicy, Config, Error, Limits, Operation};

const USAGE: &str = "\
Usage: moonwater-bed-map -a <TARGETS> -b <VALUES> [OPTIONS]

Deterministically maps and aggregates numeric column values from a plain-text
BED3+/BED4+ file (-b/--values) onto target BED3+ intervals (-a/--targets) using
exact base-10 decimal arithmetic (zero IEEE 754 drift), preserving target row
order and all verbatim BED3+ target columns. Either -a or -b (but not both)
may be `-` to read from stdin.

Required inputs:
  -a, --targets <PATH>           Target BED3+ file (or `-` for stdin)
  -b, --values <PATH>            Value BED3+/BED4+ file (or `-` for stdin)

Scientific configuration:
  -o, --operation <OP>           count | sum | mean | median | min | max | threshold_call (default: mean)
  -c, --value-column <COL>       1-based value column in values BED (>= 4, default: 4)
  --call-threshold <DECIMAL>     Exact base-10 threshold for threshold_call (default: 0.5)
  --empty-value <STR>            Placeholder for uncovered targets (default: .)
  --drop-empty                   Omit target rows with 0 overlapping values
  --chrom-mismatch <POLICY>      reject | ignore (default: reject)

Execution settings (never change scientific results):
  --max-records <COUNT>          Maximum BED intervals per input stream (default: 50000000)
  --max-line-bytes <BYTES>       Maximum bytes per input line (default: 1048576)
  --report-stderr                Print target/value/emitted summary to stderr
  -h, --help                     Show this help text
";

struct CliArgs {
    targets_path: String,
    values_path: String,
    config: Config,
    limits: Limits,
    report_stderr: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut targets_path: Option<String> = None;
    let mut values_path: Option<String> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut report_stderr = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "--drop-empty" => config.drop_empty = true,
            "-a" | "--targets" => {
                if targets_path.is_some() {
                    return Err("duplicate -a/--targets option".to_string());
                }
                targets_path = Some(
                    iter.next()
                        .ok_or_else(|| "-a/--targets requires a file path or `-`".to_string())?,
                );
            }
            "-b" | "--values" => {
                if values_path.is_some() {
                    return Err("duplicate -b/--values option".to_string());
                }
                values_path = Some(
                    iter.next()
                        .ok_or_else(|| "-b/--values requires a file path or `-`".to_string())?,
                );
            }
            "-o" | "--operation" => {
                let value = iter.next().ok_or_else(|| {
                    "-o/--operation requires count, sum, mean, median, min, max, or threshold_call"
                        .to_string()
                })?;
                config.operation = Operation::parse(&value).map_err(|e| e.to_string())?;
            }
            "-c" | "--value-column" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "-c/--value-column requires an integer >= 4".to_string())?;
                config.value_column = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid -c/--value-column `{value}`"))?;
            }
            "--call-threshold" => {
                let value = iter.next().ok_or_else(|| {
                    "--call-threshold requires a base-10 decimal string".to_string()
                })?;
                config.call_threshold = value;
            }
            "--empty-value" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--empty-value requires a non-empty string".to_string())?;
                config.empty_value = value;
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

    config.validate().map_err(|e| e.to_string())?;

    let targets_path =
        targets_path.ok_or_else(|| "missing required -a/--targets <PATH>".to_string())?;
    let values_path =
        values_path.ok_or_else(|| "missing required -b/--values <PATH>".to_string())?;
    if targets_path == "-" && values_path == "-" {
        return Err("at most one of -a or -b may read from stdin (`-`)".to_string());
    }

    Ok(Some(CliArgs {
        targets_path,
        values_path,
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

    let targets_reader = open_input(&args.targets_path)?;
    let values_reader = open_input(&args.values_path)?;
    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let report = map_intervals(
        targets_reader,
        values_reader,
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
            Error::BedIo { .. }
            | Error::InvalidValueColumn { .. }
            | Error::InvalidNumericValue { .. }
            | Error::ChromNamingMismatch { .. } => 2,
            Error::Overflow => 4,
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!(
            "targets_read={} values_read={} emitted_records={} covered={} uncovered={}",
            report.targets_read,
            report.values_read,
            report.emitted_records,
            report.covered_targets,
            report.uncovered_targets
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

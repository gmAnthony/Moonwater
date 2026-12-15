//! Native CLI for `moonwater.bed-sample`.
//!
//! Deterministically reservoir-samples plain-text BED3+ intervals without
//! replacement in a single streaming pass, preserving all BED3+ columns
//! verbatim on stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bed_sample::{sample_intervals, Config, Error, Limits, Order, WhenFewer};
use moonwater_bedio::ErrorKind as BedIoErrorKind;

const USAGE: &str = "\
Usage: moonwater-bed-sample --sample-size <N> --seed <U64> [OPTIONS] [FILE]

Deterministically samples plain-text BED3+ intervals without replacement in a
single streaming pass (Algorithm R + SplitMix64 + Lemire unbiased u128 bounds),
preserving all BED3+ columns verbatim. Reads from stdin when FILE is omitted or
`-`; writes sampled BED3+ output to stdout.

Required scientific configuration:
  -n, --sample-size <N>          Target number of intervals to sample (>= 0)
  -s, --seed <U64>               Explicit unsigned 64-bit SplitMix64 PRNG seed

Optional scientific configuration:
  --order <input|shuffled>       Output order: input (default) or shuffled
  --when-fewer <keep_all|reject> Behavior when input has < sampleSize rows (default: keep_all)

Execution settings (never change scientific results):
  --max-records <COUNT>          Maximum input BED intervals (default: 50000000)
  --max-line-bytes <BYTES>       Maximum bytes per input line (default: 1048576)
  --report-stderr                Print read/emitted record counts to stderr
  -h, --help                     Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    report_stderr: bool,
    path: Option<String>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut sample_size: Option<u64> = None;
    let mut seed: Option<u64> = None;
    let mut order = Order::Input;
    let mut when_fewer = WhenFewer::KeepAll;
    let mut limits = Limits::default();
    let mut report_stderr = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "-n" | "--sample-size" => {
                if sample_size.is_some() {
                    return Err("duplicate -n/--sample-size option".to_string());
                }
                let value = iter.next().ok_or_else(|| {
                    "-n/--sample-size requires a non-negative integer".to_string()
                })?;
                sample_size = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --sample-size `{value}`"))?,
                );
            }
            "-s" | "--seed" => {
                if seed.is_some() {
                    return Err("duplicate -s/--seed option".to_string());
                }
                let value = iter
                    .next()
                    .ok_or_else(|| "-s/--seed requires an unsigned 64-bit integer".to_string())?;
                seed = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --seed `{value}`"))?,
                );
            }
            "--order" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--order requires `input` or `shuffled`".to_string())?;
                order = Order::parse(&value).map_err(|e| e.to_string())?;
            }
            "--when-fewer" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--when-fewer requires `keep_all` or `reject`".to_string())?;
                when_fewer = WhenFewer::parse(&value).map_err(|e| e.to_string())?;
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

    let sample_size =
        sample_size.ok_or_else(|| "missing required option `--sample-size <N>`".to_string())?;
    let seed = seed.ok_or_else(|| "missing required option `--seed <U64>`".to_string())?;

    Ok(Some(CliArgs {
        config: Config::with_options(sample_size, seed, order, when_fewer),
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
            sample_intervals(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            sample_intervals(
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
            Error::Io(_) => 1,
            Error::BedIo(b) if b.kind() == BedIoErrorKind::Io => 1,
            Error::BedIo(_) | Error::InsufficientRecords { .. } => 2,
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!(
            "read={} emitted={}",
            report.records_read, report.records_emitted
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

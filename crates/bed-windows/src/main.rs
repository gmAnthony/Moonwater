//! Native CLI for `moonwater.bed-windows`.
//!
//! Partitions a plain-text `.chrom.sizes` or `.fa.fai` genome table into exact
//! deterministic 0-based half-open BED3 (or BED4 with `--emit-name`) genomic
//! windows on stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bed_windows::{generate_windows, Config, Limits};

const USAGE: &str = "\
Usage: moonwater-bed-windows --window-size <N> [OPTIONS] [FILE]

Deterministically partitions a plain-text .chrom.sizes or .fa.fai genome file
into 0-based half-open BED3 (or BED4 with --emit-name) genomic windows under
Approved Decision 1A. Reads from stdin when FILE is omitted or `-`; writes
windows to stdout.

Required scientific configuration:
  -w, --window-size <N>          Window width in base pairs (>= 1)

Optional scientific configuration:
  -s, --step-size <N>            Step size in base pairs (>= 1; default: windowSize)
  --min-window-size <N>          Minimum emitted window size (1..=windowSize; default: 1)
  --emit-name                    Emit BED4 with 1-based per-contig {chrom}_{idx} names

Execution settings (never change scientific results):
  --max-input-bytes <BYTES>      Maximum genome input bytes (default: 268435456)
  --max-output-bytes <BYTES>     Maximum BED output bytes (default: 1073741824)
  --max-line-bytes <BYTES>       Maximum bytes per genome line (default: 1048576)
  --max-records <COUNT>          Maximum genome contigs (default: 50000000)
  --report-stderr                Print contig, window, and byte counts to stderr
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
    let mut window_size: Option<u64> = None;
    let mut step_size: Option<u64> = None;
    let mut min_window_size: Option<u64> = None;
    let mut emit_name = false;
    let mut limits = Limits::default();
    let mut report_stderr = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "--emit-name" => emit_name = true,
            "-w" | "--window-size" => {
                if window_size.is_some() {
                    return Err("duplicate -w/--window-size option".to_string());
                }
                let value = iter
                    .next()
                    .ok_or_else(|| "-w/--window-size requires a positive integer".to_string())?;
                window_size = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --window-size `{value}`"))?,
                );
            }
            "-s" | "--step-size" => {
                if step_size.is_some() {
                    return Err("duplicate -s/--step-size option".to_string());
                }
                let value = iter
                    .next()
                    .ok_or_else(|| "-s/--step-size requires a positive integer".to_string())?;
                step_size = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --step-size `{value}`"))?,
                );
            }
            "--min-window-size" => {
                if min_window_size.is_some() {
                    return Err("duplicate --min-window-size option".to_string());
                }
                let value = iter
                    .next()
                    .ok_or_else(|| "--min-window-size requires a positive integer".to_string())?;
                min_window_size = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --min-window-size `{value}`"))?,
                );
            }
            "--max-input-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-input-bytes requires an integer".to_string())?;
                limits.max_input_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-input-bytes `{value}`"))?;
            }
            "--max-output-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-output-bytes requires an integer".to_string())?;
                limits.max_output_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-output-bytes `{value}`"))?;
            }
            "--max-line-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-line-bytes requires an integer".to_string())?;
                limits.max_line_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-line-bytes `{value}`"))?;
            }
            "--max-records" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                limits.max_records = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{value}`"))?;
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

    let window_size =
        window_size.ok_or_else(|| "missing required option `--window-size <N>`".to_string())?;
    let config = Config::with_options(
        window_size,
        step_size.unwrap_or(window_size),
        min_window_size.unwrap_or(1),
        emit_name,
    );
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
            generate_windows(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            generate_windows(
                BufReader::with_capacity(256 * 1024, file),
                writer,
                &args.config,
                &args.limits,
            )
        }
    }
    .map_err(|err| {
        let code = if err.is_config() {
            3
        } else if err.is_limit() {
            4
        } else if err.is_io() {
            1
        } else {
            2
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!(
            "chroms={} windows={} bytes={}",
            report.genome_chroms, report.windows_emitted, report.bytes_written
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

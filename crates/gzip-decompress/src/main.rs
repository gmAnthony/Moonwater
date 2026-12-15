//! CLI binary for `moonwater-gzip-decompress` (`moonwater.gzip-decompress` v0.1.0).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_gzip_decompress::{decompress, Config, Error, Limits, DEFAULT_MAX_OUTPUT_BYTES};

const USAGE: &str = "\
Usage: moonwater-gzip-decompress [OPTIONS] [INPUT]

Exact streaming RFC 1952 gzip and BGZF decompression adapter (ADR-0004).
Reads a gzip/BGZF stream from INPUT (or stdin / `-`) and writes exact
decompressed bytes to stdout.

Options:
  --max-output-bytes <BYTES>  Maximum decompressed output bytes (default: 1073741824)
  --report-stderr             Emit canonical JSON byte-count report to stderr on success
  -h, --help                  Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    input: Option<PathBuf>,
    limits: Limits,
    report_stderr: bool,
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut input: Option<PathBuf> = None;
    let mut max_output_bytes = DEFAULT_MAX_OUTPUT_BYTES;
    let mut report_stderr = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "--max-output-bytes" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-output-bytes requires an integer".to_string())?;
                max_output_bytes = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-output-bytes `{val}`"))?;
            }
            "-" => {
                if input.is_some() {
                    return Err("at most one input file path may be given".to_string());
                }
                input = None;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            path => {
                if input.is_some() {
                    return Err("at most one input file path may be given".to_string());
                }
                input = Some(PathBuf::from(path));
            }
        }
    }

    Ok(Some(CliArgs {
        input,
        limits: Limits::new(max_output_bytes),
        report_stderr,
    }))
}

fn run() -> Result<(), Error> {
    let Some(cli) = parse_args().map_err(Error::InvalidConfig)? else {
        print!("{USAGE}");
        return Ok(());
    };

    let config = Config::default();
    let stdout = io::stdout();
    let mut writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let report = match cli.input {
        Some(path) => {
            let file = File::open(&path).map_err(Error::Io)?;
            decompress(
                BufReader::with_capacity(256 * 1024, file),
                &mut writer,
                &config,
                &cli.limits,
            )?
        }
        None => {
            let stdin = io::stdin();
            decompress(stdin.lock(), &mut writer, &config, &cli.limits)?
        }
    };

    writer.flush().map_err(Error::Io)?;
    if cli.report_stderr {
        let mut stderr = io::stderr();
        let _ = stderr.write_all(&report.to_canonical_json());
        let _ = stderr.write_all(b"\n");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(err) => {
            eprintln!("moonwater-gzip-decompress: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

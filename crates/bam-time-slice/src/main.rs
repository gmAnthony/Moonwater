//! Standalone CLI entry point for `moonwater.bam-time-slice` v0.1.0.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bam_time_slice::{parse_config, slice, Config, Limits};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<(), (u8, String)> {
    let mut args = env::args().skip(1);
    let mut config_json: Option<String> = None;
    let mut input_path: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut threads: usize = 1;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config_json = Some(
                    args.next()
                        .ok_or((3, "--config requires a JSON string".to_string()))?,
                );
            }
            "--input" | "-i" => {
                input_path = Some(
                    args.next()
                        .ok_or((3, "--input requires a file path".to_string()))?,
                );
            }
            "--output" | "-o" => {
                output_path = Some(
                    args.next()
                        .ok_or((3, "--output requires a file path".to_string()))?,
                );
            }
            "--threads" => {
                let raw = args
                    .next()
                    .ok_or((3, "--threads requires a positive integer".to_string()))?;
                threads = raw
                    .parse::<usize>()
                    .map_err(|_| (3, format!("invalid --threads value `{raw}`")))?;
                if threads == 0 {
                    return Err((3, "--threads must be >= 1".to_string()));
                }
            }
            "--help" | "-h" => {
                eprintln!(
                    "Usage: moonwater-bam-time-slice [--config JSON] [--input FILE] [--output FILE] [--threads N]"
                );
                return Ok(());
            }
            other => {
                return Err((3, format!("unknown argument `{other}`")));
            }
        }
    }

    let cfg: Config = match config_json {
        Some(raw) => parse_config(raw.as_bytes()).map_err(|e| (e.exit_code(), e.to_string()))?,
        None => Config::default(),
    };
    let limits = Limits::default().with_threads(threads);

    let reader: Box<dyn io::Read> = match input_path {
        Some(path) => {
            let f = File::open(&path)
                .map_err(|e| (1, format!("failed to open input `{path}`: {e}")))?;
            Box::new(BufReader::with_capacity(256 * 1024, f))
        }
        None => Box::new(BufReader::with_capacity(256 * 1024, io::stdin().lock())),
    };

    let writer: Box<dyn io::Write> = match output_path {
        Some(path) => {
            let f = File::create(&path)
                .map_err(|e| (1, format!("failed to create output `{path}`: {e}")))?;
            Box::new(BufWriter::with_capacity(256 * 1024, f))
        }
        None => Box::new(BufWriter::with_capacity(256 * 1024, io::stdout().lock())),
    };

    slice(reader, writer, &cfg, limits).map_err(|e| (e.exit_code(), e.to_string()))
}

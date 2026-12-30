//! Standalone CLI entry point for `moonwater.vcf-phase-stats` v0.1.0.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_vcf_phase_stats::{compute_phase_stats, parse_config, Config, Limits};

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
            "--help" | "-h" => {
                eprintln!("Usage: moonwater-vcf-phase-stats [--config JSON] [--input FILE]");
                return Ok(());
            }
            other => {
                return Err((3, format!("unknown argument `{other}`")));
            }
        }
    }

    let cfg: Config = match config_json {
        Some(raw) => {
            parse_config(raw.as_bytes()).map_err(|e| (e.exit_code() as u8, e.to_string()))?
        }
        None => Config::default(),
    };
    let limits = Limits::default();

    let reader: Box<dyn io::Read> = match input_path {
        Some(path) => {
            let f = File::open(&path)
                .map_err(|e| (1, format!("failed to open input `{path}`: {e}")))?;
            Box::new(BufReader::with_capacity(256 * 1024, f))
        }
        None => Box::new(BufReader::with_capacity(256 * 1024, io::stdin().lock())),
    };

    let summary = compute_phase_stats(reader, &cfg, &limits)
        .map_err(|e| (e.exit_code() as u8, e.to_string()))?;
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&summary.to_canonical_json_line())
        .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
    Ok(())
}

//! Standalone CLI entry point for `moonwater.bam-longread-qc` v0.1.0.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_bam_longread_qc::{compute_qc, parse_config, Config, Limits};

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
    let mut alignments_path: Option<String> = None;
    let mut targets_path: Option<String> = None;
    let mut threads: usize = 1;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config_json = Some(
                    args.next()
                        .ok_or((3, "--config requires a JSON string".to_string()))?,
                );
            }
            "--alignments" | "-a" => {
                alignments_path = Some(
                    args.next()
                        .ok_or((3, "--alignments requires a BAM file path".to_string()))?,
                );
            }
            "--targets" | "-t" => {
                targets_path = Some(
                    args.next()
                        .ok_or((3, "--targets requires a BED file path".to_string()))?,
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
                    "Usage: moonwater-bam-longread-qc --alignments BAM [--targets BED] [--config JSON] [--threads N]"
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

    let bam_reader: Box<dyn io::Read> = match alignments_path {
        Some(path) => {
            let f = File::open(&path)
                .map_err(|e| (1, format!("failed to open alignments `{path}`: {e}")))?;
            Box::new(BufReader::with_capacity(256 * 1024, f))
        }
        None => Box::new(BufReader::with_capacity(256 * 1024, io::stdin().lock())),
    };

    let targets_reader: Box<dyn io::Read> = match targets_path {
        Some(path) => {
            let f = File::open(&path)
                .map_err(|e| (1, format!("failed to open targets `{path}`: {e}")))?;
            Box::new(BufReader::with_capacity(64 * 1024, f))
        }
        None => Box::new(io::empty()),
    };

    let summary = compute_qc(bam_reader, targets_reader, &cfg, &limits)
        .map_err(|e| (e.exit_code(), e.to_string()))?;
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&summary.to_canonical_json_line())
        .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
    Ok(())
}

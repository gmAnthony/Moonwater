//! Standalone CLI binary for `moonwater.bam-bin-counts@0.1.0`.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_bam_bin_counts::{count_bins, parse_config, Limits};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, kind, msg)) => {
            let _ = writeln!(io::stderr(), "error[{kind}]: {msg}");
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<(), (u8, &'static str, String)> {
    let mut alignments_path: Option<String> = None;
    let mut windows_path: Option<String> = None;
    let mut config_raw: Option<String> = None;
    let mut output_path: Option<String> = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--alignments" | "--input" => alignments_path = args.next(),
            "--windows" => windows_path = args.next(),
            "--config" => config_raw = args.next(),
            "--output" | "-o" => output_path = args.next(),
            "--help" | "-h" => {
                println!(
                    "Usage: moonwater-bam-bin-counts --alignments <bam> [--windows <bed3+>] [--config <json>] [--output <path>]"
                );
                return Ok(());
            }
            other => {
                return Err((3, "invalid_config", format!("unknown argument `{other}`")));
            }
        }
    }

    let bam_p = alignments_path.ok_or_else(|| {
        (
            3,
            "invalid_config",
            "missing required `--alignments <bam>`".to_string(),
        )
    })?;
    let config = parse_config(config_raw.as_deref().unwrap_or("{}").as_bytes())
        .map_err(|e| (3, e.kind_name(), e.to_string()))?;

    let bf = File::open(&bam_p)
        .map_err(|e| (4, "io_error", format!("failed to open alignments: {e}")))?;

    let result = if let Some(wp) = windows_path {
        let wf =
            File::open(&wp).map_err(|e| (4, "io_error", format!("failed to open windows: {e}")))?;
        count_bins(
            BufReader::with_capacity(256 * 1024, bf),
            BufReader::with_capacity(256 * 1024, wf),
            &config,
            &Limits::default(),
        )
    } else {
        count_bins(
            BufReader::with_capacity(256 * 1024, bf),
            &b""[..],
            &config,
            &Limits::default(),
        )
    }
    .map_err(|e| {
        let code = if e.is_config() {
            3
        } else if e.is_limit() {
            4
        } else {
            2
        };
        (code, e.kind_name(), e.to_string())
    })?;

    let bytes = result.to_tsv_bytes();
    if let Some(out_p) = output_path {
        let mut f = File::create(&out_p)
            .map_err(|e| (4, "io_error", format!("failed to create output: {e}")))?;
        f.write_all(&bytes)
            .map_err(|e| (4, "io_error", format!("failed to write output: {e}")))?;
    } else {
        io::stdout()
            .write_all(&bytes)
            .map_err(|e| (4, "io_error", format!("failed to write stdout: {e}")))?;
    }
    Ok(())
}

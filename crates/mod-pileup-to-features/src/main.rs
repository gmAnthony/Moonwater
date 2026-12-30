//! Standalone CLI binary for `moonwater.mod-pileup-to-features@0.1.0`.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_mod_pileup_to_features::{parse_config, project, Limits};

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
    let mut manifest_path: Option<String> = None;
    let mut pileup_path: Option<String> = None;
    let mut config_raw: Option<String> = None;
    let mut output_path: Option<String> = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--manifest" => manifest_path = args.next(),
            "--pileup" => pileup_path = args.next(),
            "--config" => config_raw = args.next(),
            "--output" | "-o" => output_path = args.next(),
            "--help" | "-h" => {
                println!(
                    "Usage: moonwater-mod-pileup-to-features --manifest <bed4> --pileup <bedmethyl> [--config <json>] [--output <path>]"
                );
                return Ok(());
            }
            other => {
                return Err((3, "invalid_config", format!("unknown argument `{other}`")));
            }
        }
    }

    let manifest_p = manifest_path.ok_or_else(|| {
        (
            3,
            "invalid_config",
            "missing required `--manifest <path>`".to_string(),
        )
    })?;
    let pileup_p = pileup_path.ok_or_else(|| {
        (
            3,
            "invalid_config",
            "missing required `--pileup <path>`".to_string(),
        )
    })?;
    let config = parse_config(config_raw.as_deref().unwrap_or("{}").as_bytes())
        .map_err(|e| (3, e.kind_name(), e.to_string()))?;

    let mf = File::open(&manifest_p)
        .map_err(|e| (4, "io_error", format!("failed to open manifest: {e}")))?;
    let pf = File::open(&pileup_p)
        .map_err(|e| (4, "io_error", format!("failed to open pileup: {e}")))?;

    let result = project(
        BufReader::with_capacity(256 * 1024, mf),
        BufReader::with_capacity(256 * 1024, pf),
        &config,
        &Limits::default(),
    )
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

    let bytes = result.to_output_bytes(&config);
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

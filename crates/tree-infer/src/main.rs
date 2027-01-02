//! Standalone CLI binary for `moonwater.tree-infer@0.1.0`.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_tree_infer::{infer, parse_config, Limits};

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
    let mut model_path: Option<String> = None;
    let mut features_path: Option<String> = None;
    let mut config_raw: Option<String> = None;
    let mut output_path: Option<String> = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--model" => model_path = args.next(),
            "--features" => features_path = args.next(),
            "--config" => config_raw = args.next(),
            "--output" | "-o" => output_path = args.next(),
            "--help" | "-h" => {
                println!(
                    "Usage: moonwater-tree-infer --model <safetensors|json> --features <tsv> [--config <json>] [--output <path>]"
                );
                return Ok(());
            }
            other => {
                return Err((3, "invalid_config", format!("unknown argument `{other}`")));
            }
        }
    }

    let model_p = model_path.ok_or_else(|| {
        (
            3,
            "invalid_config",
            "missing required `--model <safetensors|json>`".to_string(),
        )
    })?;
    let features_p = features_path.ok_or_else(|| {
        (
            3,
            "invalid_config",
            "missing required `--features <tsv>`".to_string(),
        )
    })?;
    let config = parse_config(config_raw.as_deref().unwrap_or("{}").as_bytes())
        .map_err(|e| (3, e.kind_name(), e.to_string()))?;

    let mf =
        File::open(&model_p).map_err(|e| (4, "io_error", format!("failed to open model: {e}")))?;
    let ff = File::open(&features_p)
        .map_err(|e| (4, "io_error", format!("failed to open features: {e}")))?;

    let report = infer(
        BufReader::with_capacity(256 * 1024, mf),
        BufReader::with_capacity(256 * 1024, ff),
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

    let bytes = report.to_canonical_json();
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

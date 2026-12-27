//! Standalone CLI for `moonwater.mlp-infer` v1.0.0.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::process::ExitCode;

use moonwater_mlp_infer::{infer_with_threads, parse_config, Limits};

const USAGE: &str = "\
Usage: moonwater-mlp-infer --model <SAFETENSORS> --config <JSON|@FILE> [OPTIONS]

Deterministic, zero-dependency frozen-model MLP/dense neural network inference
runner (`moonwater.mlp-infer` v1.0.0; scientificValidation: not-provided).

Required options:
  -m, --model <FILE>             Frozen HuggingFace safetensors model (F32/F64, or `-` for stdin)
  -c, --config <JSON|@FILE>      Scientific configuration JSON string or @path/to/config.json

I/O and execution limits:
  -f, --features <FILE>          Input features file (TSV or BED4+, default: stdin or `-`)
  -o, --output <FILE>            Output canonical JSON file (default: stdout or `-`)
  --threads <N|auto>             Worker threads >= 1 or `auto` (default: auto on native; 1 on wasm32)
  --max-header-bytes <BYTES>     Maximum safetensors JSON header length (default: 16777216)
  --max-model-bytes <BYTES>      Maximum safetensors model file size (default: 268435456)
  --max-input-bytes <BYTES>      Maximum features input size (default: 268435456)
  --max-line-bytes <BYTES>       Maximum bytes per feature line (default: 1048576)
  --max-records <COUNT>          Maximum sample/BED records (default: 50000000)
  --max-output-bytes <BYTES>     Maximum output JSON size (default: 1073741824)
  -h, --help                     Show this help message

Exit codes: 0=ok, 1=io_error, 2=input_error, 3=config_or_usage_error, 4=limit_exceeded.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThreadsSpec {
    Auto,
    Fixed(usize),
}

fn parse_threads_spec(raw: &str) -> Result<ThreadsSpec, String> {
    if raw == "auto" {
        return Ok(ThreadsSpec::Auto);
    }
    let n = raw.parse::<usize>().map_err(|_| {
        format!("invalid --threads `{raw}` (expected positive integer >= 1 or `auto`)")
    })?;
    if n == 0 {
        return Err("--threads must be >= 1 or `auto`".to_string());
    }
    Ok(ThreadsSpec::Fixed(n))
}

fn resolve_threads(spec: ThreadsSpec) -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = spec;
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    match spec {
        ThreadsSpec::Fixed(n) => n,
        ThreadsSpec::Auto => std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code)
        }
    }
}

fn parse_usize_flag(args: &[String], i: &mut usize, flag: &str) -> Result<usize, (u8, String)> {
    *i += 1;
    let raw = args
        .get(*i)
        .ok_or_else(|| (3, format!("{flag} requires an integer")))?;
    raw.parse::<usize>()
        .map_err(|_| (3, format!("invalid {flag} `{raw}`")))
}

fn run(args: &[String]) -> Result<(), (u8, String)> {
    let mut model_path: Option<String> = None;
    let mut features_path: Option<String> = None;
    let mut config_arg: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "-m" | "--model" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| (3, "--model requires a file path or `-`".to_string()))?;
                if model_path.replace(path.clone()).is_some() {
                    return Err((3, "duplicate `--model` option".to_string()));
                }
            }
            "-f" | "--features" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| (3, "--features requires a file path or `-`".to_string()))?;
                if features_path.replace(path.clone()).is_some() {
                    return Err((3, "duplicate `--features` option".to_string()));
                }
            }
            "-c" | "--config" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| (3, "--config requires JSON or @FILE".to_string()))?;
                if config_arg.replace(raw.clone()).is_some() {
                    return Err((3, "duplicate `--config` option".to_string()));
                }
            }
            "-o" | "--output" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| (3, "--output requires a file path or `-`".to_string()))?;
                output_path = Some(path.clone());
            }
            "--threads" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| {
                    (
                        3,
                        "--threads requires an integer >= 1 or `auto`".to_string(),
                    )
                })?;
                threads_spec = parse_threads_spec(raw).map_err(|msg| (3, msg))?;
            }
            "--max-header-bytes" => {
                limits.max_header_bytes = parse_usize_flag(args, &mut i, "--max-header-bytes")?;
            }
            "--max-model-bytes" => {
                limits.max_model_bytes = parse_usize_flag(args, &mut i, "--max-model-bytes")?;
            }
            "--max-input-bytes" => {
                limits.max_input_bytes = parse_usize_flag(args, &mut i, "--max-input-bytes")?;
            }
            "--max-line-bytes" => {
                limits.max_line_bytes = parse_usize_flag(args, &mut i, "--max-line-bytes")?;
            }
            "--max-records" => {
                limits.max_records = parse_usize_flag(args, &mut i, "--max-records")?;
            }
            "--max-output-bytes" => {
                limits.max_output_bytes = parse_usize_flag(args, &mut i, "--max-output-bytes")?;
            }
            other => {
                return Err((3, format!("unknown argument `{other}`")));
            }
        }
        i += 1;
    }

    let model_path =
        model_path.ok_or_else(|| (3, "missing required `--model <SAFETENSORS>`".to_string()))?;
    let config_raw =
        config_arg.ok_or_else(|| (3, "missing required `--config <JSON|@FILE>`".to_string()))?;
    let config_bytes = if let Some(path) = config_raw.strip_prefix('@') {
        std::fs::read(path).map_err(|e| (1, format!("failed to read config `{path}`: {e}")))?
    } else {
        config_raw.into_bytes()
    };
    let config = parse_config(&config_bytes).map_err(|e| (e.exit_code(), e.to_string()))?;

    let features_path = features_path.unwrap_or_else(|| "-".to_string());
    if model_path == "-" && features_path == "-" {
        return Err((
            3,
            "at most one of `--model` or `--features` may read from stdin (`-`)".to_string(),
        ));
    }

    let model_reader: Box<dyn Read> = if model_path == "-" {
        Box::new(BufReader::with_capacity(256 * 1024, io::stdin()))
    } else {
        let f = File::open(&model_path)
            .map_err(|e| (1, format!("failed to open model `{model_path}`: {e}")))?;
        Box::new(BufReader::with_capacity(256 * 1024, f))
    };

    let features_reader: Box<dyn Read> = if features_path == "-" {
        Box::new(BufReader::with_capacity(256 * 1024, io::stdin()))
    } else {
        let f = File::open(&features_path)
            .map_err(|e| (1, format!("failed to open features `{features_path}`: {e}")))?;
        Box::new(BufReader::with_capacity(256 * 1024, f))
    };

    let mut writer: Box<dyn Write> = match output_path.as_deref() {
        None | Some("-") => Box::new(BufWriter::with_capacity(256 * 1024, io::stdout())),
        Some(path) => {
            let f = File::create(path)
                .map_err(|e| (1, format!("failed to create output `{path}`: {e}")))?;
            Box::new(BufWriter::with_capacity(256 * 1024, f))
        }
    };

    let threads = resolve_threads(threads_spec);
    infer_with_threads(
        model_reader,
        features_reader,
        &mut writer,
        &config,
        &limits,
        threads,
    )
    .map_err(|e| (e.exit_code(), e.to_string()))?;
    writer
        .flush()
        .map_err(|e| (1, format!("failed to flush output: {e}")))?;
    Ok(())
}

//! Standalone CLI binary for `moonwater.bcf-to-vcf@0.1.0`.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bcf_to_vcf::{convert_reader, parse_config, Config, Limits};

const USAGE: &str = "\
Usage: moonwater-bcf-to-vcf [OPTIONS]

Convert a BGZF/gzip-compressed GA4GH BCFv2.2 file to plain-text VCF 4.x.

Options:
  --in <PATH>                    Input BCF file (default: stdin)
  --out <PATH>                   Output VCF file (default: stdout)
  --config <PATH>                JSON config file path
  --config-json <JSON>           Inline JSON config object
  --require-bgzf-eof             Fail closed if 28-byte BGZF EOF marker is absent
  --keep-idx-attributes          Preserve `,IDX=<n>` header attributes in VCF output
  --threads <N>                  Worker threads for parallel BGZF inflation (default: 1)
  --max-decompressed-bytes <N>   Decompression byte ceiling (default: 4294967296)
  -h, --help                     Show this help message
";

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
    let mut in_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut config_path: Option<PathBuf> = None;
    let mut config_json: Option<String> = None;
    let mut require_eof_override: Option<bool> = None;
    let mut strip_idx_override: Option<bool> = None;
    let mut limits = Limits::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "--in" => {
                let p = args
                    .next()
                    .ok_or_else(|| (2, "--in requires a path".to_string()))?;
                in_path = Some(PathBuf::from(p));
            }
            "--out" => {
                let p = args
                    .next()
                    .ok_or_else(|| (2, "--out requires a path".to_string()))?;
                out_path = Some(PathBuf::from(p));
            }
            "--config" => {
                let p = args
                    .next()
                    .ok_or_else(|| (2, "--config requires a path".to_string()))?;
                config_path = Some(PathBuf::from(p));
            }
            "--config-json" => {
                let j = args
                    .next()
                    .ok_or_else(|| (2, "--config-json requires JSON".to_string()))?;
                config_json = Some(j);
            }
            "--require-bgzf-eof" => require_eof_override = Some(true),
            "--keep-idx-attributes" => strip_idx_override = Some(false),
            "--threads" => {
                let raw = args
                    .next()
                    .ok_or_else(|| (2, "--threads requires an integer >= 1".to_string()))?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| (2, format!("invalid --threads `{raw}`")))?;
                if n == 0 {
                    return Err((2, "--threads must be >= 1".to_string()));
                }
                limits = limits.with_threads(n);
            }
            "--max-decompressed-bytes" => {
                let raw = args.next().ok_or_else(|| {
                    (
                        2,
                        "--max-decompressed-bytes requires an integer".to_string(),
                    )
                })?;
                limits.max_decompressed_bytes = raw
                    .parse()
                    .map_err(|_| (2, format!("invalid --max-decompressed-bytes `{raw}`")))?;
            }
            other => return Err((2, format!("unknown argument `{other}`"))),
        }
    }

    if config_path.is_some() && config_json.is_some() {
        return Err((
            2,
            "--config and --config-json cannot be used together".to_string(),
        ));
    }

    let mut cfg: Config = if let Some(path) = config_path {
        let bytes = std::fs::read(&path).map_err(|e| {
            (
                1,
                format!("failed to read config `{}`: {e}", path.display()),
            )
        })?;
        parse_config(&bytes).map_err(|e| (e.exit_code(), e.to_string()))?
    } else if let Some(json) = config_json {
        parse_config(json.as_bytes()).map_err(|e| (e.exit_code(), e.to_string()))?
    } else {
        Config::default()
    };

    if let Some(v) = require_eof_override {
        cfg.require_bgzf_eof = v;
    }
    if let Some(v) = strip_idx_override {
        cfg.strip_idx_attributes = v;
    }

    let reader: Box<dyn io::Read> = match in_path {
        Some(p) => Box::new(
            File::open(&p).map_err(|e| (1, format!("failed to open `{}`: {e}", p.display())))?,
        ),
        None => Box::new(io::stdin().lock()),
    };

    let writer: Box<dyn io::Write> = match out_path {
        Some(p) => {
            Box::new(BufWriter::new(File::create(&p).map_err(|e| {
                (1, format!("failed to create `{}`: {e}", p.display()))
            })?))
        }
        None => Box::new(BufWriter::new(io::stdout().lock())),
    };

    convert_reader(reader, writer, &cfg, limits).map_err(|e| (e.exit_code(), e.to_string()))?;
    Ok(())
}

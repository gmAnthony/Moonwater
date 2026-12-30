//! Standalone CLI binary for `moonwater.tabix-index@0.1.0`.
//!
//! Usage:
//!   moonwater-tabix-index --config '{"preset":"vcf"}' [INPUT.gz] > OUTPUT.tbi

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process;

use moonwater_tabix_index::{index_reader, parse_config, Limits};

fn main() {
    match run() {
        Ok(()) => {}
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            process::exit(code);
        }
    }
}

fn run() -> Result<(), (i32, String)> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut config_json: Option<Vec<u8>> = None;
    let mut input_path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                eprintln!(
                    "Usage: moonwater-tabix-index --config <JSON> | --config-file <PATH> [INPUT.gz]"
                );
                return Ok(());
            }
            "--config" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| (3, "--config requires a JSON argument".into()))?;
                config_json = Some(val.as_bytes().to_vec());
                i += 2;
            }
            "--config-file" => {
                let path = args
                    .get(i + 1)
                    .ok_or_else(|| (3, "--config-file requires a path".into()))?;
                let bytes = std::fs::read(path)
                    .map_err(|e| (1, format!("failed to read config `{path}`: {e}")))?;
                config_json = Some(bytes);
                i += 2;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err((3, format!("unknown flag `{other}`")));
            }
            path => {
                if input_path.is_some() {
                    return Err((3, "at most one input file path is allowed".into()));
                }
                input_path = Some(path.to_string());
                i += 1;
            }
        }
    }

    let cfg_bytes = config_json.unwrap_or_default();
    let config = parse_config(&cfg_bytes).map_err(|e| (e.exit_code(), e.to_string()))?;

    let stdout = io::stdout();
    let writer = BufWriter::new(stdout.lock());
    match input_path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            index_reader(stdin.lock(), writer, &config, Limits::default())
                .map_err(|e| (e.exit_code(), e.to_string()))
        }
        Some(path) => {
            let file = File::open(path)
                .map_err(|e| (1, format!("failed to open `{path}`: {e}")))?;
            index_reader(BufReader::new(file), writer, &config, Limits::default())
                .map_err(|e| (e.exit_code(), e.to_string()))
        }
    }
}

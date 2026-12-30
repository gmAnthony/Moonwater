//! Standalone CLI binary for `moonwater.vcf-concat@0.1.0`.
//!
//! Usage:
//!   moonwater-vcf-concat [--config <JSON> | --config-file <PATH>]
//!                        [--input-list <PATH>] [SHARD1.vcf SHARD2.vcf ...]

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::process;

use moonwater_vcf_concat::{parse_config, Config, Limits, VcfConcatStream};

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
    let mut paths: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                eprintln!(
                    "Usage: moonwater-vcf-concat [--config <JSON> | --config-file <PATH>] [--input-list <PATH>] [SHARDS...]"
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
            "--input-list" => {
                let list_path = args
                    .get(i + 1)
                    .ok_or_else(|| (3, "--input-list requires a path".into()))?;
                let file = File::open(list_path)
                    .map_err(|e| (1, format!("failed to open input list `{list_path}`: {e}")))?;
                for line in BufReader::new(file).lines() {
                    let line =
                        line.map_err(|e| (1, format!("failed reading `{list_path}`: {e}")))?;
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with('#') {
                        paths.push(trimmed.to_string());
                    }
                }
                i += 2;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err((3, format!("unknown flag `{other}`")));
            }
            path => {
                paths.push(path.to_string());
                i += 1;
            }
        }
    }

    let config = match config_json {
        Some(bytes) => parse_config(&bytes).map_err(|e| (e.exit_code(), e.to_string()))?,
        None => Config::default(),
    };

    let mut stream = VcfConcatStream::new(config, Limits::default());
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    let mut chunk = vec![0u8; 64 * 1024];
    let mut out_buf = Vec::with_capacity(64 * 1024);

    for path in &paths {
        let mut reader: Box<dyn Read> = if path == "-" {
            Box::new(io::stdin().lock())
        } else {
            Box::new(
                File::open(path).map_err(|e| (1, format!("failed to open shard `{path}`: {e}")))?,
            )
        };
        loop {
            let n = reader
                .read(&mut chunk)
                .map_err(|e| (1, format!("failed reading `{path}`: {e}")))?;
            if n == 0 {
                break;
            }
            stream
                .push(&chunk[..n], &mut out_buf)
                .map_err(|e| (e.exit_code(), e.to_string()))?;
            if !out_buf.is_empty() {
                writer
                    .write_all(&out_buf)
                    .map_err(|e| (1, format!("write failed: {e}")))?;
                out_buf.clear();
            }
        }
        stream
            .end_item(&mut out_buf)
            .map_err(|e| (e.exit_code(), e.to_string()))?;
        if !out_buf.is_empty() {
            writer
                .write_all(&out_buf)
                .map_err(|e| (1, format!("write failed: {e}")))?;
            out_buf.clear();
        }
    }

    stream
        .finish(&mut out_buf)
        .map_err(|e| (e.exit_code(), e.to_string()))?;
    if !out_buf.is_empty() {
        writer
            .write_all(&out_buf)
            .map_err(|e| (1, format!("write failed: {e}")))?;
    }
    writer
        .flush()
        .map_err(|e| (1, format!("flush failed: {e}")))
}

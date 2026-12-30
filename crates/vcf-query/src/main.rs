//! Standalone CLI binary for `moonwater-vcf-query` (`moonwater.vcf-query@0.1.0`).

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process;

use moonwater_vcf_query::{parse_config, query_vcf, Limits};

const USAGE: &str = "\
moonwater-vcf-query 0.1.0 — deterministic streaming VCF 4.x to TSV extractor

Usage:
  moonwater-vcf-query [--config <JSON>] [INPUT.vcf]

Options:
  --config <JSON>   schema.moonwater.vcf-query.v1 JSON configuration (default: {})
  --help, -h        Print this help message
";

fn main() {
    let mut args = env::args().skip(1);
    let mut config_json = "{}".to_string();
    let mut input_path: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                return;
            }
            "--config" => {
                config_json = match args.next() {
                    Some(v) => v,
                    None => {
                        eprintln!("error: --config requires a JSON value");
                        process::exit(3);
                    }
                };
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown option `{other}`");
                process::exit(3);
            }
            path => {
                if input_path.is_some() {
                    eprintln!("error: expected at most one input VCF path");
                    process::exit(3);
                }
                input_path = Some(path.to_string());
            }
        }
    }

    let config = match parse_config(config_json.as_bytes()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error ({}): {e}", e.kind_name());
            process::exit(e.exit_code());
        }
    };

    let limits = Limits::default();
    let stdout = io::stdout();
    let writer = BufWriter::new(stdout.lock());

    let res = match input_path {
        Some(path) => match File::open(&path) {
            Ok(f) => query_vcf(BufReader::new(f), writer, &config, &limits),
            Err(e) => {
                eprintln!("error (io_error): failed to open `{path}`: {e}");
                process::exit(1);
            }
        },
        None => {
            let stdin = io::stdin();
            query_vcf(BufReader::new(stdin.lock()), writer, &config, &limits)
        }
    };

    if let Err(e) = res {
        eprintln!("error ({}): {e}", e.kind_name());
        process::exit(e.exit_code());
    }
}

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_fasta_index::{index_fasta, parse_config, Config, Limits};

const IO_BUF_BYTES: usize = 256 * 1024;

fn usage() -> &'static str {
    "\
Usage: moonwater-fasta-index [OPTIONS] <FASTA>

Build a standard 5-column SAMtools/htslib .fai index in a single streaming pass
over a plain-text FASTA file (zero dependencies, #![forbid(unsafe_code)]).

Options:
  -o, --output <FILE>        Output .fai path (default: stdout)
  --config <JSON>            Strict JSON config (schema.moonwater.fasta-index.v1)
  --allow-empty-sequences    Emit 0-length entries instead of failing closed
  -h, --help                 Show this help message
"
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        eprint!("{}", usage());
        return ExitCode::SUCCESS;
    }

    let mut input_path: Option<PathBuf> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut config = Config::default();

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "-o" | "--output" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("error: missing value for `{flag}`");
                    return ExitCode::from(3);
                };
                output_path = Some(PathBuf::from(val));
            }
            "--config" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("error: missing value for `--config`");
                    return ExitCode::from(3);
                };
                match parse_config(val.as_bytes()) {
                    Ok(c) => config = c,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(3);
                    }
                }
            }
            "--allow-empty-sequences" => {
                config.allow_empty_sequences = true;
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown argument `{other}`");
                return ExitCode::from(3);
            }
            path => {
                if input_path.replace(PathBuf::from(path)).is_some() {
                    eprintln!("error: multiple positional FASTA paths provided");
                    return ExitCode::from(3);
                }
            }
        }
        i += 1;
    }

    let Some(input_path) = input_path else {
        eprintln!("error: input FASTA path is required");
        return ExitCode::from(3);
    };

    let file = match File::open(&input_path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("error: failed to open input FASTA: {err}");
            return ExitCode::from(1);
        }
    };
    let reader = BufReader::with_capacity(IO_BUF_BYTES, file);
    let limits = Limits::default();

    let result = match output_path {
        Some(path) => match File::create(&path) {
            Ok(f) => {
                let mut writer = BufWriter::with_capacity(IO_BUF_BYTES, f);
                index_fasta(reader, &mut writer, &config, &limits)
            }
            Err(err) => {
                eprintln!("error: failed to create output file: {err}");
                return ExitCode::from(1);
            }
        },
        None => {
            let stdout = io::stdout();
            let mut writer = BufWriter::with_capacity(IO_BUF_BYTES, stdout.lock());
            index_fasta(reader, &mut writer, &config, &limits)
        }
    };

    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

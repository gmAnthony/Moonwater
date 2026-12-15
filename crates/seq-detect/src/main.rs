//! Native CLI for `moonwater.seq-detect`.
//!
//! Prints exact canonical JSON by default (matching `specs/tools/seq-detect-v1.md`)
//! or a human-readable summary with `--human`.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_seq_detect::{detect_format, Config, Detection, Error, Limits};

const USAGE: &str = "\
Usage: moonwater-seq-detect [OPTIONS] [FILE]

Inspects leading bytes to classify input as fasta, fastq, compressed
(gzip/bzip2/xz/zstd), empty, or unknown. Reads from stdin when FILE is
omitted or `-`.

Execution settings (never change scientific results):
  --max-leading-empty-lines <N>  Maximum leading blank lines to skip (default: 1000000)

Display:
  --human                        Print a human-readable summary instead of canonical JSON
  -h, --help                     Show this help text
";

struct CliArgs {
    limits: Limits,
    human: bool,
    path: Option<String>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut limits = Limits::default();
    let mut human = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--human" => human = true,
            "--max-leading-empty-lines" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-leading-empty-lines requires an integer".to_string())?;
                limits.max_leading_empty_lines = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-leading-empty-lines `{value}`"))?;
            }
            "-" => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some("-".to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            file => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some(file.to_string());
            }
        }
    }

    Ok(Some(CliArgs {
        limits,
        human,
        path,
    }))
}

fn format_human(det: &Detection) -> String {
    let compression = det.compression.map_or("null", |c| c.as_str());
    format!(
        "format:              {}\n\
         compression:         {}\n\
         leading_empty_lines: {}\n\
         bytes_inspected:     {}\n",
        det.format.as_str(),
        compression,
        det.leading_empty_lines,
        det.bytes_inspected,
    )
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let config = Config::default();
    let det = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            detect_format(stdin.lock(), &config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            detect_format(
                BufReader::with_capacity(256 * 1024, file),
                &config,
                &args.limits,
            )
        }
    }
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            Error::TooManyLeadingEmptyLines { .. } => 4,
            Error::Io(_) => 1,
        };
        (code, err.to_string())
    })?;

    let mut stdout = io::stdout().lock();
    if args.human {
        stdout
            .write_all(format_human(&det).as_bytes())
            .map_err(|e| (1, format!("write failed: {e}")))?;
    } else {
        stdout
            .write_all(&det.to_canonical_json())
            .and_then(|()| stdout.write_all(b"\n"))
            .map_err(|e| (1, format!("write failed: {e}")))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code)
        }
    }
}

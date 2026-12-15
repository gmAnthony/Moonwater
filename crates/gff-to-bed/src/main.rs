//! Native CLI for `moonwater.gff-to-bed`.
//!
//! Stream-projects plain-text GFF3 or GTF gene annotations to canonical BED3 or BED6
//! intervals (matching `specs/tools/gff-to-bed-v1.md`).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_gff_to_bed::{gff_to_bed, Config, Error, Format, Limits};

const USAGE: &str = "\
Usage: moonwater-gff-to-bed --format <gff3|gtf> [OPTIONS] [FILE]

Stream-projects plain-text GFF3 or GTF annotations to canonical 0-based
half-open BED3 or BED6 intervals. Reads from stdin when FILE is omitted or `-`.

Scientific configuration:
  --format <gff3|gtf>          Explicit input format (required)
  --feature-type <TYPE>        Retain only matching column-3 feature_type (default: all)
  --bed-columns <3|6>          BED output column count (default: 6)
  --name-attribute <KEY>       Column-9 attribute for BED6 column 4 (default: ID)

Execution settings (never change scientific results):
  --max-records <COUNT>        Maximum input feature records (default: 50000000)
  --max-line-bytes <BYTES>     Maximum bytes per input line (default: 1048576)

Display:
  -h, --help                   Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    path: Option<String>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut format: Option<Format> = None;
    let mut feature_type = String::new();
    let mut bed_columns: u8 = 6;
    let mut name_attribute = "ID".to_string();
    let mut limits = Limits::default();
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--format" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--format requires `gff3` or `gtf`".to_string())?;
                format = Some(Format::parse(&value).ok_or_else(|| {
                    format!("invalid --format `{value}`; expected `gff3` or `gtf`")
                })?);
            }
            "--feature-type" => {
                feature_type = iter
                    .next()
                    .ok_or_else(|| "--feature-type requires a string".to_string())?;
            }
            "--bed-columns" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--bed-columns requires `3` or `6`".to_string())?;
                bed_columns = match value.as_str() {
                    "3" => 3,
                    "6" => 6,
                    _ => {
                        return Err(format!(
                            "invalid --bed-columns `{value}`; expected `3` or `6`"
                        ))
                    }
                };
            }
            "--name-attribute" => {
                name_attribute = iter
                    .next()
                    .ok_or_else(|| "--name-attribute requires a string".to_string())?;
            }
            "--max-records" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                limits.max_records = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{value}`"))?;
            }
            "--max-line-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-line-bytes requires an integer".to_string())?;
                limits.max_line_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-line-bytes `{value}`"))?;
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

    let format =
        format.ok_or_else(|| "missing required option `--format <gff3|gtf>`".to_string())?;

    Ok(Some(CliArgs {
        config: Config {
            format,
            feature_type,
            bed_columns,
            name_attribute,
        },
        limits,
        path,
    }))
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let result = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            gff_to_bed(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            gff_to_bed(
                BufReader::with_capacity(256 * 1024, file),
                writer,
                &args.config,
                &args.limits,
            )
        }
    };

    result.map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::Io(_) => 1,
            Error::GffIo(g) if g.kind() == moonwater_gffio::ErrorKind::Io => 1,
            _ => 2,
        };
        (code, err.to_string())
    })?;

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

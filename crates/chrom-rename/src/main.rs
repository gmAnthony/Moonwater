//! Standalone CLI for `moonwater.chrom-rename` v0.1.0.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::ExitCode;

use moonwater_chrom_rename::{rename_chroms, Config, Format, Limits, UnmappedPolicy};

const USAGE: &str = "\
Usage: moonwater-chrom-rename --format <bed|vcf|gff|chrom_sizes> --aliases <FILE> [OPTIONS]

Deterministically rename chromosomes/contigs across plain-text BED3+, VCF 4.x,
GFF3/GTF, or .chrom.sizes/.fa.fai streams (`moonwater.chrom-rename` v0.1.0).

Required options:
  -f, --format <FORMAT>          Explicit format: bed | vcf | gff | chrom_sizes
  -a, --aliases <FILE>           2-column tab-separated old_name\\tnew_name alias map (or `-` for stdin)

Optional scientific configuration:
  -u, --unmapped-policy <POL>    reject | keep | drop (default: reject)

I/O and execution limits:
  -i, --input <FILE>             Input genomics file (default: stdin, or `-`)
  -o, --output <FILE>            Output file (default: stdout, or `-`)
  --max-line-bytes <BYTES>       Maximum bytes per line (default: 1048576)
  --max-records <COUNT>          Maximum alias rows / data records (default: 50000000)
  --max-input-bytes <BYTES>      Maximum input bytes per port (default: 268435456)
  --max-output-bytes <BYTES>     Maximum output bytes (default: 1073741824)
  -h, --help                     Show this help message

Exit codes: 0=ok, 1=io_error, 2=input_error, 3=config_or_usage_error, 4=limit_exceeded.
";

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

fn run(args: &[String]) -> Result<(), (u8, String)> {
    let mut format: Option<Format> = None;
    let mut unmapped_policy = UnmappedPolicy::Reject;
    let mut input_path: Option<String> = None;
    let mut aliases_path: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut limits = Limits::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "-f" | "--format" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| (3, "--format requires a value".to_string()))?;
                format = Some(Format::parse(raw).map_err(|e| (3, e.to_string()))?);
            }
            "-a" | "--aliases" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| (3, "--aliases requires a file path or `-`".to_string()))?;
                if aliases_path.replace(path.clone()).is_some() {
                    return Err((3, "duplicate `--aliases` option".to_string()));
                }
            }
            "-u" | "--unmapped-policy" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| (3, "--unmapped-policy requires a value".to_string()))?;
                unmapped_policy = UnmappedPolicy::parse(raw).map_err(|e| (3, e.to_string()))?;
            }
            "-i" | "--input" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| (3, "--input requires a file path or `-`".to_string()))?;
                if input_path.replace(path.clone()).is_some() {
                    return Err((3, "duplicate `--input` option".to_string()));
                }
            }
            "-o" | "--output" => {
                i += 1;
                let path = args
                    .get(i)
                    .ok_or_else(|| (3, "--output requires a file path or `-`".to_string()))?;
                output_path = Some(path.clone());
            }
            "--max-line-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| (3, "--max-line-bytes requires an integer".to_string()))?;
                limits.max_line_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| (3, format!("invalid --max-line-bytes `{raw}`")))?;
            }
            "--max-records" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| (3, "--max-records requires an integer".to_string()))?;
                limits.max_records = raw
                    .parse::<usize>()
                    .map_err(|_| (3, format!("invalid --max-records `{raw}`")))?;
            }
            "--max-input-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| (3, "--max-input-bytes requires an integer".to_string()))?;
                limits.max_input_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| (3, format!("invalid --max-input-bytes `{raw}`")))?;
            }
            "--max-output-bytes" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| (3, "--max-output-bytes requires an integer".to_string()))?;
                limits.max_output_bytes = raw
                    .parse::<usize>()
                    .map_err(|_| (3, format!("invalid --max-output-bytes `{raw}`")))?;
            }
            other => {
                return Err((3, format!("unknown argument `{other}`")));
            }
        }
        i += 1;
    }

    let format = format.ok_or_else(|| {
        (
            3,
            "missing required `--format <bed|vcf|gff|chrom_sizes>`".to_string(),
        )
    })?;
    let aliases_path =
        aliases_path.ok_or_else(|| (3, "missing required `--aliases <FILE>`".to_string()))?;
    let input_path = input_path.unwrap_or_else(|| "-".to_string());
    if input_path == "-" && aliases_path == "-" {
        return Err((
            3,
            "at most one of `--input` or `--aliases` may read from stdin (`-`)".to_string(),
        ));
    }

    let input_reader: Box<dyn BufRead> = if input_path == "-" {
        Box::new(BufReader::with_capacity(256 * 1024, io::stdin()))
    } else {
        let f = File::open(&input_path)
            .map_err(|e| (1, format!("failed to open input `{input_path}`: {e}")))?;
        Box::new(BufReader::with_capacity(256 * 1024, f))
    };

    let aliases_reader: Box<dyn BufRead> = if aliases_path == "-" {
        Box::new(BufReader::with_capacity(256 * 1024, io::stdin()))
    } else {
        let f = File::open(&aliases_path)
            .map_err(|e| (1, format!("failed to open aliases `{aliases_path}`: {e}")))?;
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

    let config = Config::with_unmapped_policy(format, unmapped_policy);
    rename_chroms(input_reader, aliases_reader, &mut writer, &config, &limits)
        .map_err(|e| (e.exit_code(), e.to_string()))?;
    writer
        .flush()
        .map_err(|e| (1, format!("failed to flush output: {e}")))?;
    Ok(())
}

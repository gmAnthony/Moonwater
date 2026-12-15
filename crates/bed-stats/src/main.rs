//! Native CLI for `moonwater.bed-stats`.
//!
//! Prints exact canonical JSON by default (matching `specs/tools/bed-stats-v1.md`)
//! or a human-readable summary table with `--human`.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_bed_stats::{compute_bed_stats, BedStats, Config, Error, Limits};

const USAGE: &str = "\
Usage: moonwater-bed-stats [OPTIONS] [FILE]

Computes exact genome-wide and per-chromosome summary statistics over plain-text
BED3+ intervals. Reads from stdin when FILE is omitted or `-`.

Execution settings (never change scientific results):
  --max-records <COUNT>        Maximum input BED intervals (default: 50000000)
  --max-line-bytes <BYTES>     Maximum bytes per input line (default: 1048576)

Display:
  --human                      Print a human-readable table instead of canonical JSON
  -h, --help                   Show this help text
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

    Ok(Some(CliArgs {
        limits,
        human,
        path,
    }))
}

fn format_human(s: &BedStats) -> String {
    let opt = |v: Option<u64>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
    let mean = s
        .mean_length()
        .map_or_else(|| "null".to_string(), |v| format!("{v:.2}"));
    let mean_merged = s
        .mean_merged_length()
        .map_or_else(|| "null".to_string(), |v| format!("{v:.2}"));
    let redundancy = s
        .redundancy_ratio()
        .map_or_else(|| "null".to_string(), |v| format!("{v:.3}x"));

    let mut out = format!(
        "chromosomes:   {}\n\
         intervals:     {} (merged: {})\n\
         total_bases:   {} (merged: {}, redundancy: {redundancy})\n\
         min / med / max length: {} / {} / {}\n\
         mean_length:   {} (merged_mean: {mean_merged}, derived)\n",
        s.chrom_count,
        s.interval_count,
        s.merged_interval_count,
        s.total_bases,
        s.merged_bases,
        opt(s.min_length),
        opt(s.median_length),
        opt(s.max_length),
        mean,
    );
    if !s.chromosomes.is_empty() {
        out.push_str("\nCHROM\tINTERVALS\tTOTAL_BASES\tMERGED_INTERVALS\tMERGED_BASES\n");
        for c in &s.chromosomes {
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}",
                c.chrom, c.interval_count, c.total_bases, c.merged_interval_count, c.merged_bases
            );
        }
    }
    out
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let stats = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            compute_bed_stats(stdin.lock(), &Config::default(), &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            compute_bed_stats(
                BufReader::with_capacity(256 * 1024, file),
                &Config::default(),
                &args.limits,
            )
        }
    }
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::BedIo(b) if b.kind() == moonwater_bedio::ErrorKind::Io => 1,
            _ => 2,
        };
        (code, err.to_string())
    })?;

    let mut stdout = io::stdout().lock();
    if args.human {
        stdout
            .write_all(format_human(&stats).as_bytes())
            .map_err(|e| (1, format!("write failed: {e}")))?;
    } else {
        stdout
            .write_all(&stats.to_canonical_json())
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

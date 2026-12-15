//! Native CLI for `moonwater.gff-stats`.
//!
//! Prints exact canonical JSON by default (matching `specs/tools/gff-stats-v1.md`)
//! or a human-readable summary table with `--human`.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_gff_stats::{compute_gff_stats, Config, Error, Format, GffStats, Limits};

const USAGE: &str = "\
Usage: moonwater-gff-stats --format <gff3|gtf> [OPTIONS] [FILE]

Computes exact summary statistics over plain-text GFF3 or GTF gene annotations.
Reads from stdin when FILE is omitted or `-`.

Scientific configuration:
  --format <gff3|gtf>          Explicit input format (required)

Execution settings (never change scientific results):
  --max-records <COUNT>        Maximum input feature records (default: 50000000)
  --max-line-bytes <BYTES>     Maximum bytes per input line (default: 1048576)

Display:
  --human                      Print a human-readable table instead of canonical JSON
  -h, --help                   Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    human: bool,
    path: Option<String>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut format: Option<Format> = None;
    let mut limits = Limits::default();
    let mut human = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--human" => human = true,
            "--format" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--format requires `gff3` or `gtf`".to_string())?;
                format = Some(Format::parse(&value).ok_or_else(|| {
                    format!("invalid --format `{value}`; expected `gff3` or `gtf`")
                })?);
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
        config: Config::new(format),
        limits,
        human,
        path,
    }))
}

fn format_human(s: &GffStats) -> String {
    let opt = |v: Option<u64>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
    let mean = s
        .mean_length()
        .map_or_else(|| "null".to_string(), |v| format!("{v:.2}"));

    let mut out = format!(
        "records:         {}\n\
         seqids:          {}\n\
         total_span:      {}\n\
         min / med / max: {} / {} / {}\n\
         mean_length:     {} (derived)\n\
         strands:         +={} -={} .={} ?={}\n",
        s.record_count,
        s.seqid_count,
        s.total_span_bases,
        opt(s.min_length),
        opt(s.median_length),
        opt(s.max_length),
        mean,
        s.strand_counts.plus,
        s.strand_counts.minus,
        s.strand_counts.unstranded,
        s.strand_counts.unknown,
    );
    if !s.feature_type_counts.is_empty() {
        out.push_str("\nFEATURE_TYPE\tCOUNT\n");
        for ft in &s.feature_type_counts {
            let _ = writeln!(out, "{}\t{}", ft.feature_type, ft.count);
        }
    }
    if !s.seqids.is_empty() {
        out.push_str("\nSEQID\tRECORDS\tTOTAL_SPAN_BASES\n");
        for seq in &s.seqids {
            let _ = writeln!(
                out,
                "{}\t{}\t{}",
                seq.seqid, seq.record_count, seq.total_span_bases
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
            compute_gff_stats(stdin.lock(), &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            compute_gff_stats(
                BufReader::with_capacity(256 * 1024, file),
                &args.config,
                &args.limits,
            )
        }
    }
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::GffIo(g) if g.kind() == moonwater_gffio::ErrorKind::Io => 1,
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

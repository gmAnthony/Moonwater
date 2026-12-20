//! Native CLI for `moonwater.seq-stats`.
//!
//! Prints exact canonical JSON by default (matching `specs/tools/seq-stats-v1.md`)
//! or a human-readable summary with `--human`.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_seq_stats::{compute_stats, Config, Error, Format, Limits, Stats};

const USAGE: &str = "\
Usage: moonwater-seq-stats --format <fasta|fastq> [OPTIONS] [FILE]

Computes exact summary statistics over plain-text FASTA or FASTQ input.
Reads from stdin when FILE is omitted or `-`.

Scientific configuration:
  --format <fasta|fastq>       Required input format (never auto-guessed)

Execution settings (never change scientific results):
  --max-record-bytes <BYTES>   Maximum bytes per record (default: 1073741824)
  --max-records <COUNT>        Maximum records for N50/L50 (default: 50000000)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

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

#[cfg(not(target_arch = "wasm32"))]
const SMALL_FILE_THREAD_BYPASS_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy)]
enum ThreadsSpec {
    Auto,
    Fixed(usize),
}

fn parse_threads_spec(raw: &str) -> Result<ThreadsSpec, String> {
    if raw == "auto" {
        return Ok(ThreadsSpec::Auto);
    }
    let n = raw.parse::<usize>().map_err(|_| {
        format!("invalid --threads `{raw}` (expected positive integer >= 1 or `auto`)")
    })?;
    if n == 0 {
        return Err("--threads must be >= 1 or `auto`".to_string());
    }
    Ok(ThreadsSpec::Fixed(n))
}

fn resolve_threads(spec: ThreadsSpec, input_paths: &[&std::path::Path]) -> usize {
    match spec {
        ThreadsSpec::Fixed(n) => n,
        ThreadsSpec::Auto => {
            #[cfg(target_arch = "wasm32")]
            {
                let _ = input_paths;
                1
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                if !input_paths.is_empty()
                    && input_paths.iter().all(|p| {
                        *p != std::path::Path::new("-")
                            && std::fs::metadata(p)
                                .map(|m| m.is_file() && m.len() < SMALL_FILE_THREAD_BYPASS_BYTES)
                                .unwrap_or(false)
                    })
                {
                    return 1;
                }
                std::thread::available_parallelism()
                    .map(std::num::NonZeroUsize::get)
                    .unwrap_or(1)
            }
        }
    }
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut format: Option<Format> = None;
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;
    let mut human = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--human" => human = true,
            "--format" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--format requires `fasta` or `fastq`".to_string())?;
                format = Some(match value.as_str() {
                    "fasta" => Format::Fasta,
                    "fastq" => Format::Fastq,
                    other => {
                        return Err(format!(
                            "unsupported --format `{other}`; expected `fasta` or `fastq`"
                        ));
                    }
                });
            }
            "--max-record-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-record-bytes requires an integer".to_string())?;
                limits.max_record_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-record-bytes `{value}`"))?;
            }
            "--max-records" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                limits.max_records = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{value}`"))?;
            }
            "--threads" => {
                let value = iter.next().ok_or_else(|| {
                    "--threads requires a positive integer >= 1 or `auto`".to_string()
                })?;
                threads_spec = parse_threads_spec(&value)?;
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

    let format = format.ok_or_else(|| "missing required `--format <fasta|fastq>`".to_string())?;
    let input_paths: Vec<&std::path::Path> = path
        .as_deref()
        .map(std::path::Path::new)
        .into_iter()
        .collect();
    limits.threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        config: Config::new(format),
        limits,
        human,
        path,
    }))
}

fn format_human(stats: &Stats) -> String {
    let opt = |v: Option<u64>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
    let mean = stats
        .mean_length()
        .map_or_else(|| "null".to_string(), |v| format!("{v:.2}"));
    let gc_total = stats
        .gc_fraction_total()
        .map_or_else(|| "null".to_string(), |v| format!("{:.2}%", v * 100.0));
    let gc_called = stats
        .gc_fraction_called()
        .map_or_else(|| "null".to_string(), |v| format!("{:.2}%", v * 100.0));
    let b = &stats.base_counts;
    format!(
        "records:      {} (empty: {})\n\
         total_bases:  {}\n\
         min_length:   {}\n\
         max_length:   {}\n\
         mean_length:  {} (derived)\n\
         n50 / l50:    {} / {}\n\
         gc_bases:     {} / {} total ({gc_total}), {} called ({gc_called})\n\
         bases:        A={} C={} G={} T={} U={} N={} other={}\n",
        stats.record_count,
        stats.empty_record_count,
        stats.total_bases,
        opt(stats.min_length),
        opt(stats.max_length),
        mean,
        opt(stats.n50),
        opt(stats.l50),
        stats.gc_bases,
        stats.total_bases,
        stats.called_bases,
        b.a,
        b.c,
        b.g,
        b.t,
        b.u,
        b.n,
        b.other,
    )
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let stats = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            compute_stats(stdin.lock(), &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (2, format!("failed to open `{file_path}`: {e}")))?;
            compute_stats(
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

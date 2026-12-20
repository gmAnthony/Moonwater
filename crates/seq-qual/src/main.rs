//! Native CLI for `moonwater.seq-qual`.
//!
//! Prints exact canonical JSON by default (matching `specs/tools/seq-qual-v1.md`)
//! or a human-readable summary with `--human`.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_seq_qual::{compute_qual_summary, Config, Encoding, Error, Limits, QualSummary};

const USAGE: &str = "\
Usage: moonwater-seq-qual --encoding <phred33|phred64> [OPTIONS] [FILE]

Computes exact Phred quality summary statistics over plain-text FASTQ input.
Reads from stdin when FILE is omitted or `-`.

Scientific configuration:
  --encoding <phred33|phred64>  Required Phred ASCII encoding (never auto-guessed)

Execution settings (never change scientific results):
  --max-record-bytes <BYTES>    Maximum bytes per FASTQ record (default: 1073741824)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

Display:
  --human                       Print a human-readable table instead of canonical JSON
  -h, --help                    Show this help text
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
    let mut encoding: Option<Encoding> = None;
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;
    let mut human = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--human" => human = true,
            "--encoding" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--encoding requires `phred33` or `phred64`".to_string())?;
                encoding = Some(match value.as_str() {
                    "phred33" => Encoding::Phred33,
                    "phred64" => Encoding::Phred64,
                    other => {
                        return Err(format!(
                            "unsupported --encoding `{other}`; expected `phred33` or `phred64`"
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

    let encoding =
        encoding.ok_or_else(|| "missing required `--encoding <phred33|phred64>`".to_string())?;
    let input_paths: Vec<&std::path::Path> = path
        .as_deref()
        .map(std::path::Path::new)
        .into_iter()
        .collect();
    limits.threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        config: Config::new(encoding),
        limits,
        human,
        path,
    }))
}

fn format_human(s: &QualSummary) -> String {
    let opt = |v: Option<u8>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
    let mean = s
        .mean_q()
        .map_or_else(|| "null".to_string(), |v| format!("{v:.2}"));
    let q20_pct = s
        .q20_fraction()
        .map_or_else(|| "null".to_string(), |v| format!("{:.2}%", v * 100.0));
    let q30_pct = s
        .q30_fraction()
        .map_or_else(|| "null".to_string(), |v| format!("{:.2}%", v * 100.0));
    format!(
        "encoding:     {}\n\
         records:      {} (empty: {})\n\
         total_bases:  {}\n\
         min / med / max Q: {} / {} / {}\n\
         mean_q:       {} (derived from sumQ={})\n\
         Q>=20 bases:  {} ({q20_pct})\n\
         Q>=30 bases:  {} ({q30_pct})\n\
         q_bins:       {}\n",
        s.encoding.as_str(),
        s.record_count,
        s.empty_record_count,
        s.total_bases,
        opt(s.min_q),
        opt(s.median_q),
        opt(s.max_q),
        mean,
        s.sum_q,
        s.q20_bases,
        s.q30_bases,
        s.q_histogram.len(),
    )
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let summary = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            compute_qual_summary(stdin.lock(), &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            compute_qual_summary(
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
            .write_all(format_human(&summary).as_bytes())
            .map_err(|e| (1, format!("write failed: {e}")))?;
    } else {
        stdout
            .write_all(&summary.to_canonical_json())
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

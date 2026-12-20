//! Native CLI for `moonwater.seq-revcomp`.
//!
//! Stream-reverse-complements plain-text DNA or RNA FASTA/FASTQ records to
//! stdout so it composes directly with `moonwater-seq-filter`,
//! `moonwater-seq-stats`, or any standard bioinformatics pipe.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_seq_revcomp::{
    revcomp_sequences, Alphabet, Config, Error, Format, Limits, UnknownBytePolicy,
};

const USAGE: &str = "\
Usage: moonwater-seq-revcomp --format <fasta|fastq> [OPTIONS] [FILE]

Stream-computes exact DNA or RNA IUPAC reverse-complement for plain-text FASTA
or FASTQ records, preserving headers and case and reversing FASTQ qualities.
Reads from stdin when FILE is omitted or `-`; writes transformed records to stdout.

Scientific configuration:
  --format <fasta|fastq>         Required input/output format (never auto-guessed)
  --alphabet <dna|rna>           IUPAC complement alphabet (default: dna)
  --unknown-byte <reject|keep>   Policy for non-IUPAC bytes (default: reject)
  --line-width <N>               FASTA wrap width; 0=unwrapped (default: 0; must be 0 for fastq)

Execution settings (never change scientific results):
  --max-record-bytes <BYTES>     Maximum bytes per record (default: 1073741824)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)
  --report-stderr                Print processed record and base counts to stderr
  -h, --help                     Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    report_stderr: bool,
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
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;
    let mut report_stderr = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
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
            "--alphabet" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--alphabet requires `dna` or `rna`".to_string())?;
                config.alphabet = match value.as_str() {
                    "dna" => Alphabet::Dna,
                    "rna" => Alphabet::Rna,
                    other => {
                        return Err(format!(
                            "unsupported --alphabet `{other}`; expected `dna` or `rna`"
                        ));
                    }
                };
            }
            "--unknown-byte" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--unknown-byte requires `reject` or `keep`".to_string())?;
                config.unknown_byte_policy = match value.as_str() {
                    "reject" => UnknownBytePolicy::Reject,
                    "keep" => UnknownBytePolicy::Keep,
                    other => {
                        return Err(format!(
                            "unsupported --unknown-byte `{other}`; expected `reject` or `keep`"
                        ));
                    }
                };
            }
            "--line-width" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--line-width requires an integer".to_string())?;
                config.line_width = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --line-width `{value}`"))?;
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

    config.format =
        format.ok_or_else(|| "missing required `--format <fasta|fastq>`".to_string())?;
    config.validate().map_err(|e| e.to_string())?;

    let input_paths: Vec<&std::path::Path> = path
        .as_deref()
        .map(std::path::Path::new)
        .into_iter()
        .collect();
    limits.threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        config,
        limits,
        report_stderr,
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
    let report = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            revcomp_sequences(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            revcomp_sequences(
                BufReader::with_capacity(256 * 1024, file),
                writer,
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

    if args.report_stderr {
        eprintln!("records={} bases={}", report.records, report.bases);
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

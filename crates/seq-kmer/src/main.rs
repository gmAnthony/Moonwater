//! Native CLI for `moonwater.seq-kmer`.
//!
//! Prints exact canonical JSON by default (matching `specs/tools/seq-kmer-v1.md`)
//! or tab-separated `<kmer>\t<count>` lines with `--tsv`.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::process::ExitCode;

use moonwater_seq_kmer::{
    count_kmers, Alphabet, AmbiguousBasePolicy, Config, Error, Format, Limits,
};

const USAGE: &str = "\
Usage: moonwater-seq-kmer --format <fasta|fastq> [OPTIONS] [FILE]

Counts exact 2-bit-packed DNA or RNA k-mers (1 <= k <= 31) over plain-text
FASTA or FASTQ. Reads from stdin when FILE is omitted or `-`.

Scientific configuration:
  --format <fasta|fastq>         Required input format (never auto-guessed)
  --alphabet <dna|rna>           4-base alphabet (default: dna)
  --k <N>                        k-mer length from 1 through 31 (default: 21)
  --canonical <true|false>       Collapse k-mers with reverse-complement (default: true)
  --ambiguous-base <skip|reject> Policy for non-ACGTU bytes (default: skip)
  --min-count <N>                Inclusive minimum count for emission (default: 1)

Execution settings (never change scientific results):
  --max-record-bytes <BYTES>     Maximum bytes per record (default: 1073741824)
  --max-distinct-kmers <COUNT>   Maximum distinct k-mers in memory (default: 10000000)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

Display:
  --tsv                          Print `<kmer>\\t<count>` lines instead of canonical JSON
  -h, --help                     Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    tsv: bool,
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
    let mut tsv = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--tsv" => tsv = true,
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
            "--k" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--k requires an integer from 1 through 31".to_string())?;
                config.k = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --k `{value}`"))?;
            }
            "--canonical" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--canonical requires `true` or `false`".to_string())?;
                config.canonical = match value.as_str() {
                    "true" => true,
                    "false" => false,
                    other => {
                        return Err(format!(
                            "unsupported --canonical `{other}`; expected `true` or `false`"
                        ));
                    }
                };
            }
            "--ambiguous-base" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--ambiguous-base requires `skip` or `reject`".to_string())?;
                config.ambiguous_base_policy = match value.as_str() {
                    "skip" => AmbiguousBasePolicy::Skip,
                    "reject" => AmbiguousBasePolicy::Reject,
                    other => {
                        return Err(format!(
                            "unsupported --ambiguous-base `{other}`; expected `skip` or `reject`"
                        ));
                    }
                };
            }
            "--min-count" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--min-count requires an integer".to_string())?;
                config.min_count = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-count `{value}`"))?;
            }
            "--max-record-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-record-bytes requires an integer".to_string())?;
                limits.max_record_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-record-bytes `{value}`"))?;
            }
            "--max-distinct-kmers" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-distinct-kmers requires an integer".to_string())?;
                limits.max_distinct_kmers = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-distinct-kmers `{value}`"))?;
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
        tsv,
        path,
    }))
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let result = match args.path.as_deref() {
        None | Some("-") => {
            let stdin = io::stdin();
            count_kmers(stdin.lock(), &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            count_kmers(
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

    let stdout = io::stdout();
    let mut writer = BufWriter::with_capacity(256 * 1024, stdout.lock());
    if args.tsv {
        for entry in &result.kmers {
            writeln!(writer, "{}\t{}", entry.kmer, entry.count)
                .map_err(|e| (1, format!("write failed: {e}")))?;
        }
    } else {
        writer
            .write_all(&result.to_canonical_json())
            .and_then(|()| writer.write_all(b"\n"))
            .map_err(|e| (1, format!("write failed: {e}")))?;
    }
    writer
        .flush()
        .map_err(|e| (1, format!("flush failed: {e}")))?;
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

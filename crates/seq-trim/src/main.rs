//! Native CLI for `moonwater.seq-trim`.
//!
//! Stream-trims plain-text FASTQ records to stdout so it composes directly
//! with `moonwater-seq-qual`, `moonwater-seq-stats`, `moonwater-seq-kmer`,
//! `moonwater-seq-filter`, `moonwater-seq-revcomp`, or any standard pipe.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_seq_trim::{trim_reads, Config, Error, Limits, QualityTrimMode, UmiReadEnd};

const USAGE: &str = "\
Usage: moonwater-seq-trim --phred-offset <33|64> [OPTIONS] [FILE]

Explicit, deterministic plain-text FASTQ trimmer with zero hidden heuristics.
Reads from stdin when FILE is omitted or `-`; writes trimmed FASTQ to stdout.

Scientific configuration:
  --phred-offset <33|64>        Required Phred ASCII offset (never auto-guessed)
  --umi-length <N>              Inline UMI length 0..=64 (default: 0, off)
  --umi-skip <N>                Spacer bases skipped interior to UMI 0..=64 (default: 0)
  --umi-read-end <5prime|3prime> Read end for inline UMI extraction (default: 5prime)
  --umi-header-separator <STR>  Header separator before extracted UMI (default: _)
  --trim-left <N>               Fixed 5' bases to crop (default: 0)
  --trim-right <N>              Fixed 3' bases to crop (default: 0)
  --poly-g-min-len <N>          Optional two-color 3' poly-G tail min length >= 1 (default: off)
  --poly-g-max-mismatches <N>   Max non-G bases inside trimmed 3' poly-G tail (default: 0)
  --adapter-3-prime <SEQ>       Optional 3' adapter sequence (A/C/G/T/U/N)
  --adapter-min-overlap <N>     Min 3' suffix-prefix overlap >= 1 (default: 5)
  --adapter-max-edits <N>       Max Levenshtein edits for Myers 3' adapter matching 0..=63 (default: 0)
  --quality-trim-mode <MODE>    none | tail_threshold | mott (default: none)
  --quality-threshold <Q>       Phred quality threshold 0..=93 (default: 20)
  --trim-5-prime-quality        Also trim 5' bases < threshold (tail_threshold only)
  --min-length <N>              Minimum trimmed read length to retain (default: 1)

Execution settings (never change scientific results):
  --max-record-bytes <BYTES>    Maximum bytes per FASTQ record (default: 1073741824)
  --max-records <COUNT>         Maximum FASTQ records processed (default: 50000000)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)
  --report-stderr               Print read/kept/dropped/bases counts to stderr
  -h, --help                    Show this help text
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
    let mut phred_offset: Option<u8> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;
    let mut report_stderr = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "--trim-5-prime-quality" => config.trim_5_prime_quality = true,
            "--phred-offset" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--phred-offset requires `33` or `64`".to_string())?;
                let parsed = value
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --phred-offset `{value}`"))?;
                phred_offset = Some(parsed);
            }
            "--umi-length" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--umi-length requires an integer 0..=64".to_string())?;
                config.umi_length = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --umi-length `{value}`"))?;
            }
            "--umi-skip" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--umi-skip requires an integer 0..=64".to_string())?;
                config.umi_skip = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --umi-skip `{value}`"))?;
            }
            "--umi-read-end" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--umi-read-end requires `5prime` or `3prime`".to_string())?;
                config.umi_read_end = match value.as_str() {
                    "5prime" => UmiReadEnd::FivePrime,
                    "3prime" => UmiReadEnd::ThreePrime,
                    other => {
                        return Err(format!(
                            "unsupported --umi-read-end `{other}`; expected `5prime` or `3prime`"
                        ));
                    }
                };
            }
            "--umi-header-separator" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--umi-header-separator requires a string".to_string())?;
                config.umi_header_separator = value;
            }
            "--trim-left" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--trim-left requires an integer".to_string())?;
                config.trim_left = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --trim-left `{value}`"))?;
            }
            "--trim-right" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--trim-right requires an integer".to_string())?;
                config.trim_right = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --trim-right `{value}`"))?;
            }
            "--poly-g-min-len" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--poly-g-min-len requires an integer >= 1".to_string())?;
                config.poly_g_min_len = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --poly-g-min-len `{value}`"))?,
                );
            }
            "--poly-g-max-mismatches" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--poly-g-max-mismatches requires an integer".to_string())?;
                config.poly_g_max_mismatches = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --poly-g-max-mismatches `{value}`"))?;
            }
            "--adapter-3-prime" => {
                let value = iter.next().ok_or_else(|| {
                    "--adapter-3-prime requires a nucleotide sequence".to_string()
                })?;
                config.adapter_3_prime = Some(value);
            }
            "--adapter-min-overlap" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--adapter-min-overlap requires an integer >= 1".to_string())?;
                config.adapter_min_overlap = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --adapter-min-overlap `{value}`"))?;
            }
            "--adapter-max-edits" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--adapter-max-edits requires an integer 0..=63".to_string())?;
                config.adapter_max_edits = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --adapter-max-edits `{value}`"))?;
            }
            "--quality-trim-mode" => {
                let value = iter.next().ok_or_else(|| {
                    "--quality-trim-mode requires `none`, `tail_threshold`, or `mott`".to_string()
                })?;
                config.quality_trim_mode = match value.as_str() {
                    "none" => QualityTrimMode::None,
                    "tail_threshold" => QualityTrimMode::TailThreshold,
                    "mott" => QualityTrimMode::Mott,
                    other => {
                        return Err(format!(
                            "unsupported --quality-trim-mode `{other}`; expected `none`, `tail_threshold`, or `mott`"
                        ));
                    }
                };
            }
            "--quality-threshold" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--quality-threshold requires an integer 0..=93".to_string())?;
                config.quality_threshold = value
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --quality-threshold `{value}`"))?;
            }
            "--min-length" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--min-length requires an integer".to_string())?;
                config.min_length = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-length `{value}`"))?;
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

    config.phred_offset =
        phred_offset.ok_or_else(|| "missing required `--phred-offset <33|64>`".to_string())?;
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
            trim_reads(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (2, format!("failed to open `{file_path}`: {e}")))?;
            trim_reads(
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
        eprintln!(
            "read={} kept={} dropped={} bases_read={} bases_kept={}",
            report.records_read,
            report.records_kept,
            report.records_dropped,
            report.bases_read,
            report.bases_kept
        );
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

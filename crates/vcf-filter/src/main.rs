//! Native CLI for `moonwater.vcf-filter`.
//!
//! Stream-filters plain-text VCF 4.x records to stdout so it composes directly
//! with `moonwater-vcf-stats` or any standard bioinformatics pipe.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_vcf_filter::{
    filter_vcf, Config, Error, Limits, MissingFormatPolicy, MissingQualPolicy, VariantType,
};
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;

const USAGE: &str = "\
Usage: moonwater-vcf-filter [OPTIONS] [FILE]

Stream-filters plain-text VCF 4.x records by exact FILTER, biallelic status,
strict site variant type, arbitrary-precision decimal QUAL, missing-QUAL policy,
exact chromosome name, and optional somatic FORMAT/AF and FORMAT/AD thresholds.
Reads from stdin when FILE is omitted or `-`; writes validated filtered VCF 4.x
to stdout.

Scientific configuration:
  --pass-only                         Keep only records where FILTER == PASS
  --biallelic-only                    Keep only records with 1 non-`.` ALT allele
  --variant-type <all|snp|indel|mnp|other>
                                      Strict/pure site variant class (default: all)
  --min-qual <N>                      Exact inclusive minimum QUAL (0..=1000000000, default: 0)
  --missing-qual <keep|drop>          Policy when QUAL == `.` (default: keep)
  --chrom <NAME>                      Exact case-sensitive CHROM filter (default: all)
  --sample-index <N>                  0-based sample index for somatic FORMAT filters (default: 0)
  --min-vaf <DEC>                     Exact inclusive minimum FORMAT/AF or AD VAF in [0, 1]
  --max-vaf <DEC>                     Exact inclusive maximum FORMAT/AF or AD VAF in [0, 1]
  --min-alt-reads <N>                 Exact inclusive minimum FORMAT/AD alt count (default: 0)
  --missing-format <drop|keep>        Policy when required FORMAT/AF or AD is missing (default: drop)

Execution settings (never change scientific results):
  --max-line-bytes <BYTES>            Maximum bytes per line (default: 1048576)
  --max-records <N>                   Maximum variant records (default: 50000000)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)
  --report-stderr                     Print read/kept/dropped record counts to stderr
  -h, --help                          Show this help text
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
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;
    let mut report_stderr = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--pass-only" => config.pass_only = true,
            "--biallelic-only" => config.biallelic_only = true,
            "--report-stderr" => report_stderr = true,
            "--variant-type" => {
                let value = iter.next().ok_or_else(|| {
                    "--variant-type requires `all`, `snp`, `indel`, `mnp`, or `other`".to_string()
                })?;
                config.variant_type = match value.as_str() {
                    "all" => VariantType::All,
                    "snp" => VariantType::Snp,
                    "indel" => VariantType::Indel,
                    "mnp" => VariantType::Mnp,
                    "other" => VariantType::Other,
                    other => {
                        return Err(format!(
                            "unsupported --variant-type `{other}`; expected `all`, `snp`, `indel`, `mnp`, or `other`"
                        ));
                    }
                };
            }
            "--min-qual" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--min-qual requires a non-negative integer".to_string())?;
                config.min_qual = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-qual `{value}`"))?;
            }
            "--missing-qual" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--missing-qual requires `keep` or `drop`".to_string())?;
                config.missing_qual_policy = match value.as_str() {
                    "keep" => MissingQualPolicy::Keep,
                    "drop" => MissingQualPolicy::Drop,
                    other => {
                        return Err(format!(
                            "unsupported --missing-qual `{other}`; expected `keep` or `drop`"
                        ));
                    }
                };
            }
            "--chrom" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--chrom requires a chromosome name".to_string())?;
                config.chrom = value;
            }
            "--sample-index" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--sample-index requires a non-negative integer".to_string())?;
                config.sample_index = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --sample-index `{value}`"))?;
            }
            "--min-vaf" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--min-vaf requires a decimal in [0, 1]".to_string())?;
                config.min_vaf = value;
            }
            "--max-vaf" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-vaf requires a decimal in [0, 1]".to_string())?;
                config.max_vaf = value;
            }
            "--min-alt-reads" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--min-alt-reads requires a non-negative integer".to_string())?;
                config.min_alt_reads = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-alt-reads `{value}`"))?;
            }
            "--missing-format" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--missing-format requires `drop` or `keep`".to_string())?;
                config.missing_format_policy = match value.as_str() {
                    "drop" => MissingFormatPolicy::Drop,
                    "keep" => MissingFormatPolicy::Keep,
                    other => {
                        return Err(format!(
                            "unsupported --missing-format `{other}`; expected `drop` or `keep`"
                        ));
                    }
                };
            }
            "--max-line-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-line-bytes requires an integer".to_string())?;
                limits.max_line_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-line-bytes `{value}`"))?;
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
            filter_vcf(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            filter_vcf(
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
            Error::Io(_) => 1,
            Error::VcfIo(vcf_err) if vcf_err.kind() == VcfIoErrorKind::Io => 1,
            Error::VcfIo(_)
            | Error::InvalidQual { .. }
            | Error::MissingSample { .. }
            | Error::InvalidFormatValue { .. } => 2,
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!(
            "read={} kept={} dropped={}",
            report.records_read, report.records_kept, report.records_dropped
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

//! Native standalone CLI for `moonwater.vcf-normalize`.
//!
//! Normalizes a plain-text VCF 4.x variant stream (`-v`/`--variants`) against
//! an explicit plain-text FASTA reference (`-f`/`--reference`) using exact
//! Tan, Abecasis & Kang (2015) Algorithm 1 joint parsimony and left-alignment.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_vcf_normalize::{
    normalize_vcf, normalize_vcf_indexed, ChromMismatchPolicy, Config, Error, Limits,
    RefMismatchPolicy,
};

const USAGE: &str = "\
Usage: moonwater-vcf-normalize -v <VCF> -f <FASTA> [OPTIONS]

Deterministically normalizes plain-text VCF 4.x variants against an explicit
plain-text FASTA reference using exact Tan, Abecasis & Kang (2015) Algorithm 1
joint parsimony and left-alignment, with fail-closed REF verification and a
guardrail against silent chromosome-naming mismatches (chr1 vs 1, chrM vs MT).
Either -v or -f (but not both) may be `-` to read from stdin.

Required inputs:
  -v, --variants <PATH>          Plain-text VCF 4.x file (or `-` for stdin)
  -f, --reference <PATH>         Plain-text FASTA reference file (or `-` for stdin)

Scientific configuration:
  --ref-mismatch <POLICY>        reject | skip (default: reject)
  --chrom-mismatch <POLICY>      reject | ignore (default: reject)

Execution settings (never change scientific results):
  --reference-fai <PATH>         SAMtools .fai index for O(window)-RAM random access (requires file -f)
  --max-records <COUNT>          Maximum records per input stream (default: 50000000)
  --max-line-bytes <BYTES>       Maximum bytes per VCF input line (default: 1048576)
  --max-record-bytes <BYTES>     Maximum bytes per FASTA contig record (default: 1073741824)
  --max-reference-bytes <BYTES>  Maximum cumulative FASTA sequence bytes
  --report-stderr                Print reference/VCF normalization counts to stderr
  -h, --help                     Show this help text
";

struct CliArgs {
    variants_path: String,
    reference_path: String,
    reference_fai: Option<String>,
    config: Config,
    limits: Limits,
    report_stderr: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut variants_path: Option<String> = None;
    let mut reference_path: Option<String> = None;
    let mut reference_fai: Option<String> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut report_stderr = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "-v" | "--variants" => {
                if variants_path.is_some() {
                    return Err("duplicate -v/--variants option".to_string());
                }
                variants_path = Some(
                    iter.next()
                        .ok_or_else(|| "-v/--variants requires a file path or `-`".to_string())?,
                );
            }
            "-f" | "--reference" => {
                if reference_path.is_some() {
                    return Err("duplicate -f/--reference option".to_string());
                }
                reference_path = Some(
                    iter.next()
                        .ok_or_else(|| "-f/--reference requires a file path or `-`".to_string())?,
                );
            }
            "--reference-fai" => {
                if reference_fai.is_some() {
                    return Err("duplicate --reference-fai option".to_string());
                }
                reference_fai = Some(
                    iter.next()
                        .ok_or_else(|| "--reference-fai requires a .fai file path".to_string())?,
                );
            }
            "--ref-mismatch" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--ref-mismatch requires reject or skip".to_string())?;
                config.ref_mismatch_policy =
                    RefMismatchPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--chrom-mismatch" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--chrom-mismatch requires reject or ignore".to_string())?;
                config.chrom_mismatch_policy =
                    ChromMismatchPolicy::parse(&value).map_err(|e| e.to_string())?;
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
            "--max-record-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-record-bytes requires an integer".to_string())?;
                limits.max_record_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-record-bytes `{value}`"))?;
            }
            "--max-reference-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-reference-bytes requires an integer".to_string())?;
                limits.max_reference_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-reference-bytes `{value}`"))?;
            }
            other => {
                return Err(format!("unknown argument `{other}`"));
            }
        }
    }

    let variants_path =
        variants_path.ok_or_else(|| "missing required -v/--variants <PATH>".to_string())?;
    let reference_path =
        reference_path.ok_or_else(|| "missing required -f/--reference <PATH>".to_string())?;
    if variants_path == "-" && reference_path == "-" {
        return Err("at most one of -v or -f may read from stdin (`-`)".to_string());
    }
    if reference_fai.is_some() && reference_path == "-" {
        return Err(
            "--reference-fai requires a seekable -f/--reference file path, not stdin (`-`)"
                .to_string(),
        );
    }

    Ok(Some(CliArgs {
        variants_path,
        reference_path,
        reference_fai,
        config,
        limits,
        report_stderr,
    }))
}

fn open_input(path: &str) -> Result<Box<dyn BufRead>, (u8, String)> {
    if path == "-" {
        Ok(Box::new(BufReader::with_capacity(256 * 1024, io::stdin())))
    } else {
        let file = File::open(path).map_err(|e| (1, format!("failed to open `{path}`: {e}")))?;
        Ok(Box::new(BufReader::with_capacity(256 * 1024, file)))
    }
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let variants_reader = open_input(&args.variants_path)?;
    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let map_err = |err: Error| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::Io(_) => 1,
            Error::Fai(source) if source.is_io() => 1,
            Error::SeqIo(source) if source.kind() == moonwater_seqio::ErrorKind::Io => 1,
            Error::VcfIo(source) if source.kind() == moonwater_vcfio::ErrorKind::Io => 1,
            _ => 2,
        };
        (code, err.to_string())
    };

    let report = if let Some(fai_path) = &args.reference_fai {
        let fasta_file = File::open(&args.reference_path)
            .map_err(|e| (1, format!("failed to open `{}`: {e}", args.reference_path)))?;
        let fai_file =
            File::open(fai_path).map_err(|e| (1, format!("failed to open `{fai_path}`: {e}")))?;
        normalize_vcf_indexed(
            variants_reader,
            fasta_file,
            BufReader::with_capacity(64 * 1024, fai_file),
            writer,
            &args.config,
            &args.limits,
        )
        .map_err(map_err)?
    } else {
        let reference_reader = open_input(&args.reference_path)?;
        normalize_vcf(
            variants_reader,
            reference_reader,
            writer,
            &args.config,
            &args.limits,
        )
        .map_err(map_err)?
    };

    if args.report_stderr {
        eprintln!(
            "reference_contigs={} vcf_read={} vcf_emitted={} vcf_normalized={} vcf_skipped={}",
            report.reference_contigs,
            report.records_read,
            report.records_emitted,
            report.records_normalized,
            report.records_skipped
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

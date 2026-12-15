//! Native CLI for `moonwater.redact`.
//!
//! Deterministic, grammar-preserving non-cryptographic anonymizer for plain-text
//! FASTA, FASTQ, BED3+, and VCF 4.x bug reproducers.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bedio::ErrorKind as BedIoErrorKind;
use moonwater_redact::{
    redact, ChromPolicy, Config, CoordinateShift, Error, Format, InfoPolicy, Limits,
    QualitiesPolicy,
};
use moonwater_seqio::ErrorKind as SeqIoErrorKind;
use moonwater_vcfio::ErrorKind as VcfIoErrorKind;

const USAGE: &str = "\
Usage: moonwater-redact --format <fasta|fastq|bed|vcf> --seed <U64> [OPTIONS] [FILE]

Deterministic, grammar-preserving non-cryptographic anonymizer for plain-text
FASTA, FASTQ, BED3+, and VCF 4.x bug reproducers. Reads from stdin when FILE is
omitted or `-`; writes redacted plain-text output to stdout.

Notice: moonwater.redact is a non-cryptographic structural scrambler, NOT an
encryption tool or legal HIPAA Safe Harbor certification.

Required scientific configuration:
  --format <fasta|fastq|bed|vcf>      Explicit input/output format (never guessed)
  --seed <U64>                        Explicit unsigned 64-bit PRNG seed

Optional scientific configuration:
  --qualities <keep|scramble>         FASTQ quality policy (default: keep)
  --preserve-mate-suffix <true|false> Preserve /1 or /2 suffixes on FASTA/FASTQ IDs (default: true)
  --chrom-policy <keep|pseudonymize>  BED/VCF contig policy (default: keep)
  --coordinate-shift <random_offset|none>
                                      BED/VCF coordinate shift policy (default: random_offset)
  --info-policy <clear|preserve_shape>
                                      VCF INFO redaction policy (default: clear)

Execution settings (never change scientific results):
  --max-record-bytes <BYTES>          Max FASTA/FASTQ record bytes (default: 1073741824)
  --max-line-bytes <BYTES>            Max BED/VCF line bytes (default: 1048576)
  --max-records <N>                   Max records processed (default: 50000000)
  --report-stderr                     Print processed record count to stderr
  -h, --help                          Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    report_stderr: bool,
    path: Option<String>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut format: Option<Format> = None;
    let mut seed: Option<u64> = None;
    let mut qualities = QualitiesPolicy::Keep;
    let mut preserve_mate_suffix = true;
    let mut chrom_policy = ChromPolicy::Keep;
    let mut coordinate_shift = CoordinateShift::RandomOffset;
    let mut info_policy = InfoPolicy::Clear;
    let mut limits = Limits::default();
    let mut report_stderr = false;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "--format" => {
                let value = iter.next().ok_or_else(|| {
                    "--format requires `fasta`, `fastq`, `bed`, or `vcf`".to_string()
                })?;
                format = Some(Format::parse(&value).map_err(|e| e.to_string())?);
            }
            "--seed" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--seed requires an unsigned 64-bit integer".to_string())?;
                seed = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --seed `{value}`"))?,
                );
            }
            "--qualities" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--qualities requires `keep` or `scramble`".to_string())?;
                qualities = QualitiesPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--preserve-mate-suffix" => {
                let value = iter.next().ok_or_else(|| {
                    "--preserve-mate-suffix requires `true` or `false`".to_string()
                })?;
                preserve_mate_suffix = match value.as_str() {
                    "true" => true,
                    "false" => false,
                    other => {
                        return Err(format!(
                            "invalid --preserve-mate-suffix `{other}`; expected `true` or `false`"
                        ));
                    }
                };
            }
            "--chrom-policy" => {
                let value = iter.next().ok_or_else(|| {
                    "--chrom-policy requires `keep` or `pseudonymize`".to_string()
                })?;
                chrom_policy = ChromPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--coordinate-shift" => {
                let value = iter.next().ok_or_else(|| {
                    "--coordinate-shift requires `random_offset` or `none`".to_string()
                })?;
                coordinate_shift = CoordinateShift::parse(&value).map_err(|e| e.to_string())?;
            }
            "--info-policy" => {
                let value = iter.next().ok_or_else(|| {
                    "--info-policy requires `clear` or `preserve_shape`".to_string()
                })?;
                info_policy = InfoPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--max-record-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-record-bytes requires an integer".to_string())?;
                limits.max_record_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-record-bytes `{value}`"))?;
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

    let format = format
        .ok_or_else(|| "missing required option `--format <fasta|fastq|bed|vcf>`".to_string())?;
    let seed = seed.ok_or_else(|| "missing required option `--seed <U64>`".to_string())?;

    Ok(Some(CliArgs {
        config: Config {
            format,
            seed,
            qualities,
            preserve_mate_suffix,
            chrom_policy,
            coordinate_shift,
            info_policy,
        },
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
            redact(stdin.lock(), writer, &args.config, &args.limits)
        }
        Some(file_path) => {
            let file = File::open(file_path)
                .map_err(|e| (1, format!("failed to open `{file_path}`: {e}")))?;
            redact(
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
            Error::SeqIo(e) if matches!(e.kind(), SeqIoErrorKind::Io) => 1,
            Error::BedIo(e) if matches!(e.kind(), BedIoErrorKind::Io) => 1,
            Error::VcfIo(e) if matches!(e.kind(), VcfIoErrorKind::Io) => 1,
            Error::SeqIo(_) | Error::BedIo(_) | Error::VcfIo(_) => 2,
            Error::TooManyRecords { .. } | Error::CoordinateOverflow { .. } => 4,
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!("records={}", report.records_processed);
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

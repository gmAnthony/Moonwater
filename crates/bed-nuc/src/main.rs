//! Native standalone CLI for `moonwater.bed-nuc`.
//!
//! Profiles exact nucleotide composition of plain-text BED3+ intervals
//! (`--intervals`) against a plain-text FASTA reference (`--reference`),
//! emitting headerless BED3+ TSV with 10 appended columns on stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_bed_nuc::{
    profile_intervals, profile_intervals_indexed, ChromMismatchPolicy, Config, Error,
    GcDenominator, Limits,
};

const USAGE: &str = "\
Usage: moonwater-bed-nuc --intervals <BED> --reference <FASTA> [OPTIONS]

Profiles exact per-interval nucleotide composition (AT/GC fractions via exact
u128 round-half-to-even arithmetic, A/C/G/T/N/other base counts, soft-masked
lowercase repeat count, and sequence length) for plain-text BED3+ intervals
against a plain-text FASTA reference. Either --intervals or --reference (but
not both) may be `-` to read from stdin.

Required inputs:
  -b, --intervals <PATH>         Input BED3+ intervals file (or `-` for stdin)
  -f, --reference <PATH>         Reference FASTA file (or `-` for stdin)

Scientific configuration:
  --gc-denominator <MODE>        total | acgt (default: total)
  --chrom-mismatch-policy <POL>  reject | ignore (default: reject)

Execution settings (never change scientific results):
  --reference-fai <PATH>         SAMtools .fai index for O(1)-RAM random access (requires file -f)
  --max-input-bytes <BYTES>      Maximum input bytes per port / combined
  --max-output-bytes <BYTES>     Maximum output bytes (default: 1073741824)
  --max-line-bytes <BYTES>       Maximum bytes per BED line (default: 1048576)
  --max-record-bytes <BYTES>     Maximum bytes per FASTA contig (default: 1073741824)
  --max-records <COUNT>          Maximum records per input stream (default: 50000000)
  --report-stderr                Print reference/interval/base summary to stderr
  -h, --help                     Show this help text
";

struct CliArgs {
    intervals_path: String,
    reference_path: String,
    reference_fai: Option<String>,
    config: Config,
    limits: Limits,
    report_stderr: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut intervals_path: Option<String> = None;
    let mut reference_path: Option<String> = None;
    let mut reference_fai: Option<String> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut report_stderr = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "-b" | "--intervals" => {
                if intervals_path.is_some() {
                    return Err("duplicate -b/--intervals option".to_string());
                }
                intervals_path = Some(
                    iter.next()
                        .ok_or_else(|| "-b/--intervals requires a file path or `-`".to_string())?,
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
            "--gc-denominator" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--gc-denominator requires `total` or `acgt`".to_string())?;
                config.gc_denominator = GcDenominator::parse(&value).map_err(|e| e.to_string())?;
            }
            "--chrom-mismatch-policy" | "--chrom-mismatch" => {
                let value = iter.next().ok_or_else(|| {
                    "--chrom-mismatch-policy requires `reject` or `ignore`".to_string()
                })?;
                config.chrom_mismatch_policy =
                    ChromMismatchPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--max-input-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-input-bytes requires an integer".to_string())?;
                limits.max_input_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-input-bytes `{value}`"))?;
            }
            "--max-output-bytes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-output-bytes requires an integer".to_string())?;
                limits.max_output_bytes = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-output-bytes `{value}`"))?;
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
            "--max-records" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                limits.max_records = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{value}`"))?;
            }
            other => {
                return Err(format!("unknown argument `{other}`"));
            }
        }
    }

    let intervals_path =
        intervals_path.ok_or_else(|| "missing required -b/--intervals <PATH>".to_string())?;
    let reference_path =
        reference_path.ok_or_else(|| "missing required -f/--reference <PATH>".to_string())?;
    if intervals_path == "-" && reference_path == "-" {
        return Err(
            "at most one of --intervals or --reference may read from stdin (`-`)".to_string(),
        );
    }
    if reference_fai.is_some() && reference_path == "-" {
        return Err(
            "--reference-fai requires a seekable -f/--reference file path, not stdin (`-`)"
                .to_string(),
        );
    }

    Ok(Some(CliArgs {
        intervals_path,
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

    let intervals_reader = open_input(&args.intervals_path)?;
    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let map_err = |err: Error| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            e if e.is_io() => 1,
            _ => 2,
        };
        (code, err.to_string())
    };

    let report = if let Some(fai_path) = &args.reference_fai {
        let fasta_file = File::open(&args.reference_path)
            .map_err(|e| (1, format!("failed to open `{}`: {e}", args.reference_path)))?;
        let fai_file =
            File::open(fai_path).map_err(|e| (1, format!("failed to open `{fai_path}`: {e}")))?;
        profile_intervals_indexed(
            intervals_reader,
            fasta_file,
            BufReader::with_capacity(64 * 1024, fai_file),
            writer,
            &args.config,
            &args.limits,
        )
        .map_err(map_err)?
    } else {
        let reference_reader = open_input(&args.reference_path)?;
        profile_intervals(
            intervals_reader,
            reference_reader,
            writer,
            &args.config,
            &args.limits,
        )
        .map_err(map_err)?
    };

    if args.report_stderr {
        eprintln!(
            "reference_contigs={} intervals_read={} emitted_records={} total_bases={}",
            report.reference_contigs,
            report.intervals_read,
            report.emitted_records,
            report.total_bases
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

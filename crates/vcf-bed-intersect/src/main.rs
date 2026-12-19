//! Native standalone CLI for `moonwater.vcf-bed-intersect`.
//!
//! Filters a plain-text VCF 4.x variant stream (`--variants`/`-v`) against
//! unsorted plain-text BED3+ intervals (`--regions`/`-r`) and writes verbatim
//! VCF 4.x to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter};
use std::process::ExitCode;

use moonwater_vcf_bed_intersect::{
    intersect_vcf_bed, ChromMismatchPolicy, Config, Error, Limits, Mode,
};

const USAGE: &str = "\
Usage: moonwater-vcf-bed-intersect -v <VCF> -r <BED> [OPTIONS]

Deterministically filters plain-text VCF 4.x variants against unsorted
plain-text BED3+ intervals using exact VCF REF-span coordinate overlap, with
a guardrail against silent chromosome-naming mismatches (chr1 vs 1, chrM vs MT).
Either -v or -r (but not both) may be `-` to read from stdin.

Required inputs:
  -v, --variants <PATH>          Plain-text VCF 4.x file (or `-` for stdin)
  -r, --regions <PATH>           Plain-text BED3+ file (or `-` for stdin)

Scientific configuration:
  --mode <MODE>                  keep | exclude (default: keep)
  --chrom-mismatch <POLICY>      reject | ignore (default: reject)
  --use-sv-end                   Expand SV INFO/END spans and test VCF 4.x BND mate breakends (default: off)

Execution settings (never change scientific results):
  --max-records <COUNT>          Maximum records per input stream (default: 50000000)
  --max-line-bytes <BYTES>       Maximum bytes per input line (default: 1048576)
  --report-stderr                Print BED/VCF read/kept/dropped counts to stderr
  -h, --help                     Show this help text
";

struct CliArgs {
    variants_path: String,
    regions_path: String,
    config: Config,
    limits: Limits,
    report_stderr: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut variants_path: Option<String> = None;
    let mut regions_path: Option<String> = None;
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
            "-r" | "--regions" => {
                if regions_path.is_some() {
                    return Err("duplicate -r/--regions option".to_string());
                }
                regions_path = Some(
                    iter.next()
                        .ok_or_else(|| "-r/--regions requires a file path or `-`".to_string())?,
                );
            }
            "--mode" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--mode requires keep or exclude".to_string())?;
                config.mode = Mode::parse(&value).map_err(|e| e.to_string())?;
            }
            "--chrom-mismatch" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--chrom-mismatch requires reject or ignore".to_string())?;
                config.chrom_mismatch_policy =
                    ChromMismatchPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--use-sv-end" => {
                config.use_sv_end = true;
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
            other => {
                return Err(format!("unknown argument `{other}`"));
            }
        }
    }

    let variants_path =
        variants_path.ok_or_else(|| "missing required -v/--variants <PATH>".to_string())?;
    let regions_path =
        regions_path.ok_or_else(|| "missing required -r/--regions <PATH>".to_string())?;
    if variants_path == "-" && regions_path == "-" {
        return Err("at most one of -v or -r may read from stdin (`-`)".to_string());
    }

    Ok(Some(CliArgs {
        variants_path,
        regions_path,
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
    let regions_reader = open_input(&args.regions_path)?;
    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let report = intersect_vcf_bed(
        variants_reader,
        regions_reader,
        writer,
        &args.config,
        &args.limits,
    )
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            Error::Io(_) => 1,
            Error::BedIo(source) if source.kind() == moonwater_bedio::ErrorKind::Io => 1,
            Error::VcfIo(source) if source.kind() == moonwater_vcfio::ErrorKind::Io => 1,
            Error::BedIo(_) | Error::VcfIo(_) | Error::ChromNamingMismatch { .. } => 2,
            Error::Overflow => 4,
        };
        (code, err.to_string())
    })?;

    if args.report_stderr {
        eprintln!(
            "bed_records={} vcf_read={} vcf_kept={} vcf_dropped={}",
            report.bed_records,
            report.vcf_records_read,
            report.vcf_records_kept,
            report.vcf_records_dropped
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

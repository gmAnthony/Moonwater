//! Native CLI for `moonwater.allele-concordance`.
//!
//! Compares two `moonwater.bam-allele-counts.summary` JSON reports across a
//! fingerprinting SNP panel and emits a canonical LOH-aware concordance JSON
//! summary to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_allele_concordance::{compare_allele_counts, Config, Error, Limits};

const USAGE: &str = "\
Usage: moonwater-allele-concordance [OPTIONS] <SAMPLE_A_JSON> <SAMPLE_B_JSON>

Compares two moonwater.bam-allele-counts.summary JSON files across shared
biallelic fingerprinting SNP sites and emits a deterministic LOH-aware
Tumor-Normal sample identity concordance JSON summary to stdout.

Scientific configuration:
  --min-depth <N>                  Minimum depth in both samples (default: 20)
  --hom-ref-max-af <DEC>           Max AF for HomRef 0/0 (default: 0.10)
  --het-min-af <DEC>               Min AF for Het 0/1 (default: 0.25)
  --het-max-af <DEC>               Max AF for Het 0/1 (default: 0.75)
  --hom-alt-min-af <DEC>           Min AF for HomAlt 1/1 (default: 0.90)
  --min-informative-sites <N>      Minimum informative sites for verdict (default: 10)
  --min-concordance <DEC>          Minimum LOH-aware concordance for matched (default: 0.90)
  --max-opposite-hom-sites <N>     Maximum opposite-homozygote sites for matched (default: 0)

Execution settings (never change scientific results):
  --max-input-bytes <BYTES>        Maximum input JSON bytes per sample (default: 67108864)
  --max-sites <N>                  Maximum sites per sample (default: 1000000)
  -h, --help                       Show this help text
";

struct CliArgs {
    config: Config,
    limits: Limits,
    sample_a: String,
    sample_b: String,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut positional: Vec<String> = Vec::new();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--min-depth" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--min-depth requires an integer".to_string())?;
                config.min_depth = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-depth `{v}`"))?;
            }
            "--hom-ref-max-af" => {
                config.hom_ref_max_af = iter
                    .next()
                    .ok_or_else(|| "--hom-ref-max-af requires a decimal in [0, 1]".to_string())?;
            }
            "--het-min-af" => {
                config.het_min_af = iter
                    .next()
                    .ok_or_else(|| "--het-min-af requires a decimal in [0, 1]".to_string())?;
            }
            "--het-max-af" => {
                config.het_max_af = iter
                    .next()
                    .ok_or_else(|| "--het-max-af requires a decimal in [0, 1]".to_string())?;
            }
            "--hom-alt-min-af" => {
                config.hom_alt_min_af = iter
                    .next()
                    .ok_or_else(|| "--hom-alt-min-af requires a decimal in [0, 1]".to_string())?;
            }
            "--min-informative-sites" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--min-informative-sites requires an integer".to_string())?;
                config.min_informative_sites = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-informative-sites `{v}`"))?;
            }
            "--min-concordance" => {
                config.min_concordance = iter
                    .next()
                    .ok_or_else(|| "--min-concordance requires a decimal in [0, 1]".to_string())?;
            }
            "--max-opposite-hom-sites" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--max-opposite-hom-sites requires an integer".to_string())?;
                config.max_opposite_hom_sites = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-opposite-hom-sites `{v}`"))?;
            }
            "--max-input-bytes" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--max-input-bytes requires an integer".to_string())?;
                limits.max_input_bytes = v
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-input-bytes `{v}`"))?;
            }
            "--max-sites" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--max-sites requires an integer".to_string())?;
                limits.max_sites = v
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-sites `{v}`"))?;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            path => positional.push(path.to_string()),
        }
    }

    if positional.len() != 2 {
        return Err(
            "expected exactly two positional input files: <SAMPLE_A_JSON> <SAMPLE_B_JSON>"
                .to_string(),
        );
    }
    config.validate().map_err(|e| e.to_string())?;

    let sample_b = positional.pop().unwrap();
    let sample_a = positional.pop().unwrap();
    Ok(Some(CliArgs {
        config,
        limits,
        sample_a,
        sample_b,
    }))
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let file_a = File::open(&args.sample_a)
        .map_err(|e| (1, format!("failed to open `{}`: {e}", args.sample_a)))?;
    let file_b = File::open(&args.sample_b)
        .map_err(|e| (1, format!("failed to open `{}`: {e}", args.sample_b)))?;

    let summary = compare_allele_counts(
        BufReader::with_capacity(64 * 1024, file_a),
        BufReader::with_capacity(64 * 1024, file_b),
        &args.config,
        &args.limits,
    )
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            Error::LimitExceeded { .. } => 4,
            Error::Io(_) => 1,
            Error::InvalidInput { .. } | Error::ChromMismatch { .. } => 2,
        };
        (code, err.to_string())
    })?;

    let json = summary.to_canonical_json();
    let stdout = io::stdout();
    let mut handle = stdout.lock();
    handle
        .write_all(json.as_bytes())
        .map_err(|e| (1, format!("I/O error writing stdout: {e}")))?;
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

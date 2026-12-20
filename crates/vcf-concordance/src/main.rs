//! Native standalone CLI for `moonwater.vcf-concordance`.
//!
//! Compares two plain-text VCF 4.x callsets (`--truth`/`-t` and `--query`/`-q`)
//! and writes exact canonical JSON (or human summary) to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::process::ExitCode;

use moonwater_vcf_concordance::{
    compare_vcf, ChromMismatchPolicy, Config, Error, Limits, MatchMode,
};

const USAGE: &str = "\
Usage: moonwater-vcf-concordance -t <TRUTH.vcf> -q <QUERY.vcf> [OPTIONS]

Computes exact allele-level or site-level VCF 4.x variant and single-sample
genotype concordance between two plain-text VCF 4.x callsets.
Either -t or -q (but not both) may be `-` to read from stdin.

Note: This is exact coordinate/allele and genotype set comparison, NOT a
haplotype-graph benchmarking engine (normalize indels first with
moonwater.vcf-normalize).

Required inputs:
  -t, --truth <PATH>              Plain-text truth VCF 4.x file (or `-` for stdin)
  -q, --query <PATH>              Plain-text query VCF 4.x file (or `-` for stdin)

Scientific configuration:
  --match-mode <MODE>             exact_allele | site_pos (default: exact_allele)
  --pass-only                     Ignore records with FILTER != PASS (default: false)
  --no-genotypes                  Skip genotype comparison (compareGenotypes=false)
  --sample-index <INDEX>          0-based sample column index (default: 0)
  --phase-sensitive               Require matching phase separator and allele order
  --chrom-mismatch <POLICY>       reject | ignore (default: reject)
  --assume-sorted                 Stream O(L_max + K_pos + C) merge-join on ASCII (CHROM, POS)-sorted VCFs

Execution settings (never change scientific results):
  --max-records <COUNT>           Maximum records per input port (default: 50000000)
  --max-line-bytes <BYTES>        Maximum bytes per input line (default: 1048576)
  --human                         Print a human-readable summary instead of canonical JSON
  -h, --help                      Show this help text
";

struct CliArgs {
    truth_path: String,
    query_path: String,
    config: Config,
    limits: Limits,
    human: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut truth_path: Option<String> = None;
    let mut query_path: Option<String> = None;
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut human = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--human" => human = true,
            "-t" | "--truth" => {
                if truth_path.is_some() {
                    return Err("duplicate -t/--truth option".to_string());
                }
                truth_path = Some(
                    iter.next()
                        .ok_or_else(|| "-t/--truth requires a file path or `-`".to_string())?,
                );
            }
            "-q" | "--query" => {
                if query_path.is_some() {
                    return Err("duplicate -q/--query option".to_string());
                }
                query_path = Some(
                    iter.next()
                        .ok_or_else(|| "-q/--query requires a file path or `-`".to_string())?,
                );
            }
            "--match-mode" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--match-mode requires exact_allele or site_pos".to_string())?;
                config.match_mode = MatchMode::parse(&value).map_err(|e| e.to_string())?;
            }
            "--pass-only" => config.pass_only = true,
            "--no-genotypes" => config.compare_genotypes = false,
            "--compare-genotypes" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--compare-genotypes requires true or false".to_string())?;
                config.compare_genotypes = match value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(format!("invalid --compare-genotypes `{value}`")),
                };
            }
            "--sample-index" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--sample-index requires a non-negative integer".to_string())?;
                config.sample_index = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --sample-index `{value}`"))?;
            }
            "--phase-sensitive" => config.phase_sensitive = true,
            "--chrom-mismatch" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--chrom-mismatch requires reject or ignore".to_string())?;
                config.chrom_mismatch_policy =
                    ChromMismatchPolicy::parse(&value).map_err(|e| e.to_string())?;
            }
            "--assume-sorted" => config.assume_sorted = true,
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

    let truth_path = truth_path.ok_or_else(|| "missing required -t/--truth <PATH>".to_string())?;
    let query_path = query_path.ok_or_else(|| "missing required -q/--query <PATH>".to_string())?;
    if truth_path == "-" && query_path == "-" {
        return Err("at most one of -t or -q may read from stdin (`-`)".to_string());
    }

    Ok(Some(CliArgs {
        truth_path,
        query_path,
        config,
        limits,
        human,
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

fn format_opt_rate(rate: Option<f64>) -> String {
    match rate {
        Some(v) => format!("{v:.6}"),
        None => "null".to_string(),
    }
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let truth_reader = open_input(&args.truth_path)?;
    let query_reader = open_input(&args.query_path)?;

    let report =
        compare_vcf(truth_reader, query_reader, &args.config, &args.limits).map_err(|err| {
            let code = match &err {
                Error::InvalidConfig(_) => 3,
                e if e.is_limit() => 4,
                Error::VcfIo { source, .. } if source.kind() == moonwater_vcfio::ErrorKind::Io => 1,
                Error::VcfIo { .. }
                | Error::MissingSample { .. }
                | Error::ChromNamingMismatch { .. }
                | Error::UnsortedInput { .. } => 2,
                Error::Overflow => 4,
            };
            (code, err.to_string())
        })?;

    let stdout = io::stdout();
    let mut handle = stdout.lock();
    if args.human {
        writeln!(handle, "match_mode:      {}", report.match_mode.as_str())
            .and_then(|()| writeln!(handle, "truth_count:     {}", report.truth_count))
            .and_then(|()| writeln!(handle, "query_count:     {}", report.query_count))
            .and_then(|()| writeln!(handle, "true_positives:  {}", report.true_positives))
            .and_then(|()| writeln!(handle, "false_positives: {}", report.false_positives))
            .and_then(|()| writeln!(handle, "false_negatives: {}", report.false_negatives))
            .and_then(|()| {
                writeln!(
                    handle,
                    "precision:       {}",
                    format_opt_rate(report.precision())
                )
            })
            .and_then(|()| {
                writeln!(
                    handle,
                    "recall:          {}",
                    format_opt_rate(report.recall())
                )
            })
            .and_then(|()| writeln!(handle, "f1:              {}", format_opt_rate(report.f1())))
            .and_then(|()| match &report.genotype_stats {
                None => writeln!(handle, "genotype_stats:  disabled"),
                Some(gt) => writeln!(
                    handle,
                    "genotype_stats:  compared={} concordant={} discordant={} missing={} rate={}",
                    gt.compared,
                    gt.concordant,
                    gt.discordant,
                    gt.missing,
                    format_opt_rate(gt.concordance_rate()),
                ),
            })
            .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
    } else {
        handle
            .write_all(&report.to_canonical_json_line())
            .and_then(|()| handle.flush())
            .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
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

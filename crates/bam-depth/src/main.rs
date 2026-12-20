//! Standalone CLI binary for `moonwater-bam-depth` (`moonwater.bam-depth` v0.1.0).
//!
//! Computes exact per-base BAM coverage depth across BED3+ targets and emits
//! canonical JSON to stdout (matching `specs/tools/bam-depth-v1.md`).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_depth::{
    compute_depth, ChromMismatchPolicy, Config, Error, Limits, DEFAULT_MAX_DECOMPRESSED_BYTES,
    DEFAULT_MAX_TOTAL_TARGET_BASES,
};

const USAGE: &str = "\
Usage: moonwater-bam-depth -a <BAM> -t <TARGETS.BED> [OPTIONS]

Exact streaming read-only SAMv1 §4.2 BAM per-base target coverage depth microtool
(ADR-0012 Option 2A). Reads a BGZF/gzip BAM file (-a/--alignments, or `-` for stdin)
and a plain-text BED3+ target file (-t/--targets, or `-` for stdin) and writes
exact canonical JSON depth statistics to stdout.

Required inputs:
  -a, --alignments <PATH>            BGZF/gzip SAMv1 BAM file (`-` for stdin)
  -t, --targets <PATH>               Plain-text BED3+ target file (`-` for stdin)

Scientific options:
  --min-mapq <0..=255>               Minimum mapping quality (default: 0; excludes 255 when > 0)
  --include-non-primary              Include secondary/QC-fail/duplicate/supplementary reads (primaryOnly=false)
  --count-deletions                  Count CIGAR D deletion bases as covered (like samtools depth -J)
  --depth-thresholds <K1,K2,...>     Comma-separated strictly ascending thresholds (default: 1,10,20,30)
  --chrom-mismatch <reject|ignore>   Chromosome naming mismatch guardrail (default: reject)
  --require-bgzf-eof                 Fail closed (exit 2) if 28-byte BGZF EOF marker is absent

Execution limits (never alter valid scientific output):
  --max-decompressed-bytes <BYTES>   Maximum decompressed BAM bytes (default: 4294967296)
  --max-total-target-bases <BASES>   Maximum total BED target bases (default: 33554432)
  --max-line-bytes <BYTES>           Maximum single BED line length (default: 1048576)
  --max-records <COUNT>              Maximum BED target count (default: 50000000)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

  -h, --help                         Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    alignments: PathBuf,
    targets: PathBuf,
    config: Config,
    limits: Limits,
}

fn parse_thresholds_csv(raw: &str) -> Result<Vec<u64>, String> {
    if raw.is_empty() {
        return Err("--depth-thresholds must be non-empty".to_string());
    }
    let mut out = Vec::new();
    for part in raw.split(',') {
        let v = part
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("invalid threshold `{part}` in --depth-thresholds"))?;
        out.push(v);
    }
    Ok(out)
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

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut alignments: Option<PathBuf> = None;
    let mut targets: Option<PathBuf> = None;
    let mut config = Config::default();
    let mut max_decompressed_bytes = DEFAULT_MAX_DECOMPRESSED_BYTES;
    let mut threads_spec = ThreadsSpec::Auto;
    let mut max_total_target_bases = DEFAULT_MAX_TOTAL_TARGET_BASES;
    let mut max_line_bytes = moonwater_bedio::Limits::DEFAULT_MAX_LINE_BYTES;
    let mut max_records = moonwater_bedio::Limits::DEFAULT_MAX_RECORDS;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "-a" | "--alignments" => {
                let val = args
                    .next()
                    .ok_or_else(|| format!("{arg} requires a file path"))?;
                if alignments.is_some() {
                    return Err("duplicate --alignments option".to_string());
                }
                alignments = Some(PathBuf::from(val));
            }
            "-t" | "--targets" => {
                let val = args
                    .next()
                    .ok_or_else(|| format!("{arg} requires a file path"))?;
                if targets.is_some() {
                    return Err("duplicate --targets option".to_string());
                }
                targets = Some(PathBuf::from(val));
            }
            "--min-mapq" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-mapq requires an integer in 0..=255".to_string())?;
                config.min_mapq = val
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --min-mapq `{val}` (expected 0..=255)"))?;
            }
            "--include-non-primary" => config.primary_only = false,
            "--count-deletions" => config.count_deletions = true,
            "--depth-thresholds" => {
                let val = args.next().ok_or_else(|| {
                    "--depth-thresholds requires comma-separated integers".to_string()
                })?;
                config.depth_thresholds = parse_thresholds_csv(&val)?;
            }
            "--chrom-mismatch" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--chrom-mismatch requires `reject` or `ignore`".to_string())?;
                config.chrom_mismatch_policy =
                    ChromMismatchPolicy::parse(&val).map_err(|e| e.to_string())?;
            }
            "--require-bgzf-eof" => config.require_bgzf_eof = true,
            "--include-panel-qc" => config.include_panel_qc = true,
            "--dropout-depth" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--dropout-depth requires a non-negative integer".to_string())?;
                config.dropout_depth = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --dropout-depth `{val}`"))?;
            }
            "--max-decompressed-bytes" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-decompressed-bytes requires an integer".to_string())?;
                max_decompressed_bytes = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-decompressed-bytes `{val}`"))?;
            }
            "--max-total-target-bases" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-total-target-bases requires an integer".to_string())?;
                max_total_target_bases = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-total-target-bases `{val}`"))?;
            }
            "--max-line-bytes" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-line-bytes requires an integer".to_string())?;
                max_line_bytes = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-line-bytes `{val}`"))?;
            }
            "--max-records" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-records requires an integer".to_string())?;
                max_records = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-records `{val}`"))?;
            }
            "--threads" => {
                let val = args.next().ok_or_else(|| {
                    "--threads requires a positive integer >= 1 or `auto`".to_string()
                })?;
                threads_spec = parse_threads_spec(&val)?;
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    let alignments =
        alignments.ok_or_else(|| "missing required -a/--alignments <BAM>".to_string())?;
    let targets = targets.ok_or_else(|| "missing required -t/--targets <BED>".to_string())?;
    if alignments.as_os_str() == "-" && targets.as_os_str() == "-" {
        return Err("cannot read both --alignments and --targets from stdin (`-`)".to_string());
    }
    config.validate().map_err(|e| e.to_string())?;

    let input_paths = [alignments.as_path(), targets.as_path()];
    let threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        alignments,
        targets,
        config,
        limits: Limits::new(
            max_decompressed_bytes,
            max_total_target_bases,
            max_line_bytes,
            max_records,
        )
        .with_threads(threads),
    }))
}

fn run() -> Result<(), Error> {
    let Some(cli) = parse_args().map_err(Error::InvalidConfig)? else {
        print!("{USAGE}");
        return Ok(());
    };

    let summary = if cli.alignments.as_os_str() == "-" {
        let targets_file = File::open(&cli.targets).map_err(Error::Io)?;
        let stdin = io::stdin();
        compute_depth(
            stdin.lock(),
            BufReader::with_capacity(256 * 1024, targets_file),
            &cli.config,
            &cli.limits,
        )?
    } else if cli.targets.as_os_str() == "-" {
        let bam_file = File::open(&cli.alignments).map_err(Error::Io)?;
        let stdin = io::stdin();
        compute_depth(
            BufReader::with_capacity(256 * 1024, bam_file),
            stdin.lock(),
            &cli.config,
            &cli.limits,
        )?
    } else {
        let bam_file = File::open(&cli.alignments).map_err(Error::Io)?;
        let targets_file = File::open(&cli.targets).map_err(Error::Io)?;
        compute_depth(
            BufReader::with_capacity(256 * 1024, bam_file),
            BufReader::with_capacity(256 * 1024, targets_file),
            &cli.config,
            &cli.limits,
        )?
    };

    let stdout = io::stdout();
    let mut out = stdout.lock();
    out.write_all(&summary.to_canonical_json_line())
        .map_err(Error::Io)?;
    out.flush().map_err(Error::Io)?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(err) => {
            eprintln!("moonwater-bam-depth: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

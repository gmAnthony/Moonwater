//! Standalone CLI binary for `moonwater-bam-chimeric` (`moonwater.bam-chimeric` v0.1.0).
//!
//! Extracts, canonicalizes, clusters, and gene-annotates chimeric split-read
//! breakpoints from a BGZF/gzip SAMv1 §4.2 BAM stream paired with BED3+ gene
//! intervals, emitting canonical JSON to stdout (`specs/tools/bam-chimeric-v1.md`).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_chimeric::{
    extract_chimeric, ChromMismatchPolicy, Config, Error, Limits, DEFAULT_MAX_DECOMPRESSED_BYTES,
    DEFAULT_MAX_UNIQUE_BREAKPOINTS,
};

const USAGE: &str = "\
Usage: moonwater-bam-chimeric -a <BAM> -g <GENES.BED> [OPTIONS]

Exact streaming read-only SAMv1 §4.2 BAM chimeric split-read & gene-fusion
breakpoint extractor (ADR-0018 Phase 2). Reads a BGZF/gzip BAM file
(-a/--alignments, or `-` for stdin) and a plain-text BED3+ gene/exon file
(-g/--genes, or `-` for stdin) and writes exact canonical JSON candidates
to stdout.

Required inputs:
  -a, --alignments <PATH>               BGZF/gzip SAMv1 BAM file (`-` for stdin)
  -g, --genes <PATH>                    Plain-text BED3+ gene/exon file (`-` for stdin)

Scientific options:
  --min-mapq <0..=255>                  Minimum MAPQ for primary & SA:Z partner (default: 20)
  --min-aligned-bases <N>               Minimum aligned M/=/X bases per segment (default: 25)
  --min-clip-bases <N>                  Minimum soft+hard clip bases per segment (default: 15)
  --cluster-distance <BP>               L_inf breakpoint clustering window in bp (default: 50)
  --min-supporting-reads <N>            Minimum supporting split reads per cluster (default: 2)
  --min-intrachrom-distance <BP>        Minimum same-chrom breakpoint distance (default: 10000)
  --no-same-gene-itd                    Exclude same-gene intrachromosomal ITD splits
  --preserve-orientation                Keep raw read 5'->3' orientation (canonicalizeOrientation=false)
  --include-non-primary                 Include secondary/QC-fail/duplicate/supplementary records
  --chrom-mismatch <reject|ignore>      Chromosome naming mismatch guardrail (default: reject)
  --require-bgzf-eof                    Fail closed (exit 2) if 28-byte BGZF EOF marker is absent

Execution limits (never alter valid scientific output):
  --max-decompressed-bytes <BYTES>      Maximum decompressed BAM bytes (default: 4294967296)
  --max-line-bytes <BYTES>              Maximum single BED line length (default: 1048576)
  --max-records <COUNT>                 Maximum BED gene record count (default: 50000000)
  --max-unique-breakpoints <COUNT>      Maximum distinct breakpoint pairs (default: 1000000)
  --threads <N>                         Explicit BGZF worker threads >= 1 (default: 1)

  -h, --help                            Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    alignments: PathBuf,
    genes: PathBuf,
    config: Config,
    limits: Limits,
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut alignments: Option<PathBuf> = None;
    let mut genes: Option<PathBuf> = None;
    let mut config = Config::default();
    let mut max_decompressed_bytes = DEFAULT_MAX_DECOMPRESSED_BYTES;
    let mut threads: usize = 1;
    let mut max_line_bytes = moonwater_bedio::Limits::DEFAULT_MAX_LINE_BYTES;
    let mut max_records = moonwater_bedio::Limits::DEFAULT_MAX_RECORDS;
    let mut max_unique_breakpoints = DEFAULT_MAX_UNIQUE_BREAKPOINTS;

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
            "-g" | "--genes" => {
                let val = args
                    .next()
                    .ok_or_else(|| format!("{arg} requires a file path"))?;
                if genes.is_some() {
                    return Err("duplicate --genes option".to_string());
                }
                genes = Some(PathBuf::from(val));
            }
            "--min-mapq" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-mapq requires an integer in 0..=255".to_string())?;
                config.min_mapq = val
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --min-mapq `{val}` (expected 0..=255)"))?;
            }
            "--min-aligned-bases" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-aligned-bases requires an integer >= 1".to_string())?;
                config.min_aligned_bases = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-aligned-bases `{val}`"))?;
            }
            "--min-clip-bases" => {
                let val = args.next().ok_or_else(|| {
                    "--min-clip-bases requires a non-negative integer".to_string()
                })?;
                config.min_clip_bases = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-clip-bases `{val}`"))?;
            }
            "--cluster-distance" => {
                let val = args.next().ok_or_else(|| {
                    "--cluster-distance requires a non-negative integer".to_string()
                })?;
                config.cluster_distance = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --cluster-distance `{val}`"))?;
            }
            "--min-supporting-reads" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-supporting-reads requires an integer >= 1".to_string())?;
                config.min_supporting_reads = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-supporting-reads `{val}`"))?;
            }
            "--min-intrachrom-distance" => {
                let val = args.next().ok_or_else(|| {
                    "--min-intrachrom-distance requires a non-negative integer".to_string()
                })?;
                config.min_intrachrom_distance = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-intrachrom-distance `{val}`"))?;
            }
            "--no-same-gene-itd" => config.allow_same_gene_itd = false,
            "--preserve-orientation" => config.canonicalize_orientation = false,
            "--include-non-primary" => config.primary_only = false,
            "--chrom-mismatch" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--chrom-mismatch requires `reject` or `ignore`".to_string())?;
                config.chrom_mismatch_policy =
                    ChromMismatchPolicy::parse(&val).map_err(|e| e.to_string())?;
            }
            "--require-bgzf-eof" => config.require_bgzf_eof = true,
            "--max-decompressed-bytes" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-decompressed-bytes requires an integer".to_string())?;
                max_decompressed_bytes = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-decompressed-bytes `{val}`"))?;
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
            "--max-unique-breakpoints" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-unique-breakpoints requires an integer".to_string())?;
                max_unique_breakpoints = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-unique-breakpoints `{val}`"))?;
            }
            "--threads" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--threads requires a positive integer >= 1".to_string())?;
                threads = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --threads `{val}`"))?;
                if threads == 0 {
                    return Err("--threads must be >= 1".to_string());
                }
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    let alignments =
        alignments.ok_or_else(|| "missing required -a/--alignments <BAM>".to_string())?;
    let genes = genes.ok_or_else(|| "missing required -g/--genes <BED>".to_string())?;
    if alignments.as_os_str() == "-" && genes.as_os_str() == "-" {
        return Err("cannot read both --alignments and --genes from stdin (`-`)".to_string());
    }
    config.validate().map_err(|e| e.to_string())?;

    Ok(Some(CliArgs {
        alignments,
        genes,
        config,
        limits: Limits::new(
            max_decompressed_bytes,
            max_line_bytes,
            max_records,
            max_unique_breakpoints,
        )
        .with_threads(threads),
    }))
}

fn run() -> Result<(), Error> {
    let Some(cli) = parse_args().map_err(Error::InvalidConfig)? else {
        print!("{USAGE}");
        return Ok(());
    };

    let report = if cli.alignments.as_os_str() == "-" {
        let genes_file = File::open(&cli.genes).map_err(Error::Io)?;
        let stdin = io::stdin();
        extract_chimeric(
            stdin.lock(),
            BufReader::with_capacity(256 * 1024, genes_file),
            &cli.config,
            &cli.limits,
        )?
    } else if cli.genes.as_os_str() == "-" {
        let bam_file = File::open(&cli.alignments).map_err(Error::Io)?;
        let stdin = io::stdin();
        extract_chimeric(
            BufReader::with_capacity(256 * 1024, bam_file),
            stdin.lock(),
            &cli.config,
            &cli.limits,
        )?
    } else {
        let bam_file = File::open(&cli.alignments).map_err(Error::Io)?;
        let genes_file = File::open(&cli.genes).map_err(Error::Io)?;
        extract_chimeric(
            BufReader::with_capacity(256 * 1024, bam_file),
            BufReader::with_capacity(256 * 1024, genes_file),
            &cli.config,
            &cli.limits,
        )?
    };

    let stdout = io::stdout();
    let mut out = stdout.lock();
    out.write_all(&report.to_canonical_json_line())
        .map_err(Error::Io)?;
    out.flush().map_err(Error::Io)?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(err) => {
            eprintln!("moonwater-bam-chimeric: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

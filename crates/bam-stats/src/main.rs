//! Standalone CLI binary for `moonwater-bam-stats` (`moonwater.bam-stats` v0.1.0).
//!
//! Emits exact canonical JSON by default (matching `specs/tools/bam-stats-v1.md`)
//! or a concise `samtools flagstat`-style human summary with `--human`.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_stats::{
    analyze, BamStats, Config, Error, Limits, DEFAULT_MAX_DECOMPRESSED_BYTES,
};

const USAGE: &str = "\
Usage: moonwater-bam-stats [OPTIONS] [INPUT]

Exact streaming read-only SAMv1 §4.2 BAM alignment summary adapter (ADR-0012 Option 2A).
Reads a BGZF- or gzip-compressed BAM stream from INPUT (or stdin / `-`) and writes
exact canonical JSON statistics to stdout.

Scientific options:
  --require-bgzf-eof                 Fail closed (exit 2) if 28-byte BGZF EOF marker is absent

Execution limits (never alter valid scientific output):
  --max-decompressed-bytes <BYTES>   Maximum decompressed BAM bytes (default: 4294967296)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

Display:
  --human                            Print human-readable summary instead of canonical JSON
  -h, --help                         Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    input: Option<PathBuf>,
    config: Config,
    limits: Limits,
    human: bool,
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
    let mut input: Option<PathBuf> = None;
    let mut config = Config::default();
    let mut max_decompressed_bytes = DEFAULT_MAX_DECOMPRESSED_BYTES;
    let mut threads_spec = ThreadsSpec::Auto;
    let mut human = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--require-bgzf-eof" => config.require_bgzf_eof = true,
            "--human" => human = true,
            "--max-decompressed-bytes" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-decompressed-bytes requires an integer".to_string())?;
                max_decompressed_bytes = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-decompressed-bytes `{val}`"))?;
            }
            "--threads" => {
                let val = args.next().ok_or_else(|| {
                    "--threads requires a positive integer >= 1 or `auto`".to_string()
                })?;
                threads_spec = parse_threads_spec(&val)?;
            }
            "-" => {
                if input.is_some() {
                    return Err("at most one input file path may be given".to_string());
                }
                input = None;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            path => {
                if input.is_some() {
                    return Err("at most one input file path may be given".to_string());
                }
                input = Some(PathBuf::from(path));
            }
        }
    }

    let input_paths: Vec<&std::path::Path> = input.as_deref().into_iter().collect();
    let threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        input,
        config,
        limits: Limits::new(max_decompressed_bytes).with_threads(threads),
        human,
    }))
}

fn format_human(s: &BamStats) -> String {
    let p = &s.qc_pass;
    let f = &s.qc_fail;
    let sort_order = s.header.sort_order.as_deref().unwrap_or("null");
    format!(
        "header:      references={} headerTextBytes={} sortOrder={sort_order} bgzfEofPresent={}\n\
         {} + {} in total (QC-passed reads + QC-failed reads)\n\
         {} + {} primary\n\
         {} + {} secondary\n\
         {} + {} supplementary\n\
         {} + {} duplicates\n\
         {} + {} primary duplicates\n\
         {} + {} mapped\n\
         {} + {} primary mapped\n\
         {} + {} paired in sequencing\n\
         {} + {} read1\n\
         {} + {} read2\n\
         {} + {} properly paired\n\
         {} + {} with itself and mate mapped\n\
         {} + {} singletons\n\
         {} + {} with mate mapped to a different chr\n\
         {} + {} with mate mapped to a different chr (mapQ>=5)\n\
         readLength:  totalBases={} min={:?} max={:?}\n\
         mapq:        mapped={} mapq0={} mapq>=20={} mapq>=30={} unavailable255={}\n\
         unplaced:    {}\n",
        s.header.reference_count,
        s.header.header_text_bytes,
        s.header.bgzf_eof_present,
        p.total,
        f.total,
        p.primary,
        f.primary,
        p.secondary,
        f.secondary,
        p.supplementary,
        f.supplementary,
        p.duplicates,
        f.duplicates,
        p.primary_duplicates,
        f.primary_duplicates,
        p.mapped,
        f.mapped,
        p.primary_mapped,
        f.primary_mapped,
        p.paired,
        f.paired,
        p.read1,
        f.read1,
        p.read2,
        f.read2,
        p.properly_paired,
        f.properly_paired,
        p.with_itself_and_mate_mapped,
        f.with_itself_and_mate_mapped,
        p.singletons,
        f.singletons,
        p.with_mate_mapped_to_different_chr,
        f.with_mate_mapped_to_different_chr,
        p.with_mate_mapped_to_different_chr_mapq_ge5,
        f.with_mate_mapped_to_different_chr_mapq_ge5,
        s.read_length.total_bases,
        s.read_length.min,
        s.read_length.max,
        s.mapq.mapped_count,
        s.mapq.mapq0_count,
        s.mapq.mapq_ge20_count,
        s.mapq.mapq_ge30_count,
        s.mapq.mapq255_unavailable_count,
        s.unplaced_unmapped,
    )
}

fn run() -> Result<(), Error> {
    let Some(cli) = parse_args().map_err(Error::InvalidConfig)? else {
        print!("{USAGE}");
        return Ok(());
    };

    let stats = match cli.input {
        Some(path) => {
            let file = File::open(&path).map_err(Error::Io)?;
            analyze(
                BufReader::with_capacity(256 * 1024, file),
                &cli.config,
                cli.limits,
            )?
        }
        None => {
            let stdin = io::stdin();
            analyze(stdin.lock(), &cli.config, cli.limits)?
        }
    };

    let stdout = io::stdout();
    let mut out = stdout.lock();
    if cli.human {
        out.write_all(format_human(&stats).as_bytes())
            .map_err(Error::Io)?;
    } else {
        out.write_all(&stats.to_canonical_json())
            .map_err(Error::Io)?;
        out.write_all(b"\n").map_err(Error::Io)?;
    }
    out.flush().map_err(Error::Io)?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(err) => {
            eprintln!("moonwater-bam-stats: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

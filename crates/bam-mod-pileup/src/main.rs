//! Standalone CLI binary for `moonwater-bam-mod-pileup` (`moonwater.bam-mod-pileup` v0.1.0).
//!
//! Reads a BGZF- or gzip-compressed SAMv1 §4.2 BAM stream containing SAMv1 §1.7
//! `MM`/`ML` (or legacy `Mm`/`Ml`) tags and emits an exact 8-column BED3+ pileup
//! (`chrom\tstart\tend\tmodFraction\tvalidCov\tmodCount\tunmodCount\tstrand\n`).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_mod_pileup::{
    pileup_to_writer, CanonicalBase, Config, Error, Limits, DEFAULT_MAX_DECOMPRESSED_BYTES,
};

const USAGE: &str = "\
Usage: moonwater-bam-mod-pileup [OPTIONS] [INPUT]

Exact streaming SAMv1 §1.7 MM/ML BAM base-modification pileup adapter (ADR-0012 Option 2A).
Reads a BGZF- or gzip-compressed BAM stream from INPUT (or stdin / `-`) and writes
8-column BED3+ TSV (`chrom\\tstart\\tend\\tmodFraction\\tvalidCov\\tmodCount\\tunmodCount\\tstrand`)
to stdout.

Scientific options:
  --base <A|C|G|T>                   Canonical unmodified base on called strand (default: C)
  --mod-codes <CODES>                Comma-separated SAMv1 ASCII mod codes (default: m)
  --min-mapq <0..255>                Minimum MAPQ (default: 0; >0 excludes MAPQ=255)
  --include-non-primary              Include secondary/QC-fail/duplicate/supplementary alignments
  --min-mod-prob-byte <0..255>       Minimum combined ML byte for modified call (default: 128)
  --max-unmod-prob-byte <0..255>     Maximum combined ML byte for unmodified call (default: 127)
  --min-valid-cov <N>                Minimum validCov >= 1 required to emit site (default: 1)
  --require-bgzf-eof                 Fail closed (exit 2) if 28-byte BGZF EOF marker is absent

Execution limits (never alter valid scientific output):
  --max-decompressed-bytes <BYTES>   Maximum decompressed BAM bytes (default: 4294967296)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

  -h, --help                         Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    input: Option<PathBuf>,
    config: Config,
    limits: Limits,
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

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--base" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--base requires one of A, C, G, T".to_string())?;
                config.base = CanonicalBase::from_config_str(&val)
                    .ok_or_else(|| format!("invalid --base `{val}`; expected A, C, G, or T"))?;
            }
            "--mod-codes" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--mod-codes requires comma-separated codes".to_string())?;
                let mut codes = Vec::new();
                for tok in val.split(',') {
                    let b = tok.as_bytes();
                    if b.len() != 1 || !b[0].is_ascii_alphabetic() {
                        return Err(format!(
                            "invalid modification code `{tok}` in --mod-codes; expected single ASCII letter"
                        ));
                    }
                    codes.push(b[0]);
                }
                config.mod_codes = codes;
            }
            "--min-mapq" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-mapq requires an integer 0..=255".to_string())?;
                config.min_mapq = val
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --min-mapq `{val}`"))?;
            }
            "--include-non-primary" => config.primary_only = false,
            "--min-mod-prob-byte" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-mod-prob-byte requires an integer 0..=255".to_string())?;
                config.min_mod_prob_byte = val
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --min-mod-prob-byte `{val}`"))?;
            }
            "--max-unmod-prob-byte" => {
                let val = args.next().ok_or_else(|| {
                    "--max-unmod-prob-byte requires an integer 0..=255".to_string()
                })?;
                config.max_unmod_prob_byte = val
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --max-unmod-prob-byte `{val}`"))?;
            }
            "--min-valid-cov" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-valid-cov requires an integer >= 1".to_string())?;
                config.min_valid_cov = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --min-valid-cov `{val}`"))?;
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

    config.validate().map_err(|e| e.to_string())?;

    let input_paths: Vec<&std::path::Path> = input.as_deref().into_iter().collect();
    let threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        input,
        config,
        limits: Limits::new(max_decompressed_bytes).with_threads(threads),
    }))
}

fn run() -> Result<(), Error> {
    let Some(cli) = parse_args().map_err(Error::InvalidConfig)? else {
        print!("{USAGE}");
        return Ok(());
    };

    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    match cli.input {
        Some(path) => {
            let file = File::open(&path).map_err(Error::Io)?;
            pileup_to_writer(
                BufReader::with_capacity(256 * 1024, file),
                writer,
                &cli.config,
                cli.limits,
            )?;
        }
        None => {
            let stdin = io::stdin();
            pileup_to_writer(stdin.lock(), writer, &cli.config, cli.limits)?;
        }
    }

    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(err) => {
            eprintln!("moonwater-bam-mod-pileup: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

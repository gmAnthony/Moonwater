//! Standalone CLI binary for `moonwater-bam-filter` (`moonwater.bam-filter` v1.0.0).
//!
//! Reads a BGZF- or gzip-compressed SAMv1 §4.2 BAM stream, applies deterministic
//! flag, MAPQ, read-length, region, and auxiliary-tag filters, and emits a
//! deterministic BGZF-compressed SAMv1 BAM stream to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_filter::{
    filter, format_error_json, ChromMismatchPolicy, Config, Error, Limits, Region,
    DEFAULT_MAX_DECOMPRESSED_BYTES,
};

const USAGE: &str = "\
Usage: moonwater-bam-filter [OPTIONS] [INPUT]

Deterministic streaming SAMv1 BAM record & auxiliary-tag filter (ADR-0017 Pillar 2).
Reads a BGZF- or gzip-compressed BAM stream from INPUT (or stdin / `-`) and writes
a deterministic filtered BGZF BAM stream to stdout.

Scientific options:
  --include-flags <0..65535>         Keep only records with (flag & MASK) == MASK (default: 0)
  --exclude-flags <0..65535>         Drop records with (flag & MASK) != 0 (default: 0)
  --min-mapq <0..255>                Minimum MAPQ (default: 0; >0 excludes MAPQ=255)
  --min-read-length <N>              Minimum l_seq read length (default: 0)
  --region <CHROM:START-END>         Repeatable 0-based half-open [START, END) region filter
  --chrom-mismatch-policy <POLICY>   reject (default) | ignore
  --strip-tag <TAG>                  Repeatable 2-char aux tag to strip (exclusive with --keep-tag)
  --keep-tag <TAG>                   Repeatable 2-char aux tag to keep (exclusive with --strip-tag)
  --compression-level <0..9>         BGZF DEFLATE level (default: 6; use 1 for ~3x faster 1T writes, +~2.6% size, ADR-0029)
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

fn parse_tag_arg(val: &str, opt: &str) -> Result<[u8; 2], String> {
    let b = val.as_bytes();
    if b.len() != 2 || !b[0].is_ascii_alphanumeric() || !b[1].is_ascii_alphanumeric() {
        return Err(format!(
            "invalid tag `{val}` for {opt}; expected 2-character ASCII alphanumeric tag"
        ));
    }
    Ok([b[0], b[1]])
}

fn parse_region_arg(val: &str) -> Result<Region, String> {
    let (chrom, span) = val
        .rsplit_once(':')
        .ok_or_else(|| format!("invalid --region `{val}`; expected CHROM:START-END"))?;
    let (s, e) = span
        .split_once('-')
        .ok_or_else(|| format!("invalid --region `{val}`; expected CHROM:START-END"))?;
    let start = s
        .parse::<u32>()
        .map_err(|_| format!("invalid start `{s}` in --region `{val}`"))?;
    let end = e
        .parse::<u32>()
        .map_err(|_| format!("invalid end `{e}` in --region `{val}`"))?;
    Ok(Region {
        chrom: chrom.to_string(),
        start,
        end,
    })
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
            "--include-flags" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--include-flags requires 0..=65535".to_string())?;
                config.include_flags = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --include-flags `{val}`"))?;
            }
            "--exclude-flags" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--exclude-flags requires 0..=65535".to_string())?;
                config.exclude_flags = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --exclude-flags `{val}`"))?;
            }
            "--min-mapq" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-mapq requires 0..=255".to_string())?;
                config.min_mapq = val
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --min-mapq `{val}`"))?;
            }
            "--min-read-length" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--min-read-length requires a u32 integer".to_string())?;
                config.min_read_length = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --min-read-length `{val}`"))?;
            }
            "--region" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--region requires CHROM:START-END".to_string())?;
                let reg = parse_region_arg(&val)?;
                config.regions.get_or_insert_with(Vec::new).push(reg);
            }
            "--chrom-mismatch-policy" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--chrom-mismatch-policy requires reject|ignore".to_string())?;
                config.chrom_mismatch_policy = ChromMismatchPolicy::from_config_str(&val)
                    .ok_or_else(|| {
                        format!(
                            "invalid --chrom-mismatch-policy `{val}`; expected reject or ignore"
                        )
                    })?;
            }
            "--strip-tag" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--strip-tag requires a 2-char tag".to_string())?;
                let tag = parse_tag_arg(&val, "--strip-tag")?;
                config.strip_tags.get_or_insert_with(Vec::new).push(tag);
            }
            "--keep-tag" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--keep-tag requires a 2-char tag".to_string())?;
                let tag = parse_tag_arg(&val, "--keep-tag")?;
                config.keep_tags.get_or_insert_with(Vec::new).push(tag);
            }
            "--compression-level" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--compression-level requires 0..=9".to_string())?;
                config.compression_level = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --compression-level `{val}`"))?;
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
                    return Err("only one INPUT path may be specified".to_string());
                }
                input = None;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            path => {
                if input.is_some() {
                    return Err("only one INPUT path may be specified".to_string());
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

fn main() -> ExitCode {
    let parsed = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(msg) => {
            let err = Error::InvalidConfig(msg);
            eprintln!("{}", format_error_json(&err));
            return ExitCode::from(err.exit_code());
        }
    };

    let stdout = io::stdout();
    let writer = BufWriter::with_capacity(256 * 1024, stdout.lock());
    let res = match parsed.input {
        Some(path) => match File::open(&path) {
            Ok(file) => filter(
                BufReader::with_capacity(256 * 1024, file),
                writer,
                &parsed.config,
                parsed.limits,
            ),
            Err(io_err) => Err(Error::Bam(moonwater_bamio::BamError::Io(io_err))),
        },
        None => {
            let stdin = io::stdin();
            filter(
                BufReader::with_capacity(256 * 1024, stdin.lock()),
                writer,
                &parsed.config,
                parsed.limits,
            )
        }
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{}", format_error_json(&err));
            ExitCode::from(err.exit_code())
        }
    }
}

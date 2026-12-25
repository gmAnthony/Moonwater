//! Standalone CLI binary for `moonwater-bam-redact` (`moonwater.bam-redact` v1.0.0).
//!
//! Reads a BGZF- or gzip-compressed SAMv1 §4.2 BAM stream and emits a deterministic
//! redacted BGZF-compressed SAMv1 BAM stream to stdout.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_redact::{
    format_error_json, redact, AuxTagPolicy, Config, Error, Limits, DEFAULT_MAX_DECOMPRESSED_BYTES,
};

const USAGE: &str = "\
Usage: moonwater-bam-redact --seed <U64> [OPTIONS] [INPUT]

Deterministic streaming SAMv1 BAM PHI redactor (ADR-0017 Pillar 2).
Reads a BGZF- or gzip-compressed BAM stream from INPUT (or stdin / `-`) and writes
a deterministic redacted BGZF BAM stream to stdout.

Scientific options:
  --seed <U64>                       Required deterministic SplitMix64 seed
  --keep-headers                     Preserve @RG/@PG/@CO headers verbatim (default: scrub)
  --keep-read-names                  Preserve original QNAME verbatim (default: scrub)
  --keep-sequences                   Preserve original SEQ bases verbatim (default: scrub)
  --aux-tag-policy <POLICY>          strip_identifying (default) | strip_all | keep_all
  --compression-level <0..9>         BGZF DEFLATE level (default: 6; use 1 for ~3x faster 1T writes, +~2.4% size, ADR-0029)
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
    let mut seed: Option<u64> = None;
    let mut scrub_headers = true;
    let mut scrub_read_names = true;
    let mut scrub_sequences = true;
    let mut aux_tag_policy = AuxTagPolicy::StripIdentifying;
    let mut compression_level = 6u32;
    let mut require_bgzf_eof = false;
    let mut max_decompressed_bytes = DEFAULT_MAX_DECOMPRESSED_BYTES;
    let mut threads_spec = ThreadsSpec::Auto;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--seed" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--seed requires a u64 integer".to_string())?;
                seed = Some(
                    val.parse::<u64>()
                        .map_err(|_| format!("invalid --seed `{val}`; expected u64 integer"))?,
                );
            }
            "--keep-headers" => scrub_headers = false,
            "--keep-read-names" => scrub_read_names = false,
            "--keep-sequences" => scrub_sequences = false,
            "--aux-tag-policy" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--aux-tag-policy requires a policy value".to_string())?;
                aux_tag_policy = AuxTagPolicy::from_config_str(&val).ok_or_else(|| {
                    format!(
                        "invalid --aux-tag-policy `{val}`; expected strip_identifying, strip_all, or keep_all"
                    )
                })?;
            }
            "--compression-level" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--compression-level requires 0..=9".to_string())?;
                compression_level = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --compression-level `{val}`"))?;
            }
            "--require-bgzf-eof" => require_bgzf_eof = true,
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

    let seed = seed.ok_or_else(|| "missing required option `--seed <U64>`".to_string())?;
    let mut config = Config::with_seed(seed);
    config.scrub_headers = scrub_headers;
    config.scrub_read_names = scrub_read_names;
    config.scrub_sequences = scrub_sequences;
    config.aux_tag_policy = aux_tag_policy;
    config.compression_level = compression_level;
    config.require_bgzf_eof = require_bgzf_eof;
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
            Ok(file) => redact(
                BufReader::with_capacity(256 * 1024, file),
                writer,
                &parsed.config,
                parsed.limits,
            ),
            Err(io_err) => Err(Error::Bam(moonwater_bamio::BamError::Io(io_err))),
        },
        None => {
            let stdin = io::stdin();
            redact(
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

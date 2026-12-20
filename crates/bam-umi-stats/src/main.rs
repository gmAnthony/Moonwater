//! Native CLI for `moonwater.bam-umi-stats`.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

use moonwater_bam_umi_stats::{analyze, Config, Error, GroupBy, Limits, UmiTag};

const USAGE: &str = "\
Usage: moonwater-bam-umi-stats [OPTIONS] [INPUT]

Exact streaming SAMv1 BAM UMI (RX/MI) family-size and duplex molecule QC adapter
(ADR-0019 Phase 2B). Reads a BGZF/gzip BAM stream from INPUT (or stdin / `-`) and
writes canonical JSON statistics to stdout.

Scientific options:
  --umi-tag <RX|MI|auto>             UMI Z-tag to inspect (default: RX)
  --group-by <tag_only|coord_and_tag> Family grouping key (default: tag_only)
  --include-non-primary              Include secondary/QC-fail/supplementary reads
  --exclude-unmapped                 Exclude unmapped (0x4) reads
  --min-mapq <0..=255>               Minimum MAPQ (>0 excludes MAPQ=255; default: 0)
  --require-bgzf-eof                 Fail closed (exit 2) if 28-byte BGZF EOF is absent

Execution limits (never alter valid scientific output):
  --max-decompressed-bytes <BYTES>   Max decompressed BAM bytes (default: 4294967296)
  --max-families <N>                 Max distinct UMI families (default: 5000000)
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)

  -h, --help                         Show this help text

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    config: Config,
    limits: Limits,
    path: Option<String>,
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

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<CliArgs>, String> {
    let mut iter = args.into_iter().skip(1);
    let mut config = Config::default();
    let mut limits = Limits::default();
    let mut threads_spec = ThreadsSpec::Auto;
    let mut path: Option<String> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--include-non-primary" => config.primary_only = false,
            "--exclude-unmapped" => config.exclude_unmapped = true,
            "--require-bgzf-eof" => config.require_bgzf_eof = true,
            "--umi-tag" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--umi-tag requires RX, MI, or auto".to_string())?;
                config.umi_tag = match v.as_str() {
                    "RX" => UmiTag::Rx,
                    "MI" => UmiTag::Mi,
                    "auto" => UmiTag::Auto,
                    other => {
                        return Err(format!(
                            "invalid --umi-tag `{other}`; expected RX, MI, or auto"
                        ));
                    }
                };
            }
            "--group-by" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--group-by requires tag_only or coord_and_tag".to_string())?;
                config.group_by = match v.as_str() {
                    "tag_only" => GroupBy::TagOnly,
                    "coord_and_tag" => GroupBy::CoordAndTag,
                    other => {
                        return Err(format!(
                            "invalid --group-by `{other}`; expected tag_only or coord_and_tag"
                        ));
                    }
                };
            }
            "--min-mapq" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--min-mapq requires 0..=255".to_string())?;
                config.min_mapq = v
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --min-mapq `{v}`"))?;
            }
            "--max-decompressed-bytes" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--max-decompressed-bytes requires an integer".to_string())?;
                limits.max_decompressed_bytes = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-decompressed-bytes `{v}`"))?;
            }
            "--max-families" => {
                let v = iter
                    .next()
                    .ok_or_else(|| "--max-families requires an integer".to_string())?;
                limits.max_families = v
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-families `{v}`"))?;
            }
            "--threads" => {
                let v = iter.next().ok_or_else(|| {
                    "--threads requires a positive integer >= 1 or `auto`".to_string()
                })?;
                threads_spec = parse_threads_spec(&v)?;
            }
            "-" => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some("-".to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            file => {
                if path.is_some() {
                    return Err("at most one input file may be provided".to_string());
                }
                path = Some(file.to_string());
            }
        }
    }

    let input_paths: Vec<&std::path::Path> = path
        .as_deref()
        .map(std::path::Path::new)
        .into_iter()
        .collect();
    limits.threads = resolve_threads(threads_spec, &input_paths);
    Ok(Some(CliArgs {
        config,
        limits,
        path,
    }))
}

fn run() -> Result<ExitCode, (u8, String)> {
    let Some(args) = parse_args(std::env::args()).map_err(|e| (3, e))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };

    let stats = match args.path.as_deref() {
        None | Some("-") => analyze(io::stdin().lock(), &args.config, args.limits),
        Some(p) => {
            let file = File::open(p).map_err(|e| (1, format!("failed to open `{p}`: {e}")))?;
            analyze(
                BufReader::with_capacity(256 * 1024, file),
                &args.config,
                args.limits,
            )
        }
    }
    .map_err(|err| {
        let code = match &err {
            Error::InvalidConfig(_) => 3,
            e if e.is_limit() => 4,
            _ => 2,
        };
        (code, err.to_string())
    })?;

    let mut out = io::stdout().lock();
    out.write_all(&stats.to_canonical_json())
        .and_then(|_| out.write_all(b"\n"))
        .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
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

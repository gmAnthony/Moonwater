//! CLI binary for `moonwater-bgzf-compress` (`moonwater.bgzf-compress` v0.1.0).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bgzf_compress::{
    compress_with_limits, Config, Error, Format, Limits, DEFAULT_COMPRESSION_LEVEL,
    MAX_COMPRESSION_LEVEL,
};

const USAGE: &str = "\
Usage: moonwater-bgzf-compress [OPTIONS] [INPUT]

Deterministic streaming SAMv1 BGZF and RFC 1952 gzip compression adapter (ADR-0012 Option 1A).
Reads raw bytes from INPUT (or stdin / `-`) and writes deterministic compressed bytes to stdout.

Options:
  --format <bgzf|gzip>          Output format (default: bgzf)
  --compression-level <0..=9>   DEFLATE compression level (default: 6)
  -l <0..=9>                    Shorthand for --compression-level
  --threads <N|auto>                 Worker threads >= 1 or `auto` (default: auto on native, 128 KiB bypass; 1 on wasm32)
  --report-stderr               Emit canonical JSON byte/block stats report to stderr on success
  -h, --help                    Show this help message

Exit codes: 0=ok, 1=io_error, 3=invalid_config.
";

struct CliArgs {
    input: Option<PathBuf>,
    config: Config,
    limits: Limits,
    report_stderr: bool,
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
    let mut format = Format::Bgzf;
    let mut compression_level = DEFAULT_COMPRESSION_LEVEL;
    let mut threads_spec = ThreadsSpec::Auto;
    let mut report_stderr = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--report-stderr" => report_stderr = true,
            "--format" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--format requires `bgzf` or `gzip`".to_string())?;
                format = Format::from_str_strict(&val).ok_or_else(|| {
                    format!("unsupported --format `{val}`; expected `bgzf` or `gzip`")
                })?;
            }
            "--compression-level" | "-l" => {
                let val = args.next().ok_or_else(|| {
                    "--compression-level requires an integer in 0..=9".to_string()
                })?;
                let parsed = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --compression-level `{val}`"))?;
                if parsed > MAX_COMPRESSION_LEVEL {
                    return Err(format!(
                        "--compression-level {parsed} out of range; expected integer in 0..=9"
                    ));
                }
                compression_level = parsed;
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
        config: Config {
            format,
            compression_level,
        },
        limits: Limits::new(threads),
        report_stderr,
    }))
}

fn run() -> Result<(), Error> {
    let Some(cli) = parse_args().map_err(Error::InvalidConfig)? else {
        print!("{USAGE}");
        return Ok(());
    };

    let stdout = io::stdout();
    let mut writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    let stats = match cli.input {
        Some(path) => {
            let file = File::open(&path).map_err(Error::Io)?;
            compress_with_limits(
                BufReader::with_capacity(256 * 1024, file),
                &mut writer,
                &cli.config,
                &cli.limits,
            )?
        }
        None => {
            let stdin = io::stdin();
            compress_with_limits(stdin.lock(), &mut writer, &cli.config, &cli.limits)?
        }
    };

    writer.flush().map_err(Error::Io)?;
    if cli.report_stderr {
        let mut stderr = io::stderr();
        let _ = stderr.write_all(&stats.to_canonical_json());
        let _ = stderr.write_all(b"\n");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(err) => {
            eprintln!("moonwater-bgzf-compress: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

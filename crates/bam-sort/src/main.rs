//! Standalone CLI binary for `moonwater-bam-sort` (`moonwater.bam-sort` v0.1.0).
//!
//! Deterministically sorts a BGZF- or gzip-compressed SAMv1 §4.2 BAM stream
//! in `"coordinate"` or `"queryname"` order using bounded-memory external merge
//! sort and writes a deterministic BGZF BAM stream to stdout (or `--output <PATH>`).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_sort::{
    format_error_json, sort, Config, Error, Limits, QuerynameOrder, SortOrder,
    DEFAULT_MAX_DECOMPRESSED_BYTES, DEFAULT_MAX_MEMORY_BYTES, DEFAULT_MAX_MERGE_FAN_IN,
    DEFAULT_MAX_SPILL_BYTES, DEFAULT_SPILL_COMPRESSION_LEVEL, MAX_COMPRESSION_LEVEL,
    MAX_SPILL_COMPRESSION_LEVEL, MIN_MAX_MEMORY_BYTES, MIN_MERGE_FAN_IN,
};

const USAGE: &str = "\
Usage: moonwater-bam-sort [OPTIONS] [INPUT]

Deterministic bounded-memory external SAMv1 BGZF BAM sorter (ADR-0038).
Reads a BGZF- or gzip-compressed BAM stream from INPUT (or stdin / `-`) and writes
a deterministic sorted BGZF BAM stream to stdout (or --output).

Output:
  -o, --output <PATH>                Write sorted BGZF BAM to PATH (default: stdout)

Scientific options:
  --sort-order <coordinate|queryname>         Target sort order (default: coordinate)
  --queryname-order <natural|lexicographical> Queryname comparator (default: natural)
  --compression-level <0..9>                  Output BGZF DEFLATE level (default: 6)
  --require-bgzf-eof                          Fail closed (exit 2) if BGZF EOF marker is absent

Execution settings (never alter scientific output bytes):
  --max-decompressed-bytes <BYTES>   Maximum decompressed input BAM bytes (default: 4294967296)
  --max-memory-bytes <BYTES>         In-memory run buffer cap >= 65536 (default: 268435456)
  --max-merge-fan-in <N>             Max open spill runs per merge pass >= 2 (default: 64)
  --max-spill-bytes <BYTES>          Maximum active temporary spill bytes (default: 17179869184)
  --spill-compression-level <0|1>    Temporary spill BGZF level (default: 1)
  --temp-dir <DIR>                   Temporary spill directory (default: OS temp dir)
  --threads <N>                      Worker threads >= 1 (default: 1)

  -h, --help                         Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    config: Config,
    limits: Limits,
}

fn parse_args() -> Result<Option<CliArgs>, Error> {
    let mut args = std::env::args().skip(1);
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut config = Config::default();
    let mut limits = Limits {
        max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
        max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        max_merge_fan_in: DEFAULT_MAX_MERGE_FAN_IN,
        max_spill_bytes: DEFAULT_MAX_SPILL_BYTES,
        spill_compression_level: DEFAULT_SPILL_COMPRESSION_LEVEL,
        ..Limits::default()
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-o" | "--output" => {
                let val = args
                    .next()
                    .ok_or_else(|| Error::InvalidConfig("--output requires a path".to_string()))?;
                output = Some(PathBuf::from(val));
            }
            "--sort-order" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig(
                        "--sort-order requires `coordinate` or `queryname`".to_string(),
                    )
                })?;
                config.sort_order = SortOrder::from_config_str(&val).ok_or_else(|| {
                    Error::InvalidConfig(format!(
                        "invalid --sort-order `{val}` (expected `coordinate` or `queryname`)"
                    ))
                })?;
            }
            "--queryname-order" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig(
                        "--queryname-order requires `natural` or `lexicographical`".to_string(),
                    )
                })?;
                config.queryname_order = QuerynameOrder::from_config_str(&val).ok_or_else(|| {
                    Error::InvalidConfig(format!(
                        "invalid --queryname-order `{val}` (expected `natural` or `lexicographical`)"
                    ))
                })?;
            }
            "--compression-level" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--compression-level requires an integer 0..9".to_string())
                })?;
                let level = val.parse::<u32>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --compression-level `{val}`"))
                })?;
                if level > MAX_COMPRESSION_LEVEL {
                    return Err(Error::InvalidConfig(format!(
                        "--compression-level {level} exceeds maximum {MAX_COMPRESSION_LEVEL}"
                    )));
                }
                config.compression_level = level;
            }
            "--require-bgzf-eof" => {
                config.require_bgzf_eof = true;
            }
            "--max-decompressed-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-decompressed-bytes requires an integer".to_string())
                })?;
                limits.max_decompressed_bytes = val.parse::<u64>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-decompressed-bytes `{val}`"))
                })?;
            }
            "--max-memory-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig(
                        "--max-memory-bytes requires an integer >= 65536".to_string(),
                    )
                })?;
                let mem = val.parse::<u64>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-memory-bytes `{val}`"))
                })?;
                if mem < MIN_MAX_MEMORY_BYTES {
                    return Err(Error::InvalidConfig(format!(
                        "--max-memory-bytes {mem} must be >= {MIN_MAX_MEMORY_BYTES}"
                    )));
                }
                limits.max_memory_bytes = mem;
            }
            "--max-merge-fan-in" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-merge-fan-in requires an integer >= 2".to_string())
                })?;
                let fan_in = val.parse::<usize>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-merge-fan-in `{val}`"))
                })?;
                if fan_in < MIN_MERGE_FAN_IN {
                    return Err(Error::InvalidConfig(format!(
                        "--max-merge-fan-in {fan_in} must be >= {MIN_MERGE_FAN_IN}"
                    )));
                }
                limits.max_merge_fan_in = fan_in;
            }
            "--max-spill-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-spill-bytes requires an integer".to_string())
                })?;
                limits.max_spill_bytes = val.parse::<u64>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-spill-bytes `{val}`"))
                })?;
            }
            "--spill-compression-level" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--spill-compression-level requires 0 or 1".to_string())
                })?;
                let lvl = val.parse::<u32>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --spill-compression-level `{val}`"))
                })?;
                if lvl > MAX_SPILL_COMPRESSION_LEVEL {
                    return Err(Error::InvalidConfig(format!(
                        "--spill-compression-level {lvl} must be 0 or 1"
                    )));
                }
                limits.spill_compression_level = lvl;
            }
            "--temp-dir" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--temp-dir requires a directory path".to_string())
                })?;
                limits.temp_dir = Some(PathBuf::from(val));
            }
            "--threads" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--threads requires a positive integer >= 1".to_string())
                })?;
                let threads = val
                    .parse::<usize>()
                    .map_err(|_| Error::InvalidConfig(format!("invalid --threads `{val}`")))?;
                if threads == 0 {
                    return Err(Error::InvalidConfig("--threads must be >= 1".to_string()));
                }
                limits.threads = threads;
            }
            "-" => {
                if input.is_some() {
                    return Err(Error::InvalidConfig(
                        "only one INPUT path may be specified".to_string(),
                    ));
                }
                input = None;
            }
            other if other.starts_with('-') => {
                return Err(Error::InvalidConfig(format!("unknown option `{other}`")));
            }
            path => {
                if input.is_some() {
                    return Err(Error::InvalidConfig(
                        "only one INPUT path may be specified".to_string(),
                    ));
                }
                input = Some(PathBuf::from(path));
            }
        }
    }

    config.validate()?;
    limits.validate()?;
    Ok(Some(CliArgs {
        input,
        output,
        config,
        limits,
    }))
}

fn run(cli: CliArgs) -> Result<(), Error> {
    let run_with_writer = |mut writer: Box<dyn Write>| -> Result<(), Error> {
        match cli.input {
            Some(path) => {
                let file = File::open(&path).map_err(Error::Io)?;
                let reader = BufReader::with_capacity(256 * 1024, file);
                sort(reader, &mut writer, &cli.config, &cli.limits)?;
            }
            None => {
                let stdin = io::stdin();
                let reader = BufReader::with_capacity(256 * 1024, stdin.lock());
                sort(reader, &mut writer, &cli.config, &cli.limits)?;
            }
        }
        writer.flush().map_err(Error::Io)?;
        Ok(())
    };

    match cli.output {
        Some(path) => {
            let file = File::create(path).map_err(Error::Io)?;
            run_with_writer(Box::new(BufWriter::with_capacity(256 * 1024, file)))
        }
        None => {
            let stdout = io::stdout();
            run_with_writer(Box::new(BufWriter::with_capacity(
                256 * 1024,
                stdout.lock(),
            )))
        }
    }
}

fn main() -> ExitCode {
    let parsed = match parse_args() {
        Ok(Some(cli)) => cli,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{}", format_error_json(&err));
            return ExitCode::from(err.exit_code());
        }
    };

    if let Err(err) = run(parsed) {
        eprintln!("{}", format_error_json(&err));
        return ExitCode::from(err.exit_code());
    }
    ExitCode::SUCCESS
}

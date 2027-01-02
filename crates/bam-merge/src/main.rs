//! Standalone CLI binary for `moonwater-bam-merge` (`moonwater.bam-merge` v0.1.0).
//!
//! Deterministically merges `K >= 1` independently coordinate-sorted or
//! queryname-sorted BGZF BAM shards into a single globally sorted BGZF BAM
//! stream written to stdout (or `--output <PATH>`).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_merge::{
    format_error_json, merge_paths, Config, Error, Limits, PgCollisionPolicy, QuerynameOrder,
    RefDictPolicy, RgCollisionPolicy, SortOrder, DEFAULT_MAX_DECOMPRESSED_BYTES,
    DEFAULT_MAX_MERGE_FAN_IN, DEFAULT_MAX_SPILL_BYTES, DEFAULT_SPILL_COMPRESSION_LEVEL,
    MAX_COMPRESSION_LEVEL, MAX_SPILL_COMPRESSION_LEVEL, MIN_MERGE_FAN_IN,
};

const USAGE: &str = "\
Usage: moonwater-bam-merge [OPTIONS] <BAM1> [BAM2 ...]

Deterministic streaming k-way SAMv1 BGZF BAM merger (ADR-0038).
Merges one or more independently sorted BGZF BAM shards into a single globally
sorted BGZF BAM stream on stdout (or --output).

Inputs:
  <BAM1> [BAM2 ...]                  One or more sorted BGZF BAM paths in shard order
  --input-list <MANIFEST>            UTF-8 newline-delimited file listing BAM paths in order

Output:
  -o, --output <PATH>                Write merged BGZF BAM to PATH (default: stdout)

Scientific options:
  --sort-order <coordinate|queryname>        Merge sort order (default: coordinate)
  --queryname-order <natural|lexicographical> Queryname comparator (default: natural)
  --ref-dict-policy <strict>                 @SQ dictionary policy (default: strict)
  --rg-collision-policy <reject>             @RG collision policy (default: reject)
  --pg-collision-policy <deduplicate_or_suffix> @PG policy (default: deduplicate_or_suffix)
  --compression-level <0..9>                 Output BGZF DEFLATE level (default: 6)
  --require-bgzf-eof                         Fail closed (exit 2) if any shard lacks BGZF EOF

Execution settings (never alter scientific output bytes):
  --max-decompressed-bytes <BYTES>   Per-shard decompressed ceiling (default: 4294967296)
  --max-merge-fan-in <N>             Max open shards per merge pass >= 2 (default: 64)
  --max-spill-bytes <BYTES>          Max active temporary spill bytes (default: 17179869184)
  --spill-compression-level <0|1>    Temporary spill BGZF level (default: 1)
  --temp-dir <DIR>                   Temporary spill directory (default: OS temp dir)
  --threads <N>                      Worker threads >= 1 (default: 1)

  -h, --help                         Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    inputs: Vec<PathBuf>,
    output: Option<PathBuf>,
    temp_dir: Option<PathBuf>,
    config: Config,
    limits: Limits,
}

fn read_input_list(path: &std::path::Path) -> Result<Vec<PathBuf>, Error> {
    let file = File::open(path).map_err(Error::Io)?;
    let reader = BufReader::new(file);
    let mut paths = Vec::new();
    for line_res in reader.lines() {
        let line = line_res.map_err(Error::Io)?;
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.as_bytes().contains(&0) {
            return Err(Error::InvalidConfig(
                "input list contains NUL byte".to_string(),
            ));
        }
        paths.push(PathBuf::from(trimmed));
    }
    Ok(paths)
}

fn parse_args() -> Result<Option<CliArgs>, Error> {
    let mut args = std::env::args().skip(1);
    let mut inputs = Vec::new();
    let mut output = None;
    let mut temp_dir = None;
    let mut config = Config::default();
    let mut limits = Limits {
        max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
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
            "--input-list" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--input-list requires a manifest path".to_string())
                })?;
                inputs.extend(read_input_list(std::path::Path::new(&val))?);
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
            "--ref-dict-policy" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--ref-dict-policy requires `strict`".to_string())
                })?;
                config.ref_dict_policy = RefDictPolicy::from_config_str(&val).ok_or_else(|| {
                    Error::InvalidConfig(format!(
                        "invalid --ref-dict-policy `{val}` (expected `strict`)"
                    ))
                })?;
            }
            "--rg-collision-policy" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--rg-collision-policy requires `reject`".to_string())
                })?;
                config.rg_collision_policy =
                    RgCollisionPolicy::from_config_str(&val).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "invalid --rg-collision-policy `{val}` (expected `reject`)"
                        ))
                    })?;
            }
            "--pg-collision-policy" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig(
                        "--pg-collision-policy requires `deduplicate_or_suffix`".to_string(),
                    )
                })?;
                config.pg_collision_policy =
                    PgCollisionPolicy::from_config_str(&val).ok_or_else(|| {
                        Error::InvalidConfig(format!(
                            "invalid --pg-collision-policy `{val}` (expected `deduplicate_or_suffix`)"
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
                temp_dir = Some(PathBuf::from(val));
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
            "--" => {
                for rest in args.by_ref() {
                    inputs.push(PathBuf::from(rest));
                }
            }
            other if other.starts_with('-') => {
                return Err(Error::InvalidConfig(format!("unknown option `{other}`")));
            }
            path => inputs.push(PathBuf::from(path)),
        }
    }

    if inputs.is_empty() {
        return Err(Error::TooFewInputItems);
    }
    config.validate()?;
    limits.validate()?;
    Ok(Some(CliArgs {
        inputs,
        output,
        temp_dir,
        config,
        limits,
    }))
}

fn run(cli: CliArgs) -> Result<(), Error> {
    match cli.output {
        Some(path) => {
            let file = File::create(path).map_err(Error::Io)?;
            let mut writer = BufWriter::with_capacity(256 * 1024, file);
            merge_paths(
                &cli.inputs,
                &mut writer,
                cli.temp_dir.as_deref(),
                &cli.config,
                cli.limits,
            )?;
            writer.flush().map_err(Error::Io)?;
        }
        None => {
            let stdout = io::stdout();
            let mut writer = BufWriter::with_capacity(256 * 1024, stdout.lock());
            merge_paths(
                &cli.inputs,
                &mut writer,
                cli.temp_dir.as_deref(),
                &cli.config,
                cli.limits,
            )?;
            writer.flush().map_err(Error::Io)?;
        }
    }
    Ok(())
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

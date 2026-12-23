//! Standalone CLI for `moonwater.bam-index@0.1.0`.

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process;

use moonwater_bam_index::{
    index_reader, parse_config, Config, Error, IndexFormat, Limits, DEFAULT_MAX_DECOMPRESSED_BYTES,
    DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_OUTPUT_INDEX_BYTES, DEFAULT_MAX_REFERENCES,
    DEFAULT_MAX_REF_NAME_BYTES,
};

const USAGE: &str = "\
moonwater-bam-index 0.1.0 — single-pass streaming SAMv1 .bai / CSIv1 .csi BAM indexer

Usage:
  moonwater-bam-index [OPTIONS] [INPUT.bam]

Options:
  --format bai|csi                   Index format (default: bai)
  --min-shift <N>                    Lowest-level bin exponent 1..=30 (default: 14)
  --depth <N>                        Binning tree depth 1..=10 (default: 5)
  --compression-level <0..=9>        BGZF level for CSI output (default: 6)
  --require-bgzf-eof                 Fail if BAM lacks trailing 28-byte BGZF EOF block
  --config <JSON>                    Explicit JSON config (schema.moonwater.bam-index.v1)
  -o, --output <FILE>                Output index path (default: stdout)

Execution limits (not scientific config):
  --max-decompressed-bytes <BYTES>   Maximum decompressed BAM bytes (default: 4 GiB)
  --max-header-text-bytes <BYTES>    Maximum SAM header text bytes (default: 64 MiB)
  --max-references <N>               Maximum @SQ reference count (default: 10000000)
  --max-ref-name-bytes <BYTES>       Maximum reference name bytes (default: 1 MiB)
  --max-index-bytes <BYTES>          Maximum serialized index bytes (default: 256 MiB)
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
    let mut args = env::args().skip(1);
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut config = Config::default();
    let mut config_json: Option<String> = None;
    let mut limits = Limits {
        max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
        max_references: DEFAULT_MAX_REFERENCES,
        max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
        max_decompressed_bytes: DEFAULT_MAX_DECOMPRESSED_BYTES,
        max_index_bytes: DEFAULT_MAX_OUTPUT_INDEX_BYTES,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "--format" => {
                let val = args
                    .next()
                    .ok_or_else(|| Error::InvalidConfig("--format requires a value".to_string()))?;
                config.format = match val.as_str() {
                    "bai" => IndexFormat::Bai,
                    "csi" => IndexFormat::Csi,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported --format `{other}` (expected bai or csi)"
                        )));
                    }
                };
            }
            "--min-shift" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--min-shift requires a value".to_string())
                })?;
                config.min_shift = val
                    .parse::<u32>()
                    .map_err(|_| Error::InvalidConfig(format!("invalid --min-shift `{val}`")))?;
            }
            "--depth" => {
                let val = args
                    .next()
                    .ok_or_else(|| Error::InvalidConfig("--depth requires a value".to_string()))?;
                config.depth = val
                    .parse::<u32>()
                    .map_err(|_| Error::InvalidConfig(format!("invalid --depth `{val}`")))?;
            }
            "--compression-level" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--compression-level requires a value".to_string())
                })?;
                config.compression_level = val.parse::<u32>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --compression-level `{val}`"))
                })?;
            }
            "--require-bgzf-eof" => {
                config.require_bgzf_eof = true;
            }
            "--config" => {
                let val = args
                    .next()
                    .ok_or_else(|| Error::InvalidConfig("--config requires JSON".to_string()))?;
                config_json = Some(val);
            }
            "-o" | "--output" => {
                let val = args
                    .next()
                    .ok_or_else(|| Error::InvalidConfig("--output requires a path".to_string()))?;
                output = Some(PathBuf::from(val));
            }
            "--max-decompressed-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-decompressed-bytes requires a value".to_string())
                })?;
                limits.max_decompressed_bytes = val.parse::<u64>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-decompressed-bytes `{val}`"))
                })?;
            }
            "--max-header-text-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-header-text-bytes requires a value".to_string())
                })?;
                limits.max_header_text_bytes = val.parse::<usize>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-header-text-bytes `{val}`"))
                })?;
            }
            "--max-references" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-references requires a value".to_string())
                })?;
                limits.max_references = val.parse::<usize>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-references `{val}`"))
                })?;
            }
            "--max-ref-name-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-ref-name-bytes requires a value".to_string())
                })?;
                limits.max_ref_name_bytes = val.parse::<usize>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-ref-name-bytes `{val}`"))
                })?;
            }
            "--max-index-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-index-bytes requires a value".to_string())
                })?;
                limits.max_index_bytes = val.parse::<usize>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-index-bytes `{val}`"))
                })?;
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(Error::InvalidConfig(format!("unknown option `{other}`")));
            }
            other => {
                if input.is_some() {
                    return Err(Error::InvalidConfig(
                        "unexpected extra positional input argument".to_string(),
                    ));
                }
                if other != "-" {
                    input = Some(PathBuf::from(other));
                }
            }
        }
    }

    if let Some(json) = config_json {
        config = parse_config(json.as_bytes())?;
    } else {
        config.validate()?;
    }

    Ok(Some(CliArgs {
        input,
        output,
        config,
        limits,
    }))
}

fn run(cli: CliArgs) -> Result<(), Error> {
    let reader: Box<dyn io::Read> = match cli.input {
        Some(path) => Box::new(BufReader::new(File::open(path).map_err(Error::Io)?)),
        None => Box::new(BufReader::new(io::stdin().lock())),
    };
    let writer: Box<dyn io::Write> = match cli.output {
        Some(path) => Box::new(BufWriter::new(File::create(path).map_err(Error::Io)?)),
        None => Box::new(BufWriter::new(io::stdout().lock())),
    };
    let _stats = index_reader(reader, writer, &cli.config, cli.limits)?;
    Ok(())
}

fn main() {
    match parse_args() {
        Ok(None) => process::exit(0),
        Ok(Some(cli)) => {
            if let Err(err) = run(cli) {
                eprintln!("moonwater-bam-index: [{}] {err}", err.kind_name());
                process::exit(err.exit_code());
            }
        }
        Err(err) => {
            eprintln!("moonwater-bam-index: [{}] {err}", err.kind_name());
            process::exit(err.exit_code());
        }
    }
}

//! Standalone CLI binary for `moonwater-bam-cat` (`moonwater.bam-cat` v0.1.0).
//!
//! Concatenates one or more BGZF-compressed SAMv1 §4.2 BAM files in exact input
//! order using zero-recompression BGZF block splicing and writes a valid BGZF
//! BAM stream to stdout (or `--output <PATH>`).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bam_cat::{
    concat_readers, format_error_json, Config, Error, HeaderPolicy, Limits,
    DEFAULT_MAX_HEADER_TEXT_BYTES, DEFAULT_MAX_REFERENCES, DEFAULT_MAX_REF_NAME_BYTES,
    MAX_COMPRESSION_LEVEL,
};

const USAGE: &str = "\
Usage: moonwater-bam-cat [OPTIONS] <BAM1> [BAM2 ...]

Zero-recompression streaming SAMv1 BGZF BAM concatenator (ADR-0026).
Concatenates one or more BGZF BAM files in exact order and emits a valid BGZF
BAM stream to stdout (or --output).

Inputs:
  <BAM1> [BAM2 ...]                  One or more input BGZF BAM paths in exact order
  --input-list <MANIFEST>            UTF-8 newline-delimited file listing BAM paths in order

Output:
  -o, --output <PATH>                Write concatenated BGZF BAM to PATH (default: stdout)

Scientific options:
  --header-policy <strict|first>     strict (default: check @RG IDs) | first (samtools cat parity)
  --verify-blocks                    Inflate and verify DEFLATE/CRC32/ISIZE on every body block
  --compression-level <0..9>         BGZF DEFLATE level for header/body boundary blocks (default: 6)
  --require-bgzf-eof                 Fail closed (exit 2) if any input lacks 28-byte BGZF EOF marker

Execution limits (never alter valid scientific output):
  --max-header-text-bytes <BYTES>    Maximum SAM header text per input (default: 67108864)
  --max-references <N>               Maximum @SQ references per input (default: 10000000)
  --max-ref-name-bytes <BYTES>       Maximum reference name bytes (default: 1048576)

  -h, --help                         Show this help message

Exit codes: 0=ok, 1=io_error, 2=invalid_input, 3=invalid_config, 4=limit_exceeded.
";

struct CliArgs {
    inputs: Vec<PathBuf>,
    output: Option<PathBuf>,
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
    let mut config = Config::default();
    let mut limits = Limits {
        max_header_text_bytes: DEFAULT_MAX_HEADER_TEXT_BYTES,
        max_references: DEFAULT_MAX_REFERENCES,
        max_ref_name_bytes: DEFAULT_MAX_REF_NAME_BYTES,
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
            "--header-policy" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--header-policy requires `strict` or `first`".to_string())
                })?;
                config.header_policy = match val.as_str() {
                    "strict" => HeaderPolicy::Strict,
                    "first" => HeaderPolicy::First,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "invalid --header-policy `{other}` (expected `strict` or `first`)"
                        )));
                    }
                };
            }
            "--verify-blocks" => {
                config.verify_blocks = true;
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
            "--max-header-text-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-header-text-bytes requires an integer".to_string())
                })?;
                limits.max_header_text_bytes = val.parse::<usize>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-header-text-bytes `{val}`"))
                })?;
            }
            "--max-references" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-references requires an integer".to_string())
                })?;
                limits.max_references = val.parse::<u32>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-references `{val}`"))
                })?;
            }
            "--max-ref-name-bytes" => {
                let val = args.next().ok_or_else(|| {
                    Error::InvalidConfig("--max-ref-name-bytes requires an integer".to_string())
                })?;
                limits.max_ref_name_bytes = val.parse::<usize>().map_err(|_| {
                    Error::InvalidConfig(format!("invalid --max-ref-name-bytes `{val}`"))
                })?;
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
    Ok(Some(CliArgs {
        inputs,
        output,
        config,
        limits,
    }))
}

fn run(cli: CliArgs) -> Result<(), Error> {
    // Open each file lazily one at a time via an iterator so combining 10,000 ONT BAMs
    // never exhausts OS file descriptors.
    struct LazyFileReader {
        path: PathBuf,
        file: Option<BufReader<File>>,
    }

    impl io::Read for LazyFileReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.file.is_none() {
                let f = File::open(&self.path)?;
                self.file = Some(BufReader::with_capacity(256 * 1024, f));
            }
            let n = self.file.as_mut().unwrap().read(buf)?;
            if n == 0 {
                // Close FD eagerly once EOF is reached.
                self.file = None;
            }
            Ok(n)
        }
    }

    let readers = cli
        .inputs
        .into_iter()
        .map(|path| LazyFileReader { path, file: None });

    match cli.output {
        Some(path) => {
            let file = File::create(path).map_err(Error::Io)?;
            let mut writer = BufWriter::with_capacity(256 * 1024, file);
            concat_readers(readers, &mut writer, &cli.config, cli.limits)?;
            writer.flush().map_err(Error::Io)?;
        }
        None => {
            let stdout = io::stdout();
            let mut writer = BufWriter::with_capacity(256 * 1024, stdout.lock());
            concat_readers(readers, &mut writer, &cli.config, cli.limits)?;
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

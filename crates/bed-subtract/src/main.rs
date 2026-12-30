#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bed_subtract::{
    parse_config, subtract_intervals, ChromMismatchPolicy, Config, Limits, MinOverlapFraction, Mode,
};

const IO_BUF_BYTES: usize = 256 * 1024;

fn usage() -> &'static str {
    "\
Usage: moonwater-bed-subtract -a <FILE> -b <FILE> [OPTIONS]

Subtract BED3+ exclusion intervals (-b) from query intervals (-a)
(zero external dependencies, #![forbid(unsafe_code)]).

Options:
  -a, --a <FILE>                    Plain-text BED3+ query intervals (required)
  -b, --b <FILE>                    Plain-text BED3+ exclusion intervals (required)
  -o, --output <FILE>               Output file path (default: stdout)
  --config <JSON>                   Strict JSON config (schema.moonwater.bed-subtract.v1)
  --mode <trim|remove_entire>       Subtraction mode (default: trim)
  -f, --min-overlap-fraction <DEC>  Exact base-10 union overlap fraction in (0, 1]
  --chrom-mismatch-policy <MODE>    reject | ignore (default: reject)
  --drop-extra-columns              Emit canonical BED3 instead of preserving BED4+
  -h, --help                        Show this help message
"
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        eprint!("{}", usage());
        return ExitCode::SUCCESS;
    }

    let mut a_path: Option<PathBuf> = None;
    let mut b_path: Option<PathBuf> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut config = Config::default();

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for `{name}`"))
        };
        let res: Result<(), String> = match flag {
            "-a" | "--a" => next_val(&mut i, flag).map(|v| a_path = Some(PathBuf::from(v))),
            "-b" | "--b" => next_val(&mut i, flag).map(|v| b_path = Some(PathBuf::from(v))),
            "-o" | "--output" => {
                next_val(&mut i, flag).map(|v| output_path = Some(PathBuf::from(v)))
            }
            "--config" => next_val(&mut i, flag).and_then(|v| {
                parse_config(v.as_bytes())
                    .map(|c| config = c)
                    .map_err(|e| e.to_string())
            }),
            "--mode" => next_val(&mut i, flag).and_then(|v| {
                Mode::parse(&v)
                    .map(|m| config.mode = m)
                    .map_err(|e| e.to_string())
            }),
            "-f" | "--min-overlap-fraction" => next_val(&mut i, flag).and_then(|v| {
                MinOverlapFraction::parse(&v)
                    .map(|f| config.min_overlap_fraction = Some(f))
                    .map_err(|e| e.to_string())
            }),
            "--chrom-mismatch-policy" => next_val(&mut i, flag).and_then(|v| {
                ChromMismatchPolicy::parse(&v)
                    .map(|p| config.chrom_mismatch_policy = p)
                    .map_err(|e| e.to_string())
            }),
            "--drop-extra-columns" => {
                config.preserve_extra_columns = false;
                Ok(())
            }
            other => Err(format!("unknown argument `{other}`")),
        };
        if let Err(msg) = res {
            eprintln!("error: {msg}");
            return ExitCode::from(3);
        }
        i += 1;
    }

    let (Some(a_path), Some(b_path)) = (a_path, b_path) else {
        eprintln!("error: both `-a` and `-b` are required");
        return ExitCode::from(3);
    };

    let b_file = match File::open(&b_path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("error: failed to open `-b`: {err}");
            return ExitCode::from(1);
        }
    };
    let a_file = match File::open(&a_path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("error: failed to open `-a`: {err}");
            return ExitCode::from(1);
        }
    };

    let b_reader = BufReader::with_capacity(IO_BUF_BYTES, b_file);
    let a_reader = BufReader::with_capacity(IO_BUF_BYTES, a_file);
    let limits = Limits::default();

    let result = match output_path {
        Some(path) => match File::create(&path) {
            Ok(f) => {
                let mut writer = BufWriter::with_capacity(IO_BUF_BYTES, f);
                subtract_intervals(b_reader, a_reader, &mut writer, &config, &limits)
            }
            Err(err) => {
                eprintln!("error: failed to create output file: {err}");
                return ExitCode::from(1);
            }
        },
        None => {
            let stdout = io::stdout();
            let mut writer = BufWriter::with_capacity(IO_BUF_BYTES, stdout.lock());
            subtract_intervals(b_reader, a_reader, &mut writer, &config, &limits)
        }
    };

    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}

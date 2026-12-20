#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use moonwater_bed_liftover::{
    liftover_intervals, parse_config, ChromMismatchPolicy, Config, Limits, MinMatch,
    MultipleMatchPolicy, UnmappedPolicy,
};

const IO_BUF_BYTES: usize = 256 * 1024;

fn usage() -> &'static str {
    "\
Usage: moonwater-bed-liftover --chains <FILE> --intervals <FILE> [OPTIONS]

Lift plain-text BED3+ intervals across reference assemblies using a plain-text
UCSC .chain file (zero external dependencies, #![forbid(unsafe_code)]).

Options:
  -c, --chains <FILE>               Plain-text UCSC .chain file (required)
  -i, --intervals <FILE>            Plain-text BED3+ intervals file (required)
  -o, --output <FILE>               Output file path (default: stdout)
  --config <JSON>                   Strict JSON config (schema.moonwater.bed-liftover.v1)
  --min-match <DECIMAL>             Minimum matched base fraction in (0, 1] (default: 0.95)
  --unmapped-policy <drop|reject>   Action for unmapped intervals (default: drop)
  --multiple-match-policy <MODE>    highest_chain_score | reject_ambiguous (default: highest_chain_score)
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

    let mut chains_path: Option<PathBuf> = None;
    let mut intervals_path: Option<PathBuf> = None;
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
            "-c" | "--chains" => {
                next_val(&mut i, flag).map(|v| chains_path = Some(PathBuf::from(v)))
            }
            "-i" | "--intervals" => {
                next_val(&mut i, flag).map(|v| intervals_path = Some(PathBuf::from(v)))
            }
            "-o" | "--output" => {
                next_val(&mut i, flag).map(|v| output_path = Some(PathBuf::from(v)))
            }
            "--config" => next_val(&mut i, flag).and_then(|v| {
                parse_config(v.as_bytes())
                    .map(|c| config = c)
                    .map_err(|e| e.to_string())
            }),
            "--min-match" => next_val(&mut i, flag).and_then(|v| {
                MinMatch::parse(&v)
                    .map(|m| config.min_match = m)
                    .map_err(|e| e.to_string())
            }),
            "--unmapped-policy" => next_val(&mut i, flag).and_then(|v| match v.as_str() {
                "drop" => {
                    config.unmapped_policy = UnmappedPolicy::Drop;
                    Ok(())
                }
                "reject" => {
                    config.unmapped_policy = UnmappedPolicy::Reject;
                    Ok(())
                }
                _ => Err(format!("invalid --unmapped-policy `{v}`")),
            }),
            "--multiple-match-policy" => next_val(&mut i, flag).and_then(|v| match v.as_str() {
                "highest_chain_score" => {
                    config.multiple_match_policy = MultipleMatchPolicy::HighestChainScore;
                    Ok(())
                }
                "reject_ambiguous" => {
                    config.multiple_match_policy = MultipleMatchPolicy::RejectAmbiguous;
                    Ok(())
                }
                _ => Err(format!("invalid --multiple-match-policy `{v}`")),
            }),
            "--chrom-mismatch-policy" => next_val(&mut i, flag).and_then(|v| match v.as_str() {
                "reject" => {
                    config.chrom_mismatch_policy = ChromMismatchPolicy::Reject;
                    Ok(())
                }
                "ignore" => {
                    config.chrom_mismatch_policy = ChromMismatchPolicy::Ignore;
                    Ok(())
                }
                _ => Err(format!("invalid --chrom-mismatch-policy `{v}`")),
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

    let (Some(chains_p), Some(intervals_p)) = (chains_path, intervals_path) else {
        eprintln!("error: both --chains and --intervals are required");
        return ExitCode::from(3);
    };

    let chains_file = match File::open(&chains_p) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: failed to open chains file: {e}");
            return ExitCode::from(1);
        }
    };
    let intervals_file = match File::open(&intervals_p) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: failed to open intervals file: {e}");
            return ExitCode::from(1);
        }
    };

    let chains_reader = BufReader::with_capacity(IO_BUF_BYTES, chains_file);
    let intervals_reader = BufReader::with_capacity(IO_BUF_BYTES, intervals_file);
    let limits = Limits::default();

    let run_res = match output_path {
        Some(out_p) => match File::create(&out_p) {
            Ok(f) => liftover_intervals(
                chains_reader,
                intervals_reader,
                BufWriter::with_capacity(IO_BUF_BYTES, f),
                &config,
                &limits,
            ),
            Err(e) => {
                eprintln!("error: failed to create output file: {e}");
                return ExitCode::from(1);
            }
        },
        None => {
            let stdout = io::stdout();
            liftover_intervals(
                chains_reader,
                intervals_reader,
                BufWriter::with_capacity(IO_BUF_BYTES, stdout.lock()),
                &config,
                &limits,
            )
        }
    };

    match run_res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            if err.is_config() {
                ExitCode::from(3)
            } else if err.is_limit() {
                ExitCode::from(4)
            } else if err.is_io() {
                ExitCode::from(1)
            } else {
                ExitCode::from(2)
            }
        }
    }
}

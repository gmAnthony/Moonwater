//! Standalone CLI entry point for `moonwater.mod-pileup-merge` (`0.1.0`).

#![forbid(unsafe_code)]

use std::env;
use std::fs::File;
use std::io::{self, BufWriter};
use std::process::ExitCode;

use moonwater_mod_pileup_merge::{
    merge_pileups, parse_config, ChromMismatchPolicy, ChromOrder, Config, DuplicateSitePolicy,
    Limits,
};

fn usage() -> &'static str {
    "Usage: moonwater-mod-pileup-merge [--config JSON | --min-valid-cov N --chrom-mismatch-policy reject|ignore --duplicate-site-policy reject|sum --chrom-order lexicographic|first_seen] <LEFT_PILEUP> <RIGHT_PILEUP>\n"
}

fn run() -> Result<(), (i32, String)> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut config_json: Option<String> = None;
    let mut cfg = Config::default();
    let mut used_flags = false;
    let mut limits = Limits::default();
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{}", usage());
                return Ok(());
            }
            "--config" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--config requires a JSON argument".to_string()))?;
                config_json = Some(v.clone());
            }
            "--min-valid-cov" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--min-valid-cov requires an integer".to_string()))?;
                cfg.min_valid_cov = v
                    .parse::<u64>()
                    .map_err(|_| (3, "invalid --min-valid-cov integer".to_string()))?;
                used_flags = true;
            }
            "--chrom-mismatch-policy" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--chrom-mismatch-policy requires a value".to_string()))?;
                cfg.chrom_mismatch_policy = match v.as_str() {
                    "reject" => ChromMismatchPolicy::Reject,
                    "ignore" => ChromMismatchPolicy::Ignore,
                    _ => return Err((3, "invalid --chrom-mismatch-policy".to_string())),
                };
                used_flags = true;
            }
            "--duplicate-site-policy" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--duplicate-site-policy requires a value".to_string()))?;
                cfg.duplicate_site_policy = match v.as_str() {
                    "reject" => DuplicateSitePolicy::Reject,
                    "sum" => DuplicateSitePolicy::Sum,
                    _ => return Err((3, "invalid --duplicate-site-policy".to_string())),
                };
                used_flags = true;
            }
            "--chrom-order" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--chrom-order requires a value".to_string()))?;
                cfg.chrom_order = match v.as_str() {
                    "lexicographic" => ChromOrder::Lexicographic,
                    "first_seen" => ChromOrder::FirstSeen,
                    _ => return Err((3, "invalid --chrom-order".to_string())),
                };
                used_flags = true;
            }
            "--max-line-bytes" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--max-line-bytes requires an integer".to_string()))?;
                limits.max_line_bytes = v
                    .parse::<usize>()
                    .map_err(|_| (3, "invalid --max-line-bytes".to_string()))?;
            }
            "--max-records" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--max-records requires an integer".to_string()))?;
                limits.max_records = v
                    .parse::<u64>()
                    .map_err(|_| (3, "invalid --max-records".to_string()))?;
            }
            "--max-sites" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| (3, "--max-sites requires an integer".to_string()))?;
                limits.max_sites = v
                    .parse::<usize>()
                    .map_err(|_| (3, "invalid --max-sites".to_string()))?;
            }
            other if other.starts_with('-') => {
                return Err((3, format!("unknown flag `{other}`\n{}", usage())));
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }

    if config_json.is_some() && used_flags {
        return Err((
            3,
            "cannot combine --config with individual scientific config flags".to_string(),
        ));
    }
    if let Some(raw) = config_json {
        cfg = parse_config(raw.as_bytes()).map_err(|e| (e.exit_code(), e.to_string()))?;
    } else {
        cfg.validate().map_err(|e| (e.exit_code(), e.to_string()))?;
    }

    if positional.len() != 2 {
        return Err((
            3,
            format!(
                "expected 2 positional paths (<LEFT_PILEUP> <RIGHT_PILEUP>)\n{}",
                usage()
            ),
        ));
    }

    let left =
        File::open(&positional[0]).map_err(|e| (1, format!("failed to open left pileup: {e}")))?;
    let right =
        File::open(&positional[1]).map_err(|e| (1, format!("failed to open right pileup: {e}")))?;
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    merge_pileups(left, right, &mut writer, &cfg, &limits)
        .map_err(|e| (e.exit_code(), e.to_string()))?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            eprintln!("{msg}");
            ExitCode::from(code as u8)
        }
    }
}

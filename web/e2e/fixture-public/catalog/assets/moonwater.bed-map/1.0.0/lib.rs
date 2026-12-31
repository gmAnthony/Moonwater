//! Moonwater Microtool: `moonwater.bed-map`
//! Version: `1.0.0`
//! Contract: `specs/tools/bed-map-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-bedio` (internal, 0 external dependencies)
//! Data-flow: `O(targets)-bounded-state`; inputs `targets` (materialize-index), `values` (stream-probe); emission `on-port-eof` (pipelineBreaker: `true`,
//! volume: `preserving`, compute: `moderate`). Pass 256 KiB `BufReader`/`BufWriter` on external I/O boundaries.
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `1.0.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_bed_map::{map_intervals, Config, Limits, Operation};
//!
//! let targets: &[u8] = b"chr1\t10\t30\tprobe_a\nchr1\t50\t70\tprobe_b\n";
//! let values: &[u8] = b"chr1\t12\t13\t0.25\nchr1\t20\t21\t0.75\n";
//! let mut out = Vec::new();
//! let config = Config {
//!     operation: Operation::Mean,
//!     ..Config::default()
//! };
//! let report = map_intervals(targets, values, &mut out, &config, &Limits::default())?;
//! assert_eq!(
//!     out,
//!     b"chr1\t10\t30\tprobe_a\t0.500000\nchr1\t50\t70\tprobe_b\t.\n"
//! );
//! assert_eq!(report.targets_read, 2);
//! assert_eq!(report.values_read, 2);
//! assert_eq!(report.emitted_records, 2);
//! assert_eq!(report.covered_targets, 1);
//! assert_eq!(report.uncovered_targets, 1);
//! # Ok::<(), moonwater_bed_map::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::{self, BufRead, Read, Write};
use std::sync::{Arc, Mutex};

use moonwater_bedio::{
    normalize_chrom, BedReader, BedRecord, Error as BedIoError, Limits as BedIoLimits,
    PushBedDecoder, PushBedError,
};

/// Exact aggregation operation supported by `moonwater.bed-map` v1.0.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Operation {
    /// Exact integer count of overlapping `values` rows (`0`, `1`, `2`, ...).
    Count,
    /// Exact base-10 sum formatted to 6 decimal places (`round-half-to-even`).
    Sum,
    /// Exact arithmetic mean (`sum / count`) formatted to 6 decimal places (`round-half-to-even`).
    #[default]
    Mean,
    /// Exact median (midpoint of middle two when count is even) formatted to 6 decimal places (`round-half-to-even`).
    Median,
    /// Exact minimum formatted to 6 decimal places (`round-half-to-even`).
    Min,
    /// Exact maximum formatted to 6 decimal places (`round-half-to-even`).
    Max,
    /// Exact rational threshold call: `"1"` if `sum / count >= callThreshold`, else `"0"`.
    ThresholdCall,
}

impl Operation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Operation::Count => "count",
            Operation::Sum => "sum",
            Operation::Mean => "mean",
            Operation::Median => "median",
            Operation::Min => "min",
            Operation::Max => "max",
            Operation::ThresholdCall => "threshold_call",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "count" => Ok(Operation::Count),
            "sum" => Ok(Operation::Sum),
            "mean" => Ok(Operation::Mean),
            "median" => Ok(Operation::Median),
            "min" => Ok(Operation::Min),
            "max" => Ok(Operation::Max),
            "threshold_call" => Ok(Operation::ThresholdCall),
            other => Err(Error::InvalidConfig(format!(
                "invalid operation `{other}` (expected `count`, `sum`, `mean`, `median`, `min`, `max`, or `threshold_call`)"
            ))),
        }
    }
}

/// Explicit guardrail policy for silent chromosome-naming mismatches between
/// `targets` and `values` (e.g. `chr1` vs `1`, `chrX` vs `X`, `chrM` vs `MT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromMismatchPolicy {
    /// Fail closed with [`Error::ChromNamingMismatch`] and 0 output bytes when
    /// both `targets` and `values` have `>= 1` interval, share 0 exact
    /// chromosomes, and at least one pair matches after canonical normalization.
    #[default]
    Reject,
    /// Bypass the naming-convention guardrail and match strictly by exact names.
    Ignore,
}

impl ChromMismatchPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChromMismatchPolicy::Reject => "reject",
            ChromMismatchPolicy::Ignore => "ignore",
        }
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "reject" => Ok(ChromMismatchPolicy::Reject),
            "ignore" => Ok(ChromMismatchPolicy::Ignore),
            other => Err(Error::InvalidConfig(format!(
                "invalid chromMismatchPolicy `{other}` (expected `reject` or `ignore`)"
            ))),
        }
    }
}

/// Canonical exact base-10 decimal value `mantissa * 10^(-scale)` with
/// `0 <= scale <= MAX_SCALE`, trailing fractional zeros stripped, and zero
/// canonically represented as `(0, 0)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactDecimal {
    mantissa: i128,
    scale: u8,
}

impl ExactDecimal {
    /// Maximum supported canonical fractional scale (`10^-24`).
    pub const MAX_SCALE: u8 = 24;
    /// Canonical zero (`0`).
    pub const ZERO: Self = Self {
        mantissa: 0,
        scale: 0,
    };

    /// Exact signed integer mantissa.
    pub const fn mantissa(self) -> i128 {
        self.mantissa
    }

    /// Exact base-10 fractional scale (`0..=24`).
    pub const fn scale(self) -> u8 {
        self.scale
    }

    /// Parse a strict ASCII base-10 decimal string (optional leading `+`/`-`,
    /// integer/fractional digits with at least one digit, optional `[eE][+-]?[0-9]+`).
    pub fn parse_str(s: &str) -> Option<Self> {
        Self::parse_bytes(s.as_bytes())
    }

    /// Parse strict ASCII base-10 decimal bytes with zero floating-point conversion.
    pub fn parse_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() {
            return None;
        }

        // Fast single-pass path for plain integers and simple fixed-point decimals
        // (<= 18 digits, no exponent) that cover the vast majority of BED signal values.
        if bytes.len() <= 19 {
            let mut idx = 0usize;
            let neg = match bytes[0] {
                b'-' => {
                    idx = 1;
                    true
                }
                b'+' => {
                    idx = 1;
                    false
                }
                _ => false,
            };
            if idx < bytes.len() {
                let mut mag: u64 = 0;
                let mut digits: usize = 0;
                let mut seen_dot = false;
                let mut frac_digits: u8 = 0;
                let mut fast_ok = true;
                while idx < bytes.len() {
                    let b = bytes[idx];
                    if b.is_ascii_digit() {
                        digits += 1;
                        if digits > 18 {
                            fast_ok = false;
                            break;
                        }
                        mag = mag * 10 + u64::from(b - b'0');
                        if seen_dot {
                            frac_digits += 1;
                        }
                        idx += 1;
                    } else if b == b'.' && !seen_dot {
                        seen_dot = true;
                        idx += 1;
                    } else {
                        fast_ok = false;
                        break;
                    }
                }
                if fast_ok && digits > 0 {
                    if mag == 0 {
                        return Some(Self::ZERO);
                    }
                    let mut scale = frac_digits;
                    while scale > 0 && mag.is_multiple_of(10) {
                        mag /= 10;
                        scale -= 1;
                    }
                    let mantissa = if neg {
                        -i128::from(mag)
                    } else {
                        i128::from(mag)
                    };
                    return Some(Self { mantissa, scale });
                }
            }
        }

        let mut i = 0usize;
        let negative = match bytes[i] {
            b'-' => {
                i += 1;
                true
            }
            b'+' => {
                i += 1;
                false
            }
            _ => false,
        };
        if i >= bytes.len() {
            return None;
        }

        // Scan mantissa before optional `e`/`E`.
        let mantissa_start = i;
        let mut seen_dot = false;
        let mut digit_count: usize = 0;
        let mut frac_len: i64 = 0;
        let mut first_nz_idx: Option<usize> = None;
        let mut last_nz_idx: Option<usize> = None;

        while i < bytes.len() {
            match bytes[i] {
                b'0'..=b'9' => {
                    if bytes[i] != b'0' {
                        if first_nz_idx.is_none() {
                            first_nz_idx = Some(digit_count);
                        }
                        last_nz_idx = Some(digit_count);
                    }
                    digit_count += 1;
                    if seen_dot {
                        frac_len = frac_len.checked_add(1)?;
                    }
                    i += 1;
                }
                b'.' => {
                    if seen_dot {
                        return None;
                    }
                    seen_dot = true;
                    i += 1;
                }
                b'e' | b'E' => break,
                _ => return None,
            }
        }
        let mantissa_end = i;

        if digit_count == 0 {
            return None;
        }

        // Optional base-10 exponent.
        let mut exp: i64 = 0;
        if i < bytes.len() {
            debug_assert!(bytes[i] == b'e' || bytes[i] == b'E');
            i += 1;
            if i >= bytes.len() {
                return None;
            }
            let exp_neg = match bytes[i] {
                b'-' => {
                    i += 1;
                    true
                }
                b'+' => {
                    i += 1;
                    false
                }
                _ => false,
            };
            if i >= bytes.len() {
                return None;
            }
            let mut exp_mag: i64 = 0;
            let mut exp_digits = 0usize;
            while i < bytes.len() {
                let b = bytes[i];
                if !b.is_ascii_digit() {
                    return None;
                }
                exp_digits += 1;
                // Bound exponent magnitude cleanly; values with |exp| > 100_000 cannot fit.
                exp_mag = exp_mag.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
                if exp_mag > 100_000 {
                    return None;
                }
                i += 1;
            }
            if exp_digits == 0 {
                return None;
            }
            exp = if exp_neg { -exp_mag } else { exp_mag };
        }

        // All-zero mantissa normalizes canonically to (0, 0).
        let (first_nz, last_nz) = match (first_nz_idx, last_nz_idx) {
            (Some(f), Some(l)) => (f, l),
            _ => return Some(Self::ZERO),
        };

        let trailing_zeros = (digit_count - 1 - last_nz) as i64;
        let effective_exp = exp.checked_sub(frac_len)?.checked_add(trailing_zeros)?;

        // Accumulate significant digits [first_nz..=last_nz] into unsigned u128.
        let mut mag: u128 = 0;
        let mut cur_digit = 0usize;
        for &b in &bytes[mantissa_start..mantissa_end] {
            if b == b'.' {
                continue;
            }
            if cur_digit >= first_nz && cur_digit <= last_nz {
                mag = mag.checked_mul(10)?.checked_add(u128::from(b - b'0'))?;
            }
            cur_digit += 1;
        }

        let scale: u8 = if effective_exp >= 0 {
            let pow = u32::try_from(effective_exp).ok()?;
            let mult = 10u128.checked_pow(pow)?;
            mag = mag.checked_mul(mult)?;
            0
        } else {
            let s = u64::try_from(-effective_exp).ok()?;
            if s > u64::from(Self::MAX_SCALE) {
                return None;
            }
            s as u8
        };

        let mantissa: i128 = if negative {
            if mag == (i128::MAX as u128) + 1 {
                i128::MIN
            } else if mag <= i128::MAX as u128 {
                -(mag as i128)
            } else {
                return None;
            }
        } else if mag <= i128::MAX as u128 {
            mag as i128
        } else {
            return None;
        };

        Some(normalize_decimal(mantissa, scale))
    }
}

impl Ord for ExactDecimal {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.mantissa.cmp(&0), other.mantissa.cmp(&0)) {
            (Ordering::Less, Ordering::Equal | Ordering::Greater) => return Ordering::Less,
            (Ordering::Equal | Ordering::Greater, Ordering::Less) => return Ordering::Greater,
            (Ordering::Equal, Ordering::Equal) => return Ordering::Equal,
            (Ordering::Equal, Ordering::Greater) => return Ordering::Less,
            (Ordering::Greater, Ordering::Equal) => return Ordering::Greater,
            _ => {}
        }

        let a_abs = self.mantissa.unsigned_abs();
        let b_abs = other.mantissa.unsigned_abs();
        let mag_ord = match self.scale.cmp(&other.scale) {
            Ordering::Equal => a_abs.cmp(&b_abs),
            Ordering::Less => {
                let diff = u32::from(other.scale - self.scale);
                let factor = 10u128.pow(diff);
                mul_u128_wide(a_abs, factor).cmp(&(0, b_abs))
            }
            Ordering::Greater => {
                let diff = u32::from(self.scale - other.scale);
                let factor = 10u128.pow(diff);
                (0, a_abs).cmp(&mul_u128_wide(b_abs, factor))
            }
        };

        if self.mantissa < 0 {
            mag_ord.reverse()
        } else {
            mag_ord
        }
    }
}

impl PartialOrd for ExactDecimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Exact widening `u128 * u128 -> (hi, lo)` returning a 256-bit unsigned product.
fn mul_u128_wide(a: u128, b: u128) -> (u128, u128) {
    const LOW_MASK: u128 = 0xFFFF_FFFF_FFFF_FFFF;
    let a_lo = a & LOW_MASK;
    let a_hi = a >> 64;
    let b_lo = b & LOW_MASK;
    let b_hi = b >> 64;

    let p0 = a_lo * b_lo;
    let p1 = a_lo * b_hi;
    let p2 = a_hi * b_lo;
    let p3 = a_hi * b_hi;

    let mid = (p0 >> 64) + (p1 & LOW_MASK) + (p2 & LOW_MASK);
    let lo = (p0 & LOW_MASK) | (mid << 64);
    let hi = p3 + (p1 >> 64) + (p2 >> 64) + (mid >> 64);
    (hi, lo)
}

fn normalize_decimal(mut mantissa: i128, mut scale: u8) -> ExactDecimal {
    if mantissa == 0 {
        return ExactDecimal::ZERO;
    }
    while scale > 0 && mantissa % 10 == 0 {
        mantissa /= 10;
        scale -= 1;
    }
    ExactDecimal { mantissa, scale }
}

fn sum_exact(values: &[ExactDecimal]) -> Result<ExactDecimal, Error> {
    let max_scale = values.iter().map(|v| v.scale).max().unwrap_or(0);
    let mut total: i128 = 0;
    for v in values {
        let factor = 10i128
            .checked_pow(u32::from(max_scale - v.scale))
            .ok_or(Error::Overflow)?;
        let scaled = v.mantissa.checked_mul(factor).ok_or(Error::Overflow)?;
        total = total.checked_add(scaled).ok_or(Error::Overflow)?;
    }
    Ok(normalize_decimal(total, max_scale))
}

/// Exact rational comparison: `sum / count >= threshold` (`count >= 1`).
fn mean_ge_threshold(
    sum: ExactDecimal,
    count: u64,
    threshold: ExactDecimal,
) -> Result<bool, Error> {
    if sum.mantissa >= 0 && threshold.mantissa < 0 {
        return Ok(true);
    }
    if sum.mantissa < 0 && threshold.mantissa >= 0 {
        return Ok(false);
    }
    if sum.mantissa == 0 && threshold.mantissa == 0 {
        return Ok(true);
    }

    let s_abs = sum.mantissa.unsigned_abs();
    let t_abs = threshold.mantissa.unsigned_abs();
    let cnt = u128::from(count);

    let (lhs, rhs) = if sum.scale >= threshold.scale {
        let diff = u32::from(sum.scale - threshold.scale);
        let factor = 10u128.checked_pow(diff).ok_or(Error::Overflow)?;
        let rhs_mul = cnt.checked_mul(factor).ok_or(Error::Overflow)?;
        ((0u128, s_abs), mul_u128_wide(t_abs, rhs_mul))
    } else {
        let diff = u32::from(threshold.scale - sum.scale);
        let factor = 10u128.checked_pow(diff).ok_or(Error::Overflow)?;
        (mul_u128_wide(s_abs, factor), mul_u128_wide(t_abs, cnt))
    };

    if sum.mantissa >= 0 {
        Ok(lhs >= rhs)
    } else {
        Ok(lhs <= rhs)
    }
}

/// Format exact rational `num / (den * 10^scale)` (`den >= 1`) to fixed 6
/// decimal places using exact `round-half-to-even`, with canonical `"0.000000"`
/// (never emitting `"-0.000000"`).
fn format_ratio_fixed6(num: i128, den: u128, scale: u8, out: &mut String) -> Result<(), Error> {
    const FIXED_SCALE: u128 = 1_000_000;
    let negative = num < 0;
    let abs_num = num.unsigned_abs();

    let (mut q, r, eff_den) = if scale <= 6 {
        let factor = 10u128.pow(u32::from(6 - scale));
        let q0 = abs_num / den;
        let r0 = abs_num % den;
        let r_scaled = r0.checked_mul(factor).ok_or(Error::Overflow)?;
        let q_extra = r_scaled / den;
        let rem = r_scaled % den;
        let q_total = q0
            .checked_mul(factor)
            .and_then(|v| v.checked_add(q_extra))
            .ok_or(Error::Overflow)?;
        (q_total, rem, den)
    } else {
        let factor = 10u128
            .checked_pow(u32::from(scale - 6))
            .ok_or(Error::Overflow)?;
        let eff_den = den.checked_mul(factor).ok_or(Error::Overflow)?;
        (abs_num / eff_den, abs_num % eff_den, eff_den)
    };

    // Overflow-free half-to-even tie check: 2*r > eff_den  <=>  r > eff_den - r.
    let rem_complement = eff_den - r;
    if r > rem_complement || (r == rem_complement && (q & 1) == 1) {
        q = q.checked_add(1).ok_or(Error::Overflow)?;
    }

    let whole = q / FIXED_SCALE;
    let frac = q % FIXED_SCALE;
    if negative && q > 0 {
        let _ = write!(out, "-{whole}.{frac:06}");
    } else {
        let _ = write!(out, "{whole}.{frac:06}");
    }
    Ok(())
}

/// Maximum byte length permitted for `emptyValue` in scientific configuration.
pub const MAX_EMPTY_VALUE_BYTES: usize = 256;

/// Scientific configuration for `moonwater.bed-map` v1.0.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Exact aggregation operation over overlapping `values` rows.
    pub operation: Operation,
    /// 1-based tab-separated column index in `values` holding the numeric value (`>= 4`).
    pub value_column: usize,
    /// Exact base-10 decimal threshold for `operation == Operation::ThresholdCall`.
    pub call_threshold: String,
    /// Placeholder emitted when a target overlaps 0 `values` rows and `drop_empty == false` (ignored for `count`).
    pub empty_value: String,
    /// When `true`, omit target rows overlapping 0 `values` rows.
    pub drop_empty: bool,
    /// Guardrail for silent chromosome-naming convention mismatches.
    pub chrom_mismatch_policy: ChromMismatchPolicy,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            operation: Operation::Mean,
            value_column: 4,
            call_threshold: "0.5".to_string(),
            empty_value: ".".to_string(),
            drop_empty: false,
            chrom_mismatch_policy: ChromMismatchPolicy::Reject,
        }
    }
}

impl Config {
    /// Validate all scientific configuration invariants and return the exact
    /// parsed `callThreshold` decimal.
    pub fn validate(&self) -> Result<ExactDecimal, Error> {
        if self.value_column < 4 {
            return Err(Error::InvalidConfig(format!(
                "`valueColumn` must be an integer >= 4 (got {})",
                self.value_column
            )));
        }
        if self.empty_value.is_empty() {
            return Err(Error::InvalidConfig(
                "`emptyValue` must be a non-empty string".to_string(),
            ));
        }
        if self.empty_value.len() > MAX_EMPTY_VALUE_BYTES {
            return Err(Error::InvalidConfig(format!(
                "`emptyValue` must be at most {MAX_EMPTY_VALUE_BYTES} bytes"
            )));
        }
        if self
            .empty_value
            .bytes()
            .any(|b| matches!(b, b'\t' | b'\r' | b'\n'))
        {
            return Err(Error::InvalidConfig(
                "`emptyValue` must not contain tab, carriage return, or newline characters"
                    .to_string(),
            ));
        }
        ExactDecimal::parse_str(&self.call_threshold).ok_or_else(|| {
            Error::InvalidConfig(
                "`callThreshold` must be a valid exact base-10 decimal string".to_string(),
            )
        })
    }
}

/// Execution limits (Constitution Articles 4 & 6). Enforced independently per
/// input stream (`targets` and `values`) to bound memory without altering
/// scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes allowed for a single input line.
    pub max_line_bytes: usize,
    /// Maximum number of BED intervals permitted per input stream (`targets` or `values`).
    pub max_records: usize,
}

impl Limits {
    pub const DEFAULT_MAX_LINE_BYTES: usize = BedIoLimits::DEFAULT_MAX_LINE_BYTES;
    pub const DEFAULT_MAX_RECORDS: usize = BedIoLimits::DEFAULT_MAX_RECORDS;

    pub const fn new(max_line_bytes: usize, max_records: usize) -> Self {
        Self {
            max_line_bytes,
            max_records,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Self::DEFAULT_MAX_LINE_BYTES, Self::DEFAULT_MAX_RECORDS)
    }
}

/// Exact execution summary returned alongside the mapped BED4+ byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MapReport {
    pub targets_read: u64,
    pub values_read: u64,
    pub emitted_records: u64,
    pub covered_targets: u64,
    pub uncovered_targets: u64,
}

/// Structured error returned by `moonwater.bed-map`.
#[derive(Debug)]
pub enum Error {
    /// Malformed BED3+ input, compressed input, limit exceeded in `bedio`, or reader I/O error on a port.
    BedIo {
        port: &'static str,
        source: BedIoError,
    },
    /// A `values` data row has fewer than `valueColumn` tab-separated fields.
    InvalidValueColumn {
        value_column: usize,
        found: usize,
        line: u64,
        record: u64,
    },
    /// A `values` data row has a non-numeric or out-of-range token in `valueColumn`.
    InvalidNumericValue {
        value_column: usize,
        line: u64,
        record: u64,
    },
    /// `targets` and `values` both have `>= 1` interval, share 0 exact chromosomes,
    /// and at least one pair matches after canonical normalization under
    /// [`ChromMismatchPolicy::Reject`].
    ChromNamingMismatch {
        targets_chrom: String,
        values_chrom: String,
    },
    /// Invalid scientific configuration JSON or parameter value.
    InvalidConfig(String),
    /// Exact integer/decimal arithmetic overflowed `i128`/`u128`.
    Overflow,
    /// Output writer I/O error.
    Io(io::Error),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource or arithmetic limit.
    pub fn is_limit(&self) -> bool {
        match self {
            Error::Overflow => true,
            Error::BedIo { source, .. } => source.is_limit(),
            Error::InvalidValueColumn { .. }
            | Error::InvalidNumericValue { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Io(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BedIo { port, source } => write!(f, "port `{port}`: {source}"),
            // PHI-safe diagnostics (ADR-0010): never echo raw BED row fields or tokens.
            Error::InvalidValueColumn {
                value_column,
                found,
                line,
                record,
            } => write!(
                f,
                "port `values`: expected at least {value_column} tab-separated columns, found {found} (line {line}) (record {record})"
            ),
            Error::InvalidNumericValue {
                value_column,
                line,
                record,
            } => write!(
                f,
                "port `values`: invalid base-10 numeric value in column {value_column} (line {line}) (record {record})"
            ),
            Error::ChromNamingMismatch {
                targets_chrom,
                values_chrom,
            } => write!(
                f,
                "chromosome naming mismatch: targets and values share 0 exact chromosomes, \
                 but targets `{targets_chrom}` and values `{values_chrom}` match after canonical normalization \
                 (harmonize contig names or set chromMismatchPolicy to `ignore`)"
            ),
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Error::Overflow => write!(f, "exact decimal arithmetic overflowed i128/u128 bounds"),
            Error::Io(err) => write!(f, "output I/O error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::BedIo { source, .. } => Some(source),
            Error::Io(err) => Some(err),
            Error::InvalidValueColumn { .. }
            | Error::InvalidNumericValue { .. }
            | Error::ChromNamingMismatch { .. }
            | Error::InvalidConfig(_)
            | Error::Overflow => None,
        }
    }
}

fn extract_value_column(extra_fields: Option<&[u8]>, value_column: usize) -> Result<&[u8], usize> {
    let Some(extra) = extra_fields else {
        return Err(3);
    };
    let target_idx = value_column - 4;
    let mut found = 3usize;
    for (idx, field) in extra.split(|&b| b == b'\t').enumerate() {
        found += 1;
        if idx == target_idx {
            return Ok(field);
        }
    }
    Err(found)
}

fn parse_value_field(
    extra_fields: Option<&[u8]>,
    config: &Config,
    line: u64,
    rec_idx: u64,
) -> Result<ExactDecimal, Error> {
    if config.operation == Operation::Count {
        return Ok(ExactDecimal::ZERO);
    }
    let raw_field = extract_value_column(extra_fields, config.value_column).map_err(|found| {
        Error::InvalidValueColumn {
            value_column: config.value_column,
            found,
            line,
            record: rec_idx,
        }
    })?;
    ExactDecimal::parse_bytes(raw_field).ok_or(Error::InvalidNumericValue {
        value_column: config.value_column,
        line,
        record: rec_idx,
    })
}

fn update_min_mismatch(
    current: &mut Option<(String, String)>,
    targets_chrom: &str,
    values_chrom: &str,
) {
    let replace = match current {
        None => true,
        Some((cur_t, cur_v)) => {
            (targets_chrom.as_bytes(), values_chrom.as_bytes())
                < (cur_t.as_bytes(), cur_v.as_bytes())
        }
    };
    if replace {
        *current = Some((targets_chrom.to_string(), values_chrom.to_string()));
    }
}

/// Map and aggregate numeric values from plain-text BED3+/BED4+ `values_reader`
/// onto plain-text BED3+ `targets_reader`, writing `<target_line>\t<aggregate>\n`
/// in exact `targets` input order to `writer`.
///
/// Both streams are always completely parsed and validated against `limits`.
///
/// Indexes `targets` in per-chromosome static augmented interval trees and
/// streams `values` in a single pass with `O(|targets|)` working memory for
/// all non-`median` operations.
pub fn map_intervals<RT: BufRead, RV: BufRead, W: Write>(
    targets_reader: RT,
    values_reader: RV,
    mut writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<MapReport, Error> {
    let threshold = config.validate()?;
    let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);

    // 1. Parse, validate, and index `targets` into per-chromosome interval trees.
    let mut acc = TargetAccumulationState::from_targets_reader(
        targets_reader,
        config.clone(),
        threshold,
        bed_limits,
    )?;

    // 2. Stream `values` in a single pass without buffering all value rows in RAM.
    let mut values_bed = BedReader::with_limits(values_reader, bed_limits);
    let mut record = BedRecord::default();
    while values_bed
        .read_record(&mut record)
        .map_err(|source| Error::BedIo {
            port: "values",
            source,
        })?
    {
        let line = values_bed.lines_read();
        let rec_idx = values_bed.records_read() - 1;
        acc.observe_value(&record, values_bed.current_extra_fields(), line, rec_idx)?;
    }
    let values_read = values_bed.records_read();

    // 3. Enforce `chromMismatchPolicy` before writing any bytes, then emit in target order.
    emit_targets_to_writer(
        acc.targets,
        values_read,
        &acc.config,
        acc.threshold,
        acc.check_mismatch,
        acc.shared_exact,
        acc.min_mismatch,
        &mut writer,
    )
}

fn add_exact(a: ExactDecimal, b: ExactDecimal) -> Result<ExactDecimal, Error> {
    if a.mantissa == 0 {
        return Ok(b);
    }
    if b.mantissa == 0 {
        return Ok(a);
    }
    if a.scale == 0 && b.scale == 0 {
        let total = a.mantissa.checked_add(b.mantissa).ok_or(Error::Overflow)?;
        return Ok(ExactDecimal {
            mantissa: total,
            scale: 0,
        });
    }
    let max_scale = a.scale.max(b.scale);
    let a_scaled = if a.scale == max_scale {
        a.mantissa
    } else {
        let factor = 10i128
            .checked_pow(u32::from(max_scale - a.scale))
            .ok_or(Error::Overflow)?;
        a.mantissa.checked_mul(factor).ok_or(Error::Overflow)?
    };
    let b_scaled = if b.scale == max_scale {
        b.mantissa
    } else {
        let factor = 10i128
            .checked_pow(u32::from(max_scale - b.scale))
            .ok_or(Error::Overflow)?;
        b.mantissa.checked_mul(factor).ok_or(Error::Overflow)?
    };
    let total = a_scaled.checked_add(b_scaled).ok_or(Error::Overflow)?;
    Ok(normalize_decimal(total, max_scale))
}

#[derive(Debug, Clone)]
enum TargetAccumulator {
    Count(u64),
    Sum { count: u64, sum: ExactDecimal },
    Min { count: u64, min: ExactDecimal },
    Max { count: u64, max: ExactDecimal },
    Median(Vec<ExactDecimal>),
}

impl TargetAccumulator {
    fn new(op: Operation) -> Self {
        match op {
            Operation::Count => TargetAccumulator::Count(0),
            Operation::Sum | Operation::Mean | Operation::ThresholdCall => TargetAccumulator::Sum {
                count: 0,
                sum: ExactDecimal::ZERO,
            },
            Operation::Min => TargetAccumulator::Min {
                count: 0,
                min: ExactDecimal::ZERO,
            },
            Operation::Max => TargetAccumulator::Max {
                count: 0,
                max: ExactDecimal::ZERO,
            },
            Operation::Median => TargetAccumulator::Median(Vec::new()),
        }
    }

    fn observe(&mut self, value: ExactDecimal) -> Result<(), Error> {
        match self {
            TargetAccumulator::Count(c) => {
                *c += 1;
                Ok(())
            }
            TargetAccumulator::Sum { count, sum } => {
                *sum = add_exact(*sum, value)?;
                *count += 1;
                Ok(())
            }
            TargetAccumulator::Min { count, min } => {
                if *count == 0 || value < *min {
                    *min = value;
                }
                *count += 1;
                Ok(())
            }
            TargetAccumulator::Max { count, max } => {
                if *count == 0 || value > *max {
                    *max = value;
                }
                *count += 1;
                Ok(())
            }
            TargetAccumulator::Median(vals) => {
                vals.push(value);
                Ok(())
            }
        }
    }

    fn hit_count(&self) -> u64 {
        match self {
            TargetAccumulator::Count(c) => *c,
            TargetAccumulator::Sum { count, .. }
            | TargetAccumulator::Min { count, .. }
            | TargetAccumulator::Max { count, .. } => *count,
            TargetAccumulator::Median(vals) => vals.len() as u64,
        }
    }

    fn format(
        &mut self,
        config: &Config,
        threshold: ExactDecimal,
        agg_buf: &mut String,
    ) -> Result<(), Error> {
        agg_buf.clear();
        match self {
            TargetAccumulator::Count(c) => {
                let _ = write!(agg_buf, "{c}");
                Ok(())
            }
            TargetAccumulator::Min { min, .. } => {
                format_ratio_fixed6(min.mantissa, 1, min.scale, agg_buf)
            }
            TargetAccumulator::Max { max, .. } => {
                format_ratio_fixed6(max.mantissa, 1, max.scale, agg_buf)
            }
            TargetAccumulator::Sum { count, sum } => match config.operation {
                Operation::Sum => format_ratio_fixed6(sum.mantissa, 1, sum.scale, agg_buf),
                Operation::Mean => {
                    format_ratio_fixed6(sum.mantissa, u128::from(*count), sum.scale, agg_buf)
                }
                Operation::ThresholdCall => {
                    let called = mean_ge_threshold(*sum, *count, threshold)?;
                    agg_buf.push(if called { '1' } else { '0' });
                    Ok(())
                }
                _ => unreachable!("Sum accumulator only used for Sum, Mean, and ThresholdCall"),
            },
            TargetAccumulator::Median(vals) => {
                vals.sort_unstable();
                let len = vals.len();
                if len % 2 == 1 {
                    let med = vals[len / 2];
                    format_ratio_fixed6(med.mantissa, 1, med.scale, agg_buf)
                } else {
                    let pair_sum = sum_exact(&[vals[len / 2 - 1], vals[len / 2]])?;
                    format_ratio_fixed6(pair_sum.mantissa, 2, pair_sum.scale, agg_buf)
                }
            }
        }
    }
}

struct TargetRow {
    raw_line: Vec<u8>,
    acc: TargetAccumulator,
}

#[derive(Debug, Clone, Copy)]
struct TargetIndexEntry {
    start: u64,
    end: u64,
    subtree_max_end: u64,
    target_idx: usize,
}

fn build_target_interval_tree(entries: &mut [TargetIndexEntry]) -> u64 {
    if entries.is_empty() {
        return 0;
    }
    let mid = entries.len() / 2;
    let left_max = build_target_interval_tree(&mut entries[..mid]);
    let right_max = build_target_interval_tree(&mut entries[mid + 1..]);
    let max_end = entries[mid].end.max(left_max).max(right_max);
    entries[mid].subtree_max_end = max_end;
    max_end
}

fn query_target_overlaps(
    entries: &[TargetIndexEntry],
    v_start: u64,
    v_end: u64,
    mut visit: impl FnMut(usize) -> Result<(), Error>,
) -> Result<(), Error> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut stack: [(usize, usize); 65] = [(0, 0); 65];
    let mut sp = 0usize;
    stack[sp] = (0, entries.len());
    sp += 1;

    while sp > 0 {
        sp -= 1;
        let (lo, hi) = stack[sp];
        if lo >= hi {
            continue;
        }
        let mid = lo + (hi - lo) / 2;
        let node = &entries[mid];
        if node.subtree_max_end <= v_start {
            continue;
        }
        if node.start < v_end && mid + 1 < hi {
            stack[sp] = (mid + 1, hi);
            sp += 1;
        }
        if node.start < v_end && v_start < node.end {
            visit(node.target_idx)?;
        }
        if lo < mid {
            stack[sp] = (lo, mid);
            sp += 1;
        }
    }
    Ok(())
}

const BED_MAGIC_LEN: usize = 6;

fn bed_looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

struct SharedLineFeed {
    inbox: Arc<Mutex<Vec<u8>>>,
    local: Vec<u8>,
    pos: usize,
}

impl SharedLineFeed {
    fn new(inbox: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            inbox,
            local: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for SharedLineFeed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for SharedLineFeed {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.local.len() {
            self.local.clear();
            self.pos = 0;
            let mut inbox = self.inbox.lock().expect("bed-map line feed poisoned");
            std::mem::swap(&mut self.local, &mut *inbox);
        }
        Ok(&self.local[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
    }
}

struct PushBedValues {
    inbox: Arc<Mutex<Vec<u8>>>,
    reader: BedReader<SharedLineFeed>,
    record: BedRecord,
    max_line_bytes: usize,
    prefix: [u8; BED_MAGIC_LEN],
    prefix_len: usize,
    magic_checked: bool,
    pending_line: Vec<u8>,
}

impl PushBedValues {
    fn new(bed_limits: BedIoLimits) -> Self {
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let feed = SharedLineFeed::new(Arc::clone(&inbox));
        Self {
            inbox,
            reader: BedReader::with_limits(feed, bed_limits),
            record: BedRecord::default(),
            max_line_bytes: bed_limits.max_line_bytes,
            prefix: [0u8; BED_MAGIC_LEN],
            prefix_len: 0,
            magic_checked: false,
            pending_line: Vec::new(),
        }
    }

    fn drain(
        &mut self,
        on_record: &mut impl FnMut(&BedRecord, Option<&[u8]>, u64, u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        while self
            .reader
            .read_record(&mut self.record)
            .map_err(|source| Error::BedIo {
                port: "values",
                source,
            })?
        {
            let line = self.reader.lines_read();
            let rec_idx = self.reader.records_read() - 1;
            on_record(
                &self.record,
                self.reader.current_extra_fields(),
                line,
                rec_idx,
            )?;
        }
        Ok(())
    }

    fn feed_bytes(
        &mut self,
        bytes: &[u8],
        on_record: &mut impl FnMut(&BedRecord, Option<&[u8]>, u64, u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let max_line = self.max_line_bytes;
        let tail = if let Some(last_nl) = bytes.iter().rposition(|&b| b == b'\n') {
            {
                let mut buf = self.inbox.lock().expect("bed-map line feed poisoned");
                buf.extend_from_slice(&self.pending_line);
                buf.extend_from_slice(&bytes[..=last_nl]);
            }
            self.pending_line.clear();
            self.drain(on_record)?;
            &bytes[last_nl + 1..]
        } else {
            bytes
        };

        if !tail.is_empty() {
            let exceed = self
                .pending_line
                .len()
                .checked_add(tail.len())
                .is_none_or(|n| {
                    !(n <= max_line
                        || (max_line < usize::MAX
                            && n == max_line + 1
                            && tail.last() == Some(&b'\r')))
                });
            if exceed {
                let take = max_line
                    .saturating_sub(self.pending_line.len())
                    .saturating_add(2)
                    .min(tail.len());
                {
                    let mut buf = self.inbox.lock().expect("bed-map line feed poisoned");
                    buf.extend_from_slice(&self.pending_line);
                    buf.extend_from_slice(&tail[..take]);
                }
                self.pending_line.clear();
                self.drain(on_record)?;
            } else {
                self.pending_line.extend_from_slice(tail);
            }
        }
        Ok(())
    }

    fn push(
        &mut self,
        mut chunk: &[u8],
        on_record: &mut impl FnMut(&BedRecord, Option<&[u8]>, u64, u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if chunk.is_empty() {
            return Ok(());
        }
        if !self.magic_checked {
            let need = BED_MAGIC_LEN - self.prefix_len;
            let take = chunk.len().min(need);
            self.prefix[self.prefix_len..self.prefix_len + take].copy_from_slice(&chunk[..take]);
            self.prefix_len += take;
            chunk = &chunk[take..];
            if self.prefix_len < BED_MAGIC_LEN {
                return Ok(());
            }
            self.magic_checked = true;
            let pref = self.prefix;
            if bed_looks_compressed(&pref) {
                {
                    let mut buf = self.inbox.lock().expect("bed-map line feed poisoned");
                    buf.extend_from_slice(&pref);
                }
                self.drain(on_record)?;
                return Ok(());
            }
            self.feed_bytes(&pref, on_record)?;
        }
        if !chunk.is_empty() {
            self.feed_bytes(chunk, on_record)?;
        }
        Ok(())
    }

    fn finish(
        mut self,
        on_record: &mut impl FnMut(&BedRecord, Option<&[u8]>, u64, u64) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        if !self.magic_checked {
            self.magic_checked = true;
            if self.prefix_len > 0 {
                let len = self.prefix_len;
                let pref = self.prefix;
                {
                    let mut buf = self.inbox.lock().expect("bed-map line feed poisoned");
                    buf.extend_from_slice(&pref[..len]);
                }
                self.drain(on_record)?;
            }
        } else if !self.pending_line.is_empty() {
            {
                let mut buf = self.inbox.lock().expect("bed-map line feed poisoned");
                buf.extend_from_slice(&self.pending_line);
            }
            self.pending_line.clear();
            self.drain(on_record)?;
        }
        Ok(self.reader.records_read())
    }
}

struct TargetAccumulationState {
    config: Config,
    threshold: ExactDecimal,
    targets: Vec<TargetRow>,
    chrom_to_id: HashMap<String, usize>,
    chrom_trees: Vec<Vec<TargetIndexEntry>>,
    last_chrom: String,
    last_chrom_valid: bool,
    last_chrom_id: Option<usize>,
    check_mismatch: bool,
    targets_norm_to_min_chrom: HashMap<String, String>,
    shared_exact: bool,
    min_mismatch: Option<(String, String)>,
}

impl TargetAccumulationState {
    fn from_targets_reader<R: BufRead>(
        targets_reader: R,
        config: Config,
        threshold: ExactDecimal,
        bed_limits: BedIoLimits,
    ) -> Result<Self, Error> {
        let mut targets_bed = BedReader::with_limits(targets_reader, bed_limits);
        let mut record = BedRecord::default();
        let mut targets: Vec<TargetRow> = Vec::new();
        let mut chrom_to_id: HashMap<String, usize> = HashMap::new();
        let mut chrom_trees: Vec<Vec<TargetIndexEntry>> = Vec::new();

        while targets_bed
            .read_record(&mut record)
            .map_err(|source| Error::BedIo {
                port: "targets",
                source,
            })?
        {
            let idx = targets.len();
            targets.push(TargetRow {
                raw_line: targets_bed.current_line().to_vec(),
                acc: TargetAccumulator::new(config.operation),
            });
            let entry = TargetIndexEntry {
                start: record.start,
                end: record.end,
                subtree_max_end: record.end,
                target_idx: idx,
            };
            if let Some(&cid) = chrom_to_id.get(record.chrom.as_str()) {
                chrom_trees[cid].push(entry);
            } else {
                let cid = chrom_trees.len();
                chrom_to_id.insert(record.chrom.clone(), cid);
                chrom_trees.push(vec![entry]);
            }
        }

        for entries in &mut chrom_trees {
            entries.sort_unstable_by_key(|e| (e.start, e.end));
            build_target_interval_tree(entries);
        }

        let check_mismatch =
            config.chrom_mismatch_policy == ChromMismatchPolicy::Reject && !targets.is_empty();
        let mut targets_norm_to_min_chrom: HashMap<String, String> = HashMap::new();
        if check_mismatch {
            for chrom in chrom_to_id.keys() {
                let norm = normalize_chrom(chrom);
                match targets_norm_to_min_chrom.get_mut(&norm) {
                    Some(existing) => {
                        if chrom.as_bytes() < existing.as_bytes() {
                            existing.clear();
                            existing.push_str(chrom);
                        }
                    }
                    None => {
                        targets_norm_to_min_chrom.insert(norm, chrom.clone());
                    }
                }
            }
        }

        Ok(Self {
            config,
            threshold,
            targets,
            chrom_to_id,
            chrom_trees,
            last_chrom: String::new(),
            last_chrom_valid: false,
            last_chrom_id: None,
            check_mismatch,
            targets_norm_to_min_chrom,
            shared_exact: !check_mismatch,
            min_mismatch: None,
        })
    }

    fn observe_value(
        &mut self,
        record: &BedRecord,
        extra_fields: Option<&[u8]>,
        line: u64,
        rec_idx: u64,
    ) -> Result<(), Error> {
        let value = parse_value_field(extra_fields, &self.config, line, rec_idx)?;
        let chrom_id = if self.last_chrom_valid && self.last_chrom == record.chrom {
            self.last_chrom_id
        } else {
            let cid = self.chrom_to_id.get(record.chrom.as_str()).copied();
            self.last_chrom.clear();
            self.last_chrom.push_str(&record.chrom);
            self.last_chrom_valid = true;
            self.last_chrom_id = cid;
            cid
        };
        match chrom_id {
            Some(cid) => {
                if self.check_mismatch && !self.shared_exact {
                    self.shared_exact = true;
                    self.min_mismatch = None;
                }
                let entries = &self.chrom_trees[cid];
                if !entries.is_empty() && record.end > entries[0].start {
                    query_target_overlaps(entries, record.start, record.end, |target_idx| {
                        self.targets[target_idx].acc.observe(value)
                    })?;
                }
            }
            None => {
                if self.check_mismatch && !self.shared_exact {
                    let norm = normalize_chrom(&record.chrom);
                    if let Some(target_chrom) = self.targets_norm_to_min_chrom.get(&norm) {
                        update_min_mismatch(&mut self.min_mismatch, target_chrom, &record.chrom);
                    }
                }
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_targets_to_writer<W: Write>(
    targets: Vec<TargetRow>,
    values_read: u64,
    config: &Config,
    threshold: ExactDecimal,
    check_mismatch: bool,
    shared_exact: bool,
    min_mismatch: Option<(String, String)>,
    writer: &mut W,
) -> Result<MapReport, Error> {
    let targets_read = targets.len() as u64;
    if check_mismatch && values_read > 0 && !shared_exact {
        if let Some((targets_chrom, values_chrom)) = min_mismatch {
            return Err(Error::ChromNamingMismatch {
                targets_chrom,
                values_chrom,
            });
        }
    }

    let mut agg_buf = String::with_capacity(32);
    let mut emitted_records: u64 = 0;
    let mut covered_targets: u64 = 0;
    let mut uncovered_targets: u64 = 0;

    for mut target in targets {
        let hit_count = target.acc.hit_count();
        if hit_count == 0 {
            uncovered_targets += 1;
            if config.drop_empty {
                continue;
            }
            agg_buf.clear();
            if config.operation == Operation::Count {
                agg_buf.push('0');
            } else {
                agg_buf.push_str(&config.empty_value);
            }
        } else {
            covered_targets += 1;
            target.acc.format(config, threshold, &mut agg_buf)?;
        }

        emitted_records += 1;
        writer.write_all(&target.raw_line).map_err(Error::Io)?;
        writer.write_all(b"\t").map_err(Error::Io)?;
        writer.write_all(agg_buf.as_bytes()).map_err(Error::Io)?;
        writer.write_all(b"\n").map_err(Error::Io)?;
    }

    writer.flush().map_err(Error::Io)?;
    Ok(MapReport {
        targets_read,
        values_read,
        emitted_records,
        covered_targets,
        uncovered_targets,
    })
}

struct StreamingValuesState {
    acc: TargetAccumulationState,
    values_feed: PushBedValues,
}

struct ReadyToEmitState {
    config: Config,
    threshold: ExactDecimal,
    targets: Vec<TargetRow>,
    values_read: u64,
    check_mismatch: bool,
    shared_exact: bool,
    min_mismatch: Option<(String, String)>,
}

struct ReceivingTargetsState {
    config: Config,
    threshold: ExactDecimal,
    limits: Limits,
    decoder: PushBedDecoder,
    targets: Vec<TargetRow>,
    chrom_to_id: HashMap<String, usize>,
    chrom_trees: Vec<Vec<TargetIndexEntry>>,
}

enum BedMapStreamPhase {
    ReceivingTargets(Box<ReceivingTargetsState>),
    StreamingValues(Box<StreamingValuesState>),
    ReadyToEmit(Box<ReadyToEmitState>),
    Poisoned,
}

/// Push-based incremental `moonwater.bed-map` session (`moonwater-stream-v1`).
///
/// Ingests port `targets` (plain-text BED3+) incrementally via [`PushBedDecoder`],
/// builds per-chromosome interval trees on [`Self::end_targets`], then streams port
/// `values` (plain-text BED3+/BED4+) line-by-line during [`Self::push_values`] updating
/// per-target accumulators in `O(num_targets)` RAM (for all non-median operations),
/// and emits exact canonical BED4+ output in [`Self::finish`].
pub struct BedMapStream {
    phase: BedMapStreamPhase,
}

impl BedMapStream {
    /// Validate `config` and construct a push-streaming `bed-map` session.
    pub fn new(config: Config, limits: Limits) -> Result<Self, Error> {
        let threshold = config.validate()?;
        let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
        let decoder = PushBedDecoder::with_limits(bed_limits);
        Ok(Self {
            phase: BedMapStreamPhase::ReceivingTargets(Box::new(ReceivingTargetsState {
                config,
                threshold,
                limits,
                decoder,
                targets: Vec::new(),
                chrom_to_id: HashMap::new(),
                chrom_trees: Vec::new(),
            })),
        })
    }

    /// Push a chunk of plain-text BED3+ bytes to port `targets`.
    pub fn push_targets(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let res = match &mut self.phase {
            BedMapStreamPhase::ReceivingTargets(state) => {
                let op = state.config.operation;
                let targets = &mut state.targets;
                let chrom_to_id = &mut state.chrom_to_id;
                let chrom_trees = &mut state.chrom_trees;
                state
                    .decoder
                    .push(chunk, &mut |record, raw_line, _line, _idx| {
                        let idx = targets.len();
                        targets.push(TargetRow {
                            raw_line: raw_line.to_vec(),
                            acc: TargetAccumulator::new(op),
                        });
                        let entry = TargetIndexEntry {
                            start: record.start,
                            end: record.end,
                            subtree_max_end: record.end,
                            target_idx: idx,
                        };
                        if let Some(&cid) = chrom_to_id.get(record.chrom.as_str()) {
                            chrom_trees[cid].push(entry);
                        } else {
                            let cid = chrom_trees.len();
                            chrom_to_id.insert(record.chrom.clone(), cid);
                            chrom_trees.push(vec![entry]);
                        }
                        Ok::<(), Error>(())
                    })
                    .map_err(|e| match e {
                        PushBedError::Decode(source) => Error::BedIo {
                            port: "targets",
                            source,
                        },
                        PushBedError::Callback(ce) => ce,
                    })
            }
            BedMapStreamPhase::Poisoned => {
                return Err(Error::InvalidConfig(
                    "bed-map stream has already failed".to_string(),
                ));
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "cannot push port `targets` after targets EOF".to_string(),
                ));
            }
        };
        if res.is_err() {
            self.phase = BedMapStreamPhase::Poisoned;
        }
        res
    }

    /// Signal EOF on port `targets`, build per-chromosome target interval trees,
    /// and prepare to stream port `values`.
    pub fn end_targets(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, BedMapStreamPhase::Poisoned);
        match phase {
            BedMapStreamPhase::ReceivingTargets(state) => {
                let ReceivingTargetsState {
                    config,
                    threshold,
                    limits,
                    mut decoder,
                    mut targets,
                    mut chrom_to_id,
                    mut chrom_trees,
                } = *state;
                let op = config.operation;
                decoder
                    .finish(&mut |record, raw_line, _line, _idx| {
                        let idx = targets.len();
                        targets.push(TargetRow {
                            raw_line: raw_line.to_vec(),
                            acc: TargetAccumulator::new(op),
                        });
                        let entry = TargetIndexEntry {
                            start: record.start,
                            end: record.end,
                            subtree_max_end: record.end,
                            target_idx: idx,
                        };
                        if let Some(&cid) = chrom_to_id.get(record.chrom.as_str()) {
                            chrom_trees[cid].push(entry);
                        } else {
                            let cid = chrom_trees.len();
                            chrom_to_id.insert(record.chrom.clone(), cid);
                            chrom_trees.push(vec![entry]);
                        }
                        Ok::<(), Error>(())
                    })
                    .map_err(|e| match e {
                        PushBedError::Decode(source) => Error::BedIo {
                            port: "targets",
                            source,
                        },
                        PushBedError::Callback(ce) => ce,
                    })?;
                for entries in &mut chrom_trees {
                    entries.sort_unstable_by_key(|e| (e.start, e.end));
                    build_target_interval_tree(entries);
                }
                let check_mismatch = config.chrom_mismatch_policy == ChromMismatchPolicy::Reject
                    && !targets.is_empty();
                let mut targets_norm_to_min_chrom: HashMap<String, String> = HashMap::new();
                if check_mismatch {
                    for chrom in chrom_to_id.keys() {
                        let norm = normalize_chrom(chrom);
                        match targets_norm_to_min_chrom.get_mut(&norm) {
                            Some(existing) => {
                                if chrom.as_bytes() < existing.as_bytes() {
                                    existing.clear();
                                    existing.push_str(chrom);
                                }
                            }
                            None => {
                                targets_norm_to_min_chrom.insert(norm, chrom.clone());
                            }
                        }
                    }
                }
                let acc = TargetAccumulationState {
                    config,
                    threshold,
                    targets,
                    chrom_to_id,
                    chrom_trees,
                    last_chrom: String::new(),
                    last_chrom_valid: false,
                    last_chrom_id: None,
                    check_mismatch,
                    targets_norm_to_min_chrom,
                    shared_exact: !check_mismatch,
                    min_mismatch: None,
                };
                let bed_limits = BedIoLimits::new(limits.max_line_bytes, limits.max_records);
                self.phase = BedMapStreamPhase::StreamingValues(Box::new(StreamingValuesState {
                    acc,
                    values_feed: PushBedValues::new(bed_limits),
                }));
                Ok(())
            }
            BedMapStreamPhase::Poisoned => Err(Error::InvalidConfig(
                "bed-map stream has already failed".to_string(),
            )),
            other => {
                self.phase = other;
                Err(Error::InvalidConfig(
                    "port `targets` has already reached EOF".to_string(),
                ))
            }
        }
    }

    /// Push a chunk of plain-text BED3+/BED4+ bytes to port `values`.
    pub fn push_values(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let BedMapStreamPhase::StreamingValues(state) = &mut self.phase else {
            return Err(Error::InvalidConfig(
                "port `values` is not active".to_string(),
            ));
        };
        let acc = &mut state.acc;
        state
            .values_feed
            .push(chunk, &mut |rec, extra, line, rec_idx| {
                acc.observe_value(rec, extra, line, rec_idx)
            })
    }

    /// Signal EOF on port `values`, validate any trailing record, and drop the
    /// values parser and interval trees before final emission.
    pub fn end_values(&mut self) -> Result<(), Error> {
        let phase = std::mem::replace(&mut self.phase, BedMapStreamPhase::Poisoned);
        match phase {
            BedMapStreamPhase::StreamingValues(mut state) => {
                let acc = &mut state.acc;
                let values_read = state.values_feed.finish(&mut |rec, extra, line, rec_idx| {
                    acc.observe_value(rec, extra, line, rec_idx)
                })?;

                self.phase = BedMapStreamPhase::ReadyToEmit(Box::new(ReadyToEmitState {
                    config: state.acc.config,
                    threshold: state.acc.threshold,
                    targets: state.acc.targets,
                    values_read,
                    check_mismatch: state.acc.check_mismatch,
                    shared_exact: state.acc.shared_exact,
                    min_mismatch: state.acc.min_mismatch,
                }));
                Ok(())
            }
            _ => Err(Error::InvalidConfig(
                "port `values` is not active".to_string(),
            )),
        }
    }

    /// Enforce `chromMismatchPolicy`, emit final BED4+ rows in exact `targets`
    /// input order to `writer`, and return [`MapReport`].
    pub fn finish<W: Write>(self, mut writer: W) -> Result<MapReport, Error> {
        let BedMapStreamPhase::ReadyToEmit(state) = self.phase else {
            return Err(Error::InvalidConfig(
                "cannot finish bed-map stream before both `targets` and `values` reach EOF"
                    .to_string(),
            ));
        };

        emit_targets_to_writer(
            state.targets,
            state.values_read,
            &state.config,
            state.threshold,
            state.check_mismatch,
            state.shared_exact,
            state.min_mismatch,
            &mut writer,
        )
    }
}

/// Parse scientific configuration JSON for `moonwater.bed-map` v1.0.0.
///
/// Accepts a JSON object with optional:
/// - `"operation"`: `"count" | "sum" | "mean" | "median" | "min" | "max" | "threshold_call"` (default `"mean"`)
/// - `"valueColumn"`: integer `>= 4` (default `4`)
/// - `"callThreshold"`: exact base-10 decimal string (default `"0.5"`)
/// - `"emptyValue"`: non-empty string without `\t`, `\r`, or `\n` (default `"."`)
/// - `"dropEmpty"`: boolean (default `false`)
/// - `"chromMismatchPolicy"`: `"reject" | "ignore"` (default `"reject"`)
///
/// Rejects unknown keys, duplicate keys, wrong JSON types, invalid values,
/// non-object JSON, invalid UTF-8, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser::new(text.as_bytes());
    p.skip_ws();
    p.expect_byte(b'{')?;
    p.skip_ws();

    let mut operation: Option<Operation> = None;
    let mut value_column: Option<usize> = None;
    let mut call_threshold: Option<String> = None;
    let mut empty_value: Option<String> = None;
    let mut drop_empty: Option<bool> = None;
    let mut chrom_mismatch_policy: Option<ChromMismatchPolicy> = None;

    if p.peek() != Some(b'}') {
        loop {
            p.skip_ws();
            let key = p.parse_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();
            match key.as_str() {
                "operation" => {
                    if operation.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `operation`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    operation = Some(Operation::parse(&raw)?);
                }
                "valueColumn" => {
                    if value_column.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `valueColumn`".to_string(),
                        ));
                    }
                    let raw = p.parse_u64("valueColumn")?;
                    let col = usize::try_from(raw).map_err(|_| {
                        Error::InvalidConfig(format!(
                            "`valueColumn` exceeds platform range (`{raw}`)"
                        ))
                    })?;
                    value_column = Some(col);
                }
                "callThreshold" => {
                    if call_threshold.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `callThreshold`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    call_threshold = Some(raw);
                }
                "emptyValue" => {
                    if empty_value.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `emptyValue`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    empty_value = Some(raw);
                }
                "dropEmpty" => {
                    if drop_empty.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `dropEmpty`".to_string(),
                        ));
                    }
                    drop_empty = Some(p.parse_bool("dropEmpty")?);
                }
                "chromMismatchPolicy" => {
                    if chrom_mismatch_policy.is_some() {
                        return Err(Error::InvalidConfig(
                            "duplicate key `chromMismatchPolicy`".to_string(),
                        ));
                    }
                    let raw = p.parse_string()?;
                    chrom_mismatch_policy = Some(ChromMismatchPolicy::parse(&raw)?);
                }
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "unknown config key `{other}`"
                    )));
                }
            }
            p.skip_ws();
            match p.peek() {
                Some(b',') => {
                    p.pos += 1;
                }
                Some(b'}') => break,
                _ => {
                    return Err(Error::InvalidConfig(
                        "expected `,` or `}` in config object".to_string(),
                    ));
                }
            }
        }
    }

    p.expect_byte(b'}')?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing bytes after config object".to_string(),
        ));
    }

    let defaults = Config::default();
    let config = Config {
        operation: operation.unwrap_or(defaults.operation),
        value_column: value_column.unwrap_or(defaults.value_column),
        call_threshold: call_threshold.unwrap_or(defaults.call_threshold),
        empty_value: empty_value.unwrap_or(defaults.empty_value),
        drop_empty: drop_empty.unwrap_or(defaults.drop_empty),
        chrom_mismatch_policy: chrom_mismatch_policy.unwrap_or(defaults.chrom_mismatch_policy),
    };
    config.validate()?;
    Ok(config)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), Error> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{}` at byte {}",
                expected as char, self.pos
            ))),
        }
    }

    fn parse_u64(&mut self, field: &str) -> Result<u64, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be a non-negative integer"
            )));
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(Error::InvalidConfig(format!(
                        "`{field}` has leading zero in JSON integer"
                    )));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(Error::InvalidConfig(format!(
                    "`{field}` must be a non-negative integer"
                )));
            }
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(Error::InvalidConfig(format!(
                "`{field}` must be an integer, not a floating-point number"
            )));
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidConfig("invalid UTF-8".to_string()))?;
        slice
            .parse::<u64>()
            .map_err(|_| Error::InvalidConfig(format!("`{field}` exceeds u64 range (`{slice}`)")))
    }

    fn parse_bool(&mut self, field: &str) -> Result<bool, Error> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(Error::InvalidConfig(format!(
                "`{field}` must be a boolean (`true` or `false`)"
            )))
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| {
                        Error::InvalidConfig("unterminated escape in config string".to_string())
                    })?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported escape sequence in config string".to_string(),
                            ));
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in config string".to_string(),
                    ));
                }
                other => {
                    if other < 0x80 {
                        out.push(other as char);
                    } else {
                        let start = self.pos - 1;
                        let tail = std::str::from_utf8(&self.bytes[start..])
                            .map_err(|_| Error::InvalidConfig("invalid UTF-8".to_string()))?;
                        let ch = tail.chars().next().expect("non-empty UTF-8");
                        self.pos = start + ch.len_utf8();
                        out.push(ch);
                    }
                }
            }
        }
        Err(Error::InvalidConfig(
            "unterminated string in config".to_string(),
        ))
    }
}

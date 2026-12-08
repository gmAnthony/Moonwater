//! Moonwater Microtool: `moonwater.seq-revcomp`
//! Version: `0.1.0`
//! Contract: `specs/tools/seq-revcomp-v1.md` (Numerical profile: Exact)
//! License: `MIT OR Apache-2.0`
//! Dependencies: `moonwater-seqio` (internal, 0 external dependencies)
//!
//! Provenance notice: This module is designed to be inspected and copied
//! directly into your own codebase. If you modify this file, update its
//! provenance identifier—upstream Moonwater conformance evidence applies only
//! to the unmodified `0.1.0` implementation.
//!
//! # Example
//!
//! ```
//! use moonwater_seq_revcomp::{
//!     revcomp_sequences, Alphabet, Config, Format, Limits, UnknownBytePolicy,
//! };
//!
//! let fasta: &[u8] = b">primer1\nAACGtRY\n";
//! let config = Config {
//!     format: Format::Fasta,
//!     alphabet: Alphabet::Dna,
//!     unknown_byte_policy: UnknownBytePolicy::Reject,
//!     line_width: 0,
//! };
//! let mut out = Vec::new();
//! let report = revcomp_sequences(fasta, &mut out, &config, &Limits::default())?;
//! assert_eq!(report.records, 1);
//! assert_eq!(report.bases, 7);
//! assert_eq!(out, b">primer1\nRYaCGTT\n");
//! # Ok::<(), moonwater_seq_revcomp::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::io::{BufRead, Write};
use std::num::NonZeroUsize;

use moonwater_seqio::{
    Error as SeqIoError, ErrorKind as SeqIoErrorKind, FastaReader, FastaRecord, FastaWriter,
    FastqReader, FastqRecord, FastqWriter, LineWidth, ReaderLimits,
};

/// Input and output sequence format. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Fasta,
    Fastq,
}

impl Format {
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Fasta => "fasta",
            Format::Fastq => "fastq",
        }
    }
}

/// Nucleic-acid IUPAC complement alphabet. Explicit scientific choice—never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alphabet {
    /// DNA IUPAC alphabet (`A <-> T`, `a <-> t`; `U`/`u` is outside the alphabet).
    Dna,
    /// RNA IUPAC alphabet (`A <-> U`, `a <-> u`; `T`/`t` is outside the alphabet).
    Rna,
}

impl Alphabet {
    pub const fn as_str(self) -> &'static str {
        match self {
            Alphabet::Dna => "dna",
            Alphabet::Rna => "rna",
        }
    }
}

/// Policy for printable ASCII sequence bytes outside the selected IUPAC alphabet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownBytePolicy {
    /// Fail with `Error::InvalidAlphabetByte` (exit code 2). Default—prevents silent corruption.
    Reject,
    /// Preserve the non-IUPAC byte unchanged while still reversing its position.
    Keep,
}

impl UnknownBytePolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            UnknownBytePolicy::Reject => "reject",
            UnknownBytePolicy::Keep => "keep",
        }
    }
}

/// Scientific configuration for `moonwater.seq-revcomp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub format: Format,
    pub alphabet: Alphabet,
    pub unknown_byte_policy: UnknownBytePolicy,
    /// FASTA sequence line wrap width (`0` = unwrapped; must be `0` for FASTQ).
    pub line_width: usize,
}

impl Config {
    /// Maximum declared FASTA wrap width.
    pub const MAX_LINE_WIDTH: usize = 1_000_000;

    /// Validate scientific configuration invariants.
    pub fn validate(&self) -> Result<(), Error> {
        if self.line_width > Self::MAX_LINE_WIDTH {
            return Err(Error::InvalidConfig(format!(
                "lineWidth must be from 0 through {}",
                Self::MAX_LINE_WIDTH
            )));
        }
        if self.format == Format::Fastq && self.line_width != 0 {
            return Err(Error::InvalidConfig(
                "lineWidth must be 0 when format is `fastq` (FASTQ is always four-line unwrapped)"
                    .to_string(),
            ));
        }
        Ok(())
    }

    fn fasta_line_width(&self) -> LineWidth {
        match NonZeroUsize::new(self.line_width) {
            Some(width) => LineWidth::Wrap(width),
            None => LineWidth::Unwrapped,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: Format::Fasta,
            alphabet: Alphabet::Dna,
            unknown_byte_policy: UnknownBytePolicy::Reject,
            line_width: 0,
        }
    }
}

/// Execution limits (Article 4 & 6). Bound memory without changing scientific results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum bytes held for a single record by `moonwater-seqio`.
    pub max_record_bytes: usize,
}

impl Limits {
    pub const fn new(max_record_bytes: usize) -> Self {
        Self { max_record_bytes }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(ReaderLimits::DEFAULT_MAX_RECORD_BYTES)
    }
}

/// Exact accounting report returned alongside the reverse-complemented byte stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RevCompReport {
    pub records: u64,
    pub bases: u64,
}

/// Structured error returned by `moonwater.seq-revcomp`.
#[derive(Debug)]
pub enum Error {
    /// Malformed FASTA/FASTQ input, compressed input, or underlying I/O error.
    SeqIo(SeqIoError),
    /// A sequence byte fell outside the configured DNA/RNA IUPAC alphabet under `Reject`.
    InvalidAlphabetByte {
        alphabet: Alphabet,
        byte: u8,
        record: u64,
        position: usize,
    },
    /// Invalid scientific configuration.
    InvalidConfig(String),
}

impl Error {
    /// Returns `true` when the failure was caused by an execution resource limit.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Error::SeqIo(err) if matches!(err.kind(), SeqIoErrorKind::RecordTooLarge { .. })
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SeqIo(err) => write!(f, "{err}"),
            Error::InvalidAlphabetByte {
                alphabet,
                byte,
                record,
                position,
            } => {
                if byte.is_ascii_graphic() {
                    write!(
                        f,
                        "byte '{}' (0x{byte:02X}) at record {record} position {position} is outside the {} IUPAC alphabet",
                        *byte as char,
                        alphabet.as_str()
                    )
                } else {
                    write!(
                        f,
                        "byte 0x{byte:02X} at record {record} position {position} is outside the {} IUPAC alphabet",
                        alphabet.as_str()
                    )
                }
            }
            Error::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::SeqIo(err) => Some(err),
            Error::InvalidAlphabetByte { .. } | Error::InvalidConfig(_) => None,
        }
    }
}

impl From<SeqIoError> for Error {
    fn from(err: SeqIoError) -> Self {
        Error::SeqIo(err)
    }
}

const fn build_complement_table(a_pair: u8, keep_unknown: bool) -> [u8; 256] {
    let mut table = [0u8; 256];
    if keep_unknown {
        let mut i = 0;
        while i < 256 {
            table[i] = i as u8;
            i += 1;
        }
    }
    let a_pair_lower = a_pair + 32;
    table[b'A' as usize] = a_pair;
    table[a_pair as usize] = b'A';
    table[b'a' as usize] = a_pair_lower;
    table[a_pair_lower as usize] = b'a';
    table[b'C' as usize] = b'G';
    table[b'G' as usize] = b'C';
    table[b'c' as usize] = b'g';
    table[b'g' as usize] = b'c';
    table[b'R' as usize] = b'Y';
    table[b'Y' as usize] = b'R';
    table[b'r' as usize] = b'y';
    table[b'y' as usize] = b'r';
    table[b'S' as usize] = b'S';
    table[b's' as usize] = b's';
    table[b'W' as usize] = b'W';
    table[b'w' as usize] = b'w';
    table[b'K' as usize] = b'M';
    table[b'M' as usize] = b'K';
    table[b'k' as usize] = b'm';
    table[b'm' as usize] = b'k';
    table[b'B' as usize] = b'V';
    table[b'V' as usize] = b'B';
    table[b'b' as usize] = b'v';
    table[b'v' as usize] = b'b';
    table[b'D' as usize] = b'H';
    table[b'H' as usize] = b'D';
    table[b'd' as usize] = b'h';
    table[b'h' as usize] = b'd';
    table[b'N' as usize] = b'N';
    table[b'n' as usize] = b'n';
    table
}

const DNA_REJECT_TABLE: [u8; 256] = build_complement_table(b'T', false);
const RNA_REJECT_TABLE: [u8; 256] = build_complement_table(b'U', false);
const DNA_KEEP_TABLE: [u8; 256] = build_complement_table(b'T', true);
const RNA_KEEP_TABLE: [u8; 256] = build_complement_table(b'U', true);

/// Return the exact IUPAC complement of `byte` under `alphabet`, preserving ASCII case.
///
/// Returns `None` for any byte outside the 30-symbol IUPAC table (15 uppercase +
/// 15 lowercase) of the selected alphabet.
#[inline]
pub const fn complement_byte(byte: u8, alphabet: Alphabet) -> Option<u8> {
    let comp = match alphabet {
        Alphabet::Dna => DNA_REJECT_TABLE[byte as usize],
        Alphabet::Rna => RNA_REJECT_TABLE[byte as usize],
    };
    if comp == 0 {
        None
    } else {
        Some(comp)
    }
}

/// Reverse-complement `seq` in place in `O(seq.len())` time and `O(1)` extra space.
///
/// Uses branchless 256-byte IUPAC lookup tables and scans left-to-right under
/// `UnknownBytePolicy::Reject` so the lowest offending byte position is always
/// reported deterministically.
pub fn revcomp_in_place(
    seq: &mut [u8],
    alphabet: Alphabet,
    policy: UnknownBytePolicy,
    record: u64,
) -> Result<(), Error> {
    match policy {
        UnknownBytePolicy::Keep => {
            let table = match alphabet {
                Alphabet::Dna => &DNA_KEEP_TABLE,
                Alphabet::Rna => &RNA_KEEP_TABLE,
            };
            let mut lo = 0;
            let mut hi = seq.len();
            while lo < hi {
                hi -= 1;
                let left = table[seq[lo] as usize];
                let right = table[seq[hi] as usize];
                seq[lo] = right;
                seq[hi] = left;
                lo += 1;
            }
            Ok(())
        }
        UnknownBytePolicy::Reject => {
            let table = match alphabet {
                Alphabet::Dna => &DNA_REJECT_TABLE,
                Alphabet::Rna => &RNA_REJECT_TABLE,
            };
            for (position, slot) in seq.iter_mut().enumerate() {
                let comp = table[*slot as usize];
                if comp == 0 {
                    return Err(Error::InvalidAlphabetByte {
                        alphabet,
                        byte: *slot,
                        record,
                        position,
                    });
                }
                *slot = comp;
            }
            seq.reverse();
            Ok(())
        }
    }
}

/// Stream-reverse-complement plain-text FASTA or FASTQ records with O(1) record memory.
///
/// Preserves record order, verbatim headers, and sequence case; reverses FASTQ
/// quality bytes in lockstep with sequences.
pub fn revcomp_sequences<R: BufRead, W: Write>(
    reader: R,
    writer: W,
    config: &Config,
    limits: &Limits,
) -> Result<RevCompReport, Error> {
    config.validate()?;
    let reader_limits = ReaderLimits::new(limits.max_record_bytes);
    let mut report = RevCompReport::default();

    match config.format {
        Format::Fasta => {
            let mut r = FastaReader::with_limits(reader, reader_limits);
            let mut w = FastaWriter::new(writer, config.fasta_line_width());
            let mut rec = FastaRecord::default();
            while r.read_record(&mut rec)? {
                revcomp_in_place(
                    &mut rec.seq,
                    config.alphabet,
                    config.unknown_byte_policy,
                    report.records,
                )?;
                w.write(&rec)?;
                report.records += 1;
                report.bases += rec.seq.len() as u64;
            }
            w.flush()?;
        }
        Format::Fastq => {
            let mut r = FastqReader::with_limits(reader, reader_limits);
            let mut w = FastqWriter::new(writer);
            let mut rec = FastqRecord::default();
            while r.read_record(&mut rec)? {
                revcomp_in_place(
                    &mut rec.seq,
                    config.alphabet,
                    config.unknown_byte_policy,
                    report.records,
                )?;
                rec.qual.reverse();
                w.write(&rec)?;
                report.records += 1;
                report.bases += rec.seq.len() as u64;
            }
            w.flush()?;
        }
    }

    Ok(report)
}

/// Parse scientific configuration JSON for `moonwater.seq-revcomp`.
///
/// Requires `format`, `alphabet`, `unknownBytePolicy`, and `lineWidth`.
/// Rejects unknown keys, duplicate keys, nested values, and trailing bytes.
pub fn parse_config(bytes: &[u8]) -> Result<Config, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidConfig("config is not valid UTF-8".to_string()))?;
    let mut p = JsonParser { s: text, i: 0 };
    p.skip_ws();
    p.expect('{')?;
    p.skip_ws();
    if p.peek() == Some('}') {
        return Err(Error::InvalidConfig(
            "config is missing format, alphabet, unknownBytePolicy, and lineWidth".to_string(),
        ));
    }

    let mut format: Option<Format> = None;
    let mut alphabet: Option<Alphabet> = None;
    let mut unknown_byte_policy: Option<UnknownBytePolicy> = None;
    let mut line_width: Option<usize> = None;

    loop {
        p.skip_ws();
        let key = p.parse_string()?;
        p.skip_ws();
        p.expect(':')?;
        p.skip_ws();
        match key.as_str() {
            "format" => {
                if format.is_some() {
                    return Err(Error::InvalidConfig("duplicate field `format`".to_string()));
                }
                let val = p.parse_string()?;
                format = Some(match val.as_str() {
                    "fasta" => Format::Fasta,
                    "fastq" => Format::Fastq,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported format `{other}`; expected `fasta` or `fastq`"
                        )));
                    }
                });
            }
            "alphabet" => {
                if alphabet.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `alphabet`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                alphabet = Some(match val.as_str() {
                    "dna" => Alphabet::Dna,
                    "rna" => Alphabet::Rna,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported alphabet `{other}`; expected `dna` or `rna`"
                        )));
                    }
                });
            }
            "unknownBytePolicy" => {
                if unknown_byte_policy.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `unknownBytePolicy`".to_string(),
                    ));
                }
                let val = p.parse_string()?;
                unknown_byte_policy = Some(match val.as_str() {
                    "reject" => UnknownBytePolicy::Reject,
                    "keep" => UnknownBytePolicy::Keep,
                    other => {
                        return Err(Error::InvalidConfig(format!(
                            "unsupported unknownBytePolicy `{other}`; expected `reject` or `keep`"
                        )));
                    }
                });
            }
            "lineWidth" => {
                if line_width.is_some() {
                    return Err(Error::InvalidConfig(
                        "duplicate field `lineWidth`".to_string(),
                    ));
                }
                let raw = p.parse_u64()?;
                let width = usize::try_from(raw)
                    .map_err(|_| Error::InvalidConfig("lineWidth exceeds platform usize".into()))?;
                line_width = Some(width);
            }
            other => {
                return Err(Error::InvalidConfig(format!(
                    "unknown config field `{other}`"
                )));
            }
        }
        p.skip_ws();
        match p.peek() {
            Some(',') => {
                p.i += 1;
            }
            Some('}') => {
                p.i += 1;
                break;
            }
            _ => {
                return Err(Error::InvalidConfig(
                    "expected `,` or `}` in config object".to_string(),
                ));
            }
        }
    }

    p.skip_ws();
    if p.i != p.s.len() {
        return Err(Error::InvalidConfig(
            "unexpected trailing content after JSON object".to_string(),
        ));
    }

    let config = Config {
        format: format.ok_or_else(|| Error::InvalidConfig("missing required `format`".into()))?,
        alphabet: alphabet
            .ok_or_else(|| Error::InvalidConfig("missing required `alphabet`".into()))?,
        unknown_byte_policy: unknown_byte_policy
            .ok_or_else(|| Error::InvalidConfig("missing required `unknownBytePolicy`".into()))?,
        line_width: line_width
            .ok_or_else(|| Error::InvalidConfig("missing required `lineWidth`".into()))?,
    };
    config.validate()?;
    Ok(config)
}

/// Minimal zero-dependency JSON parser for flat config objects (strings and non-negative integers).
struct JsonParser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if matches!(c, ' ' | '\t' | '\n' | '\r') {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), Error> {
        match self.peek() {
            Some(c) if c == expected => {
                self.i += c.len_utf8();
                Ok(())
            }
            _ => Err(Error::InvalidConfig(format!(
                "expected `{expected}` in JSON config"
            ))),
        }
    }

    fn parse_string(&mut self) -> Result<String, Error> {
        self.expect('"')?;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.i += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(esc) = self.peek() else {
                        return Err(Error::InvalidConfig("unterminated escape in JSON".into()));
                    };
                    self.i += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        _ => {
                            return Err(Error::InvalidConfig(
                                "unsupported JSON string escape".into(),
                            ));
                        }
                    }
                }
                c if (c as u32) < 0x20 => {
                    return Err(Error::InvalidConfig(
                        "unescaped control character in JSON string".into(),
                    ));
                }
                c => out.push(c),
            }
        }
        Err(Error::InvalidConfig(
            "unterminated JSON string in config".to_string(),
        ))
    }

    fn parse_u64(&mut self) -> Result<u64, Error> {
        let start = self.i;
        if self.peek() == Some('-') {
            return Err(Error::InvalidConfig(
                "integer config field must be non-negative".to_string(),
            ));
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.i += 1;
            } else {
                break;
            }
        }
        if self.i == start {
            return Err(Error::InvalidConfig(
                "expected non-negative integer in JSON config".to_string(),
            ));
        }
        let digits = &self.s[start..self.i];
        if digits.len() > 1 && digits.starts_with('0') {
            return Err(Error::InvalidConfig(
                "leading zeros are not allowed in JSON integers".to_string(),
            ));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(Error::InvalidConfig(
                "floating-point numbers are not allowed for integer fields".to_string(),
            ));
        }
        digits
            .parse::<u64>()
            .map_err(|_| Error::InvalidConfig("integer config value overflowed u64".to_string()))
    }
}

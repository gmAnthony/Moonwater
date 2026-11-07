//! fasta-subseq: extract named regions from a FASTA stream in one pass.
//!
//! Contract: `docs/contracts/fasta-subseq.md` (draft). Numerical profile: Exact.
//! Coordinates are 1-based and closed, as in `samtools faidx`.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Write};
use std::num::NonZeroUsize;

use moonwater_cli_support::{
    no_value, note, open_input, parse_u64, print_version, Arg, Args, Code, ToolError,
};
use moonwater_seqio::{FastaReader, FastaRecord, FastaWriter, LineWidth};

pub const TOOL: &str = "fasta-subseq";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Version of the scientific behavior, independent of the package version.
pub const ALGORITHM: &str = "fasta-subseq/1";

/// Default `--max-buffer`: 1 GiB. An execution setting; it never changes output.
pub const DEFAULT_MAX_BUFFER: u64 = 1 << 30;
/// Default line width, matching `samtools faidx`.
pub const DEFAULT_WRAP: usize = 60;

const E_REGION_SYNTAX: Code = Code::Tool("E_REGION_SYNTAX");
const E_REGION_RANGE: Code = Code::Tool("E_REGION_RANGE");
const E_REGION_NOT_FOUND: Code = Code::Tool("E_REGION_NOT_FOUND");
const E_DUPLICATE_ID: Code = Code::Tool("E_DUPLICATE_ID");
const E_BUFFER_LIMIT: Code = Code::Tool("E_BUFFER_LIMIT");

/// A ranged request: record id and 1-based closed coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub name: Vec<u8>,
    pub start: u64,
    pub end: u64,
}

/// One requested region, with every interpretation its text allows.
///
/// `a:1-5` could mean the whole record named `a:1-5` or bases 1 to 5 of `a`.
/// Both are kept until the input ends; an exact whole-record match wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub text: String,
    pub whole: Option<Vec<u8>>,
    pub range: Option<Range>,
}

fn syntax(text: &str, why: &str) -> ToolError {
    ToolError::new(E_REGION_SYNTAX, format!("region '{text}': {why}"))
}

/// Parse `start-end`. `Ok(None)` means the text is not range-shaped at all.
fn parse_range_suffix(text: &str, suffix: &str) -> Result<Option<(u64, u64)>, ToolError> {
    let range_shaped = !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'-' || b == b',');
    if !range_shaped {
        return Ok(None);
    }
    let (s, e) = suffix
        .split_once('-')
        .ok_or_else(|| syntax(text, "expected start-end"))?;
    let num = |v: &str| -> Result<u64, ToolError> {
        if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
            return Err(syntax(
                text,
                "coordinates must be plain integers, like 10-20",
            ));
        }
        v.parse()
            .map_err(|_| syntax(text, "coordinate is too large"))
    };
    let (start, end) = (num(s)?, num(e)?);
    if start == 0 {
        return Err(syntax(
            text,
            "coordinates are 1-based; start must be at least 1",
        ));
    }
    if start > end {
        return Err(syntax(text, "start is greater than end"));
    }
    Ok(Some((start, end)))
}

impl Region {
    pub fn parse(text: &str) -> Result<Region, ToolError> {
        if text.is_empty() {
            return Err(syntax(text, "empty region"));
        }
        // Braced form: `{name}` or `{name}:start-end`. No ambiguity.
        if let Some(rest) = text.strip_prefix('{') {
            let close = rest.find('}').ok_or_else(|| syntax(text, "missing '}'"))?;
            let name = &rest[..close];
            if name.is_empty() {
                return Err(syntax(text, "empty name"));
            }
            let after = &rest[close + 1..];
            if after.is_empty() {
                return Ok(Region {
                    text: text.into(),
                    whole: Some(name.as_bytes().to_vec()),
                    range: None,
                });
            }
            let suffix = after
                .strip_prefix(':')
                .ok_or_else(|| syntax(text, "expected ':' after '}'"))?;
            let (start, end) = parse_range_suffix(text, suffix)?
                .ok_or_else(|| syntax(text, "expected start-end after ':'"))?;
            return Ok(Region {
                text: text.into(),
                whole: None,
                range: Some(Range {
                    name: name.as_bytes().to_vec(),
                    start,
                    end,
                }),
            });
        }
        let whole = Some(text.as_bytes().to_vec());
        let Some((name, suffix)) = text.rsplit_once(':') else {
            return Ok(Region {
                text: text.into(),
                whole,
                range: None,
            });
        };
        match parse_range_suffix(text, suffix)? {
            None => Ok(Region {
                text: text.into(),
                whole,
                range: None,
            }),
            Some(_) if name.is_empty() => Err(syntax(text, "empty name")),
            Some((start, end)) => Ok(Region {
                text: text.into(),
                whole,
                range: Some(Range {
                    name: name.as_bytes().to_vec(),
                    start,
                    end,
                }),
            }),
        }
    }
}

/// What a ranged interpretation found in its record.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RangeHit {
    Bases {
        seq: Vec<u8>,
        clipped_from: Option<u64>,
    },
    StartPastEnd {
        len: u64,
    },
}

#[derive(Debug, Default)]
struct Found {
    whole: Option<Vec<u8>>,
    range: Option<RangeHit>,
}

/// One extracted region ready to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extract {
    pub header: Vec<u8>,
    pub seq: Vec<u8>,
    /// A warning to print, such as an end coordinate clipped to the record length.
    pub warning: Option<String>,
}

/// Read all of `input` and resolve every region, in request order.
///
/// Nothing is written until the whole input has been read, so a missing name
/// or a bad range never leaves partial output.
pub fn extract<R: BufRead>(
    regions: &[Region],
    input: R,
    max_buffer: u64,
) -> Result<Vec<Extract>, ToolError> {
    // id -> (region index, is_whole)
    let mut wanted: HashMap<&[u8], Vec<(usize, bool)>> = HashMap::new();
    for (i, r) in regions.iter().enumerate() {
        if let Some(w) = &r.whole {
            wanted.entry(w.as_slice()).or_default().push((i, true));
        }
        if let Some(rg) = &r.range {
            wanted
                .entry(rg.name.as_slice())
                .or_default()
                .push((i, false));
        }
    }
    let mut found: Vec<Found> = regions.iter().map(|_| Found::default()).collect();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut held: u64 = 0;
    let mut hold = |n: usize, region: &Region| -> Result<(), ToolError> {
        held = held.saturating_add(n as u64);
        if held > max_buffer {
            return Err(ToolError::new(
                E_BUFFER_LIMIT,
                format!(
                    "region '{}' would hold more than --max-buffer {max_buffer} bytes",
                    region.text
                ),
            ));
        }
        Ok(())
    };

    let mut reader = FastaReader::new(input);
    let mut rec = FastaRecord::default();
    let mut index: u64 = 0;
    while reader.read_record(&mut rec)? {
        index += 1;
        let id = rec.id();
        if !seen.insert(id.to_vec()) {
            return Err(ToolError::new(
                E_DUPLICATE_ID,
                format!(
                    "record id '{}' appears more than once; extraction would be ambiguous",
                    String::from_utf8_lossy(id)
                ),
            )
            .at_record(index));
        }
        let Some(hits) = wanted.get(id) else { continue };
        let len = rec.seq.len() as u64;
        for &(i, is_whole) in hits {
            let region = &regions[i];
            if is_whole {
                hold(rec.seq.len(), region)?;
                found[i].whole = Some(rec.seq.clone());
                continue;
            }
            let Some(rg) = &region.range else { continue };
            if rg.start > len {
                found[i].range = Some(RangeHit::StartPastEnd { len });
                continue;
            }
            let end = rg.end.min(len);
            // start >= 1 and start <= end <= len, so these indices are in bounds.
            let from = (rg.start - 1) as usize;
            let to = end as usize;
            hold(to - from, region)?;
            found[i].range = Some(RangeHit::Bases {
                seq: rec.seq[from..to].to_vec(),
                clipped_from: (rg.end > len).then_some(len),
            });
        }
    }

    let mut missing = Vec::new();
    let mut out = Vec::with_capacity(regions.len());
    for (region, f) in regions.iter().zip(found) {
        if let (Some(seq), Some(name)) = (f.whole, &region.whole) {
            out.push(Extract {
                header: name.clone(),
                seq,
                warning: None,
            });
            continue;
        }
        match (f.range, &region.range) {
            (Some(RangeHit::Bases { seq, clipped_from }), Some(rg)) => {
                let mut header = rg.name.clone();
                header.extend_from_slice(format!(":{}-{}", rg.start, rg.end).as_bytes());
                let warning = clipped_from.map(|len| {
                    format!(
                        "region '{}': end {} is past the record length {len}; clipped to {len}",
                        region.text, rg.end
                    )
                });
                out.push(Extract {
                    header,
                    seq,
                    warning,
                });
            }
            (Some(RangeHit::StartPastEnd { len }), Some(rg)) => {
                return Err(ToolError::new(
                    E_REGION_RANGE,
                    format!(
                        "region '{}': start {} is past the record length {len}",
                        region.text, rg.start
                    ),
                ));
            }
            _ => missing.push(region.text.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(ToolError::new(
            E_REGION_NOT_FOUND,
            format!("no record for: {}", missing.join(", ")),
        ));
    }
    Ok(out)
}

/// Read regions from a file: one per line, surrounding whitespace ignored,
/// blank lines skipped.
pub fn read_region_file(path: &OsString) -> Result<Vec<String>, ToolError> {
    let bytes = fs::read(path).map_err(|e| {
        ToolError::new(
            Code::Io,
            format!("cannot read {}: {e}", path.to_string_lossy()),
        )
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| ToolError::usage(format!("{} is not valid UTF-8", path.to_string_lossy())))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

pub fn write_extracts<W: Write>(
    extracts: &[Extract],
    width: LineWidth,
    out: W,
) -> Result<(), ToolError> {
    let mut writer = FastaWriter::new(out, width);
    for x in extracts {
        writer.write_record(&x.header, &x.seq)?;
    }
    writer.flush()?;
    Ok(())
}

const HELP: &str = "\
fasta-subseq: extract named regions from FASTA (draft contract, not validated)

Usage: fasta-subseq [OPTIONS] REGION...

Reads the FASTA input once, without an index. Plain text only.
REGION is NAME (whole record) or NAME:START-END (1-based, inclusive), as in
samtools faidx. Use {NAME}:START-END when NAME itself contains ':'.
Regions are written in request order.

Options:
  -i, --input FILE    FASTA input; standard input when absent or '-'
  --regions FILE      more regions, one per line (after the arguments)
  --wrap N            line width, default 60; 0 means one line per sequence
  --max-buffer BYTES  refuse to hold more than this, default 1073741824
  -h, --help          show this help
  -V, --version       show tool and algorithm versions
";

pub fn main(mut args: Args) -> Result<(), ToolError> {
    let mut input = None;
    let mut texts: Vec<String> = Vec::new();
    let mut region_files = Vec::new();
    let mut wrap = DEFAULT_WRAP;
    let mut max_buffer = DEFAULT_MAX_BUFFER;
    while let Some(arg) = args.next_arg()? {
        match arg {
            Arg::Flag(f, v) => match f.as_str() {
                "i" | "input" => input = Some(OsString::from(args.value(&f, v)?)),
                "regions" => region_files.push(OsString::from(args.value(&f, v)?)),
                "wrap" => {
                    let n = parse_u64(&f, &args.value(&f, v)?)?;
                    wrap = usize::try_from(n)
                        .map_err(|_| ToolError::usage("--wrap value is too large"))?;
                }
                "max-buffer" => max_buffer = parse_u64(&f, &args.value(&f, v)?)?,
                "h" | "help" => {
                    no_value(&f, &v)?;
                    io::stdout().lock().write_all(HELP.as_bytes())?;
                    return Ok(());
                }
                "V" | "version" => {
                    no_value(&f, &v)?;
                    return print_version(TOOL, VERSION, ALGORITHM);
                }
                _ => return Err(ToolError::usage(format!("unknown option '--{f}'"))),
            },
            Arg::Positional(p) => texts.push(
                p.into_string()
                    .map_err(|_| ToolError::usage("region is not valid UTF-8"))?,
            ),
        }
    }
    for path in &region_files {
        texts.extend(read_region_file(path)?);
    }
    if texts.is_empty() {
        return Err(ToolError::usage("no regions given; see --help"));
    }
    let regions = texts
        .iter()
        .map(|t| Region::parse(t))
        .collect::<Result<Vec<_>, _>>()?;
    let width = NonZeroUsize::new(wrap).map_or(LineWidth::Unwrapped, LineWidth::Wrap);
    let extracts = extract(&regions, open_input(input.as_deref())?, max_buffer)?;
    for w in extracts.iter().filter_map(|x| x.warning.as_ref()) {
        note(TOOL, format!("warning: {w}"));
    }
    write_extracts(&extracts, width, io::BufWriter::new(io::stdout().lock()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(name: &str, start: u64, end: u64) -> Option<Range> {
        Some(Range {
            name: name.as_bytes().to_vec(),
            start,
            end,
        })
    }

    #[test]
    fn region_syntax() {
        let r = Region::parse("chr1").unwrap();
        assert_eq!((r.whole.as_deref(), r.range), (Some(&b"chr1"[..]), None));
        let r = Region::parse("chr1:5-10").unwrap();
        assert_eq!(r.whole.as_deref(), Some(&b"chr1:5-10"[..]));
        assert_eq!(r.range, range("chr1", 5, 10));
        let r = Region::parse("HLA-A*01:01:1-3").unwrap();
        assert_eq!(r.range, range("HLA-A*01:01", 1, 3));
        let r = Region::parse("{a:b}:2-2").unwrap();
        assert_eq!((r.whole, r.range), (None, range("a:b", 2, 2)));
        let r = Region::parse("{a:1-2}").unwrap();
        assert_eq!((r.whole.as_deref(), r.range), (Some(&b"a:1-2"[..]), None));
        // A non-range suffix is part of the name.
        let r = Region::parse("tig:x").unwrap();
        assert_eq!((r.whole.as_deref(), r.range), (Some(&b"tig:x"[..]), None));
        for bad in [
            "",
            "a:0-5",
            "a:6-5",
            "a:5",
            "a:5-",
            "a:-5",
            "a:1,000-2,000",
            ":1-2",
            "{a",
            "{}",
            "{a}x",
            "{a}:",
        ] {
            let e = Region::parse(bad).unwrap_err();
            assert_eq!(e.code, E_REGION_SYNTAX, "{bad}");
        }
    }

    fn run(regions: &[&str], fasta: &str) -> Result<Vec<Extract>, ToolError> {
        let regions: Vec<Region> = regions.iter().map(|t| Region::parse(t).unwrap()).collect();
        extract(&regions, fasta.as_bytes(), DEFAULT_MAX_BUFFER)
    }

    fn show(xs: &[Extract]) -> Vec<(String, String)> {
        xs.iter()
            .map(|x| {
                (
                    String::from_utf8(x.header.clone()).unwrap(),
                    String::from_utf8(x.seq.clone()).unwrap(),
                )
            })
            .collect()
    }

    const FA: &str = ">chr1 first\nACGTA\nCGTAC\n>chr2\nTTTT\n>a:1-2\nGG\n>a\nCCCC\n";

    #[test]
    fn extraction_in_request_order() {
        let xs = run(
            &["chr2:2-3", "chr1:1-1", "chr1:4-7", "chr1", "chr2:2-3"],
            FA,
        )
        .unwrap();
        assert_eq!(
            show(&xs),
            vec![
                ("chr2:2-3".into(), "TT".into()),
                ("chr1:1-1".into(), "A".into()),
                ("chr1:4-7".into(), "TACG".into()),
                ("chr1".into(), "ACGTACGTAC".into()),
                ("chr2:2-3".into(), "TT".into()),
            ]
        );
        assert!(xs.iter().all(|x| x.warning.is_none()));
    }

    #[test]
    fn whole_name_wins_over_range() {
        let xs = run(&["a:1-2", "{a}:1-2"], FA).unwrap();
        assert_eq!(
            show(&xs),
            vec![("a:1-2".into(), "GG".into()), ("a:1-2".into(), "CC".into())]
        );
    }

    #[test]
    fn end_is_clipped_with_warning() {
        let xs = run(&["chr2:3-100"], FA).unwrap();
        assert_eq!(show(&xs), vec![("chr2:3-100".into(), "TT".into())]);
        assert!(xs[0].warning.as_ref().unwrap().contains("clipped to 4"));
    }

    #[test]
    fn errors() {
        assert_eq!(run(&["chr2:5-6"], FA).unwrap_err().code, E_REGION_RANGE);
        let e = run(&["chr3", "chr1", "x:1-2"], FA).unwrap_err();
        assert_eq!(e.code, E_REGION_NOT_FOUND);
        assert!(e.message.contains("chr3, x:1-2"));
        let e = run(&["a"], ">a\nA\n>b\nC\n>a x\nG\n").unwrap_err();
        assert_eq!((e.code, e.record), (E_DUPLICATE_ID, Some(3)));
        let regions = vec![Region::parse("chr1").unwrap()];
        let e = extract(&regions, FA.as_bytes(), 9).unwrap_err();
        assert_eq!(e.code, E_BUFFER_LIMIT);
        assert!(extract(&regions, FA.as_bytes(), 10).is_ok());
        assert_eq!(run(&["a"], "a\n").unwrap_err().code, Code::Parse);
    }

    #[test]
    fn writes_wrapped_at_60_by_default() {
        let seq = "A".repeat(130);
        let xs = run(&["s"], &format!(">s\n{seq}\n")).unwrap();
        let mut out = Vec::new();
        write_extracts(
            &xs,
            LineWidth::Wrap(NonZeroUsize::new(DEFAULT_WRAP).unwrap()),
            &mut out,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<usize> = text.lines().skip(1).map(str::len).collect();
        assert_eq!(lines, vec![60, 60, 10]);
    }
}

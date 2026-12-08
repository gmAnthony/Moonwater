//! Bounded line reading over `BufRead`.

use std::io::{self, BufRead};

pub(crate) enum LineError {
    Io(io::Error),
    TooLong,
}

/// Result of reading one line.
pub(crate) enum Line {
    /// End of input before any byte of a new line.
    Eof,
    /// A line was appended to the output, without its `\n` and any trailing `\r`.
    Read,
}

/// `fill_buf` with `Interrupted` retried.
fn fill<R: BufRead>(r: &mut R) -> io::Result<&[u8]> {
    // Returning the slice from inside the retry loop is rejected by the current
    // borrow checker, so learn the length first. A second `fill_buf` with data
    // still buffered returns that data without I/O; at end of input there is
    // no second call.
    let len = loop {
        match r.fill_buf() {
            Ok(buf) => break buf.len(),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    };
    if len == 0 {
        return Ok(&[]);
    }
    r.fill_buf()
}

/// Look at the next byte without consuming it.
pub(crate) fn peek<R: BufRead>(r: &mut R) -> io::Result<Option<u8>> {
    Ok(fill(r)?.first().copied())
}

/// Read up to `N` leading bytes across as many buffer refills as needed.
///
/// Only called once the first byte is already known to be invalid, so reading
/// these bytes never disturbs valid input and makes compressed-format detection
/// independent of the underlying `BufRead` buffer capacity.
pub(crate) fn read_prefix<R: BufRead, const N: usize>(r: &mut R) -> io::Result<([u8; N], usize)> {
    let mut out = [0u8; N];
    let mut total = 0;
    while total < N {
        let buf = fill(r)?;
        if buf.is_empty() {
            break;
        }
        let take = buf.len().min(N - total);
        out[total..total + take].copy_from_slice(&buf[..take]);
        r.consume(take);
        total += take;
    }
    Ok((out, total))
}

pub(crate) fn consume_one<R: BufRead>(r: &mut R) {
    r.consume(1);
}

/// Append one line to `out`. Fails with `TooLong` before `out` would exceed
/// `cap` bytes in total.
pub(crate) fn read_line<R: BufRead>(
    r: &mut R,
    out: &mut Vec<u8>,
    cap: usize,
) -> Result<Line, LineError> {
    let start = out.len();
    let mut any = false;
    loop {
        let buf = fill(r).map_err(LineError::Io)?;
        if buf.is_empty() {
            if !any {
                return Ok(Line::Eof);
            }
            break;
        }
        any = true;
        let newline = buf.iter().position(|&b| b == b'\n');
        let take = newline.unwrap_or(buf.len());
        let new_len = out.len().checked_add(take).ok_or(LineError::TooLong)?;
        if new_len > cap {
            return Err(LineError::TooLong);
        }
        out.extend_from_slice(&buf[..take]);
        match newline {
            Some(i) => {
                r.consume(i + 1);
                break;
            }
            None => r.consume(take),
        }
    }
    if out.len() > start && out.last() == Some(&b'\r') {
        out.pop();
    }
    Ok(Line::Read)
}

/// Signatures of compressed formats this crate refuses to parse as text.
pub(crate) fn looks_compressed(prefix: &[u8]) -> bool {
    const SIGS: [&[u8]; 4] = [
        &[0x1f, 0x8b],                         // gzip
        b"BZh",                                // bzip2
        &[0x28, 0xb5, 0x2f, 0xfd],             // zstd
        &[0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00], // xz
    ];
    SIGS.iter().any(|sig| prefix.starts_with(sig))
}

/// Index of the first byte outside `0x21..=0x7E`, if any.
pub(crate) fn first_non_graphic(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|&b| !(0x21..=0x7e).contains(&b))
}

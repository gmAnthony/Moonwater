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
pub(crate) fn fill<R: BufRead>(r: &mut R) -> io::Result<&[u8]> {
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

// ---------------------------------------------------------------------------
// Zero-dependency, `#![forbid(unsafe_code)]` byte scanning helpers
//
// Compile-time hybrid matching `crates/vcfio/src/reader.rs`:
// - On `x86_64` (SSE2+) and `wasm32 +simd128`, 16-byte / 32-byte / 64-byte
//   branchless chunks lower directly to SIMD vector comparisons.
// - On scalar targets (including baseline `wasm32` compiled with `opt-level=z`
//   and no `simd128`), carry-free 8-byte `u64` SWAR avoids scalarizing wide
//   auto-vec loops while still scanning 8 bytes per word.
// ---------------------------------------------------------------------------

const LO7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
const HI: u64 = 0x8080_8080_8080_8080;
const NL_SPLAT: u64 = 0x0A0A_0A0A_0A0A_0A0A;
const ADD1: u64 = 0x0101_0101_0101_0101;
const ADD_LOW_GRAPHIC: u64 = 0x5F5F_5F5F_5F5F_5F5F; // 0x80 - 0x21

/// Carry-free 8-lane byte-equality mask (bit `8*i + 7` is 1 iff byte `i` matches).
#[inline(always)]
const fn eq_byte_mask(w: u64, splat: u64) -> u64 {
    let x = w ^ splat;
    !((x & LO7).wrapping_add(LO7) | x) & HI
}

#[inline]
fn find_newline_swar(buf: &[u8]) -> Option<usize> {
    let (chunks, rem) = buf.as_chunks::<8>();
    let mut offset = 0usize;
    for chunk in chunks {
        let m = eq_byte_mask(u64::from_le_bytes(*chunk), NL_SPLAT);
        if m != 0 {
            return Some(offset + (m.trailing_zeros() >> 3) as usize);
        }
        offset += 8;
    }
    for (i, &b) in rem.iter().enumerate() {
        if b == b'\n' {
            return Some(offset + i);
        }
    }
    None
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
#[inline(always)]
fn mask16_eq(chunk: &[u8; 16], needle: u8) -> u16 {
    let mut m = 0u16;
    let mut i = 0;
    while i < 16 {
        m |= u16::from(chunk[i] == needle) << i;
        i += 1;
    }
    m
}

#[cfg(any(test, target_arch = "x86_64", target_feature = "simd128"))]
#[inline]
fn find_newline_autovec(buf: &[u8]) -> Option<usize> {
    // Probe the first 16 bytes first so very short lines (`+\n`, short headers)
    // avoid paying for a 64-byte block load.
    let Some((first, rest)) = buf.split_first_chunk::<16>() else {
        return find_newline_swar(buf);
    };
    let m = mask16_eq(first, b'\n');
    if m != 0 {
        return Some(m.trailing_zeros() as usize);
    }

    let (blocks, rem) = rest.as_chunks::<64>();
    let mut offset = 16usize;
    for blk in blocks {
        let (lanes, _) = blk.as_chunks::<16>();
        let m0 = u64::from(mask16_eq(&lanes[0], b'\n'));
        let m1 = u64::from(mask16_eq(&lanes[1], b'\n'));
        let m2 = u64::from(mask16_eq(&lanes[2], b'\n'));
        let m3 = u64::from(mask16_eq(&lanes[3], b'\n'));
        let mask = m0 | (m1 << 16) | (m2 << 32) | (m3 << 48);
        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }
        offset += 64;
    }

    let (tail16, rem2) = rem.as_chunks::<16>();
    for lane in tail16 {
        let m = mask16_eq(lane, b'\n');
        if m != 0 {
            return Some(offset + m.trailing_zeros() as usize);
        }
        offset += 16;
    }
    find_newline_swar(rem2).map(|i| offset + i)
}

/// Index of the first `\n` byte in `buf`, if any.
#[inline]
pub(crate) fn find_newline(buf: &[u8]) -> Option<usize> {
    #[cfg(any(target_arch = "x86_64", target_feature = "simd128"))]
    {
        find_newline_autovec(buf)
    }
    #[cfg(not(any(target_arch = "x86_64", target_feature = "simd128")))]
    {
        find_newline_swar(buf)
    }
}

/// Append one line to `out`. Fails with `TooLong` before `out` would exceed
/// `cap` bytes in total (excluding `\n` and a single trailing `\r` before
/// `\n` or EOF).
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
        let newline = find_newline(buf);
        if let Some(i) = newline {
            let trailing_cr = (i > 0 && buf[i - 1] == b'\r')
                || (i == 0 && out.len() > start && out.last() == Some(&b'\r'));
            let eff_len =
                out.len().checked_add(i).ok_or(LineError::TooLong)? - usize::from(trailing_cr);
            if eff_len > cap {
                return Err(LineError::TooLong);
            }
            out.extend_from_slice(&buf[..i]);
            r.consume(i + 1);
            break;
        } else {
            let take = buf.len();
            let new_len = out.len().checked_add(take).ok_or(LineError::TooLong)?;
            let allowed = new_len <= cap
                || (cap < usize::MAX && new_len == cap + 1 && take > 0 && buf[take - 1] == b'\r');
            if !allowed {
                return Err(LineError::TooLong);
            }
            out.extend_from_slice(buf);
            r.consume(take);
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

/// Returns `true` iff `b` is outside printable ASCII `0x21..=0x7E`.
#[inline(always)]
const fn is_non_graphic(b: u8) -> bool {
    b.wrapping_sub(0x21) >= 0x5e
}

#[inline]
fn first_non_graphic_swar(bytes: &[u8]) -> Option<usize> {
    let (chunks, rem) = bytes.as_chunks::<8>();
    let mut offset = 0usize;
    for chunk in chunks {
        let w = u64::from_le_bytes(*chunk);
        // If all bytes are `< 0x80`, neither `w + 0x01..` (max `0x80`) nor
        // `w + 0x5F..` (max `0xDE`) can carry across lanes. If any byte is
        // `>= 0x80`, `w & HI` is already non-zero regardless of carries.
        let bad = (w | w.wrapping_add(ADD1) | !w.wrapping_add(ADD_LOW_GRAPHIC)) & HI;
        if bad != 0 {
            let i = chunk.iter().position(|&b| is_non_graphic(b)).unwrap();
            return Some(offset + i);
        }
        offset += 8;
    }
    for (i, &b) in rem.iter().enumerate() {
        if is_non_graphic(b) {
            return Some(offset + i);
        }
    }
    None
}

#[cfg(any(
    test,
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_feature = "simd128"
))]
#[inline]
fn first_non_graphic_autovec(bytes: &[u8]) -> Option<usize> {
    let (chunks, rem) = bytes.as_chunks::<32>();
    let mut offset = 0usize;
    for chunk in chunks {
        let mut any_bad = false;
        for &b in chunk {
            any_bad |= is_non_graphic(b);
        }
        if any_bad {
            let i = chunk.iter().position(|&b| is_non_graphic(b)).unwrap();
            return Some(offset + i);
        }
        offset += 32;
    }
    first_non_graphic_swar(rem).map(|i| offset + i)
}

/// Index of the first byte outside `0x21..=0x7E`, if any.
#[inline]
pub(crate) fn first_non_graphic(bytes: &[u8]) -> Option<usize> {
    #[cfg(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_feature = "simd128"
    ))]
    {
        first_non_graphic_autovec(bytes)
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_feature = "simd128"
    )))]
    {
        first_non_graphic_swar(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_newline_variants_match_scalar_exhaustively() {
        let mut buf = [b'A'; 160];
        for len in 0..=buf.len() {
            let slice = &mut buf[..len];
            slice.fill(b'A');
            assert_eq!(find_newline_swar(slice), None);
            assert_eq!(find_newline_autovec(slice), None);

            // Fill with Mycroft trap byte (`b'\n' ^ 1 == 0x0b`).
            slice.fill(0x0b);
            assert_eq!(find_newline_swar(slice), None);
            assert_eq!(find_newline_autovec(slice), None);

            for pos in 0..len {
                slice[pos] = b'\n';
                assert_eq!(find_newline_swar(slice), Some(pos), "len={len} pos={pos}");
                assert_eq!(
                    find_newline_autovec(slice),
                    Some(pos),
                    "len={len} pos={pos}"
                );
                // Adjacent newline after trap byte.
                if pos + 1 < len {
                    slice[pos + 1] = b'\n';
                    assert_eq!(find_newline_swar(slice), Some(pos));
                    assert_eq!(find_newline_autovec(slice), Some(pos));
                    slice[pos + 1] = 0x0b;
                }
                slice[pos] = 0x0b;
            }
        }
    }

    #[test]
    fn first_non_graphic_variants_match_scalar_exhaustively() {
        // Every single byte 0..=255 at every lane position 0..72.
        let mut buf = [b'I'; 72];
        for byte in 0u8..=255u8 {
            let expected_bad = !(0x21..=0x7e).contains(&byte);
            assert_eq!(is_non_graphic(byte), expected_bad);
            for pos in 0..buf.len() {
                buf[pos] = byte;
                let expected = if expected_bad { Some(pos) } else { None };
                assert_eq!(
                    first_non_graphic_swar(&buf),
                    expected,
                    "swar byte=0x{byte:02x} pos={pos}"
                );
                assert_eq!(
                    first_non_graphic_autovec(&buf),
                    expected,
                    "autovec byte=0x{byte:02x} pos={pos}"
                );
                // Also test when followed by 0xFF (high-bit carry stress).
                if pos + 1 < buf.len() && expected_bad {
                    buf[pos + 1] = 0xff;
                    assert_eq!(first_non_graphic_swar(&buf), Some(pos));
                    assert_eq!(first_non_graphic_autovec(&buf), Some(pos));
                    buf[pos + 1] = b'I';
                }
                buf[pos] = b'I';
            }
        }
        // Check every valid graphic byte `0x21..=0x7E` together in one slice.
        let all_valid: Vec<u8> = (0x21u8..=0x7eu8).collect();
        assert_eq!(first_non_graphic_swar(&all_valid), None);
        assert_eq!(first_non_graphic_autovec(&all_valid), None);
    }
}

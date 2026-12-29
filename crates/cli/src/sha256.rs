//! Zero-dependency, pure-Rust FIPS 180-4 SHA-256 implementation and streaming
//! I/O hashing wrappers for `moonwater-cli` provenance receipts (ADR-0008).
//!
//! `#![forbid(unsafe_code)]`, 0 external dependencies, and portable across
//! native targets, `wasm32-unknown-unknown`, and `wasm32-wasip1`.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, BufWriter, Read, Write};
use std::sync::{Arc, Mutex};

/// Mechanical-sympathy boundary I/O buffer size (256 KiB), matching ADR-0006
/// parallel batch targets and 4x 64 KiB BGZF block framing (ADR-0016).
pub const DEFAULT_IO_BUFFER_BYTES: usize = 256 * 1024;

/// Initial SHA-256 hash values (FIPS 180-4 Section 5.3.3).
const INITIAL_STATE: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// SHA-256 round constants (FIPS 180-4 Section 4.2.2).
const K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Incremental FIPS 180-4 SHA-256 hasher using `O(1)` stack memory.
#[derive(Debug, Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    /// Create a new SHA-256 hasher initialized to the FIPS 180-4 IV.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: INITIAL_STATE,
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    /// Feed a slice of bytes into the SHA-256 state.
    #[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..64].copy_from_slice(&data[..need]);
            compress(&mut self.state, &self.buf);
            self.buf_len = 0;
            data = &data[need..];
        }

        let mut chunks = data.chunks_exact(64);
        for chunk in chunks.by_ref() {
            let block: &[u8; 64] = chunk.try_into().expect("64-byte SHA-256 block");
            compress(&mut self.state, block);
        }
        let rem = chunks.remainder();

        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    /// Finalize the hash with FIPS 180-4 padding and return the 32-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bytes.wrapping_mul(8);

        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            compress(&mut self.state, &self.buf);
            self.buf_len = 0;
        }

        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        compress(&mut self.state, &self.buf);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn sha256_round(
    a: u32,
    b: u32,
    c: u32,
    d: &mut u32,
    e: u32,
    f: u32,
    g: u32,
    h: &mut u32,
    k_plus_w: u32,
) {
    let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
    let ch = g ^ (e & (f ^ g));
    let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(k_plus_w);
    let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
    let maj = (a & b) ^ (c & (a ^ b));
    let temp2 = s0.wrapping_add(maj);
    *d = d.wrapping_add(temp1);
    *h = temp1.wrapping_add(temp2);
}

#[inline(always)]
fn schedule_word(w: &mut [u32; 16], i: usize) -> u32 {
    let w1 = w[(i + 1) & 15];
    let w9 = w[(i + 9) & 15];
    let w14 = w[(i + 14) & 15];
    let s0 = w1.rotate_right(7) ^ w1.rotate_right(18) ^ (w1 >> 3);
    let s1 = w14.rotate_right(17) ^ w14.rotate_right(19) ^ (w14 >> 10);
    let next = w[i].wrapping_add(s0).wrapping_add(w9).wrapping_add(s1);
    w[i] = next;
    next
}

#[inline(always)]
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 16];
    let mut i = 0;
    while i < 16 {
        let base = i * 4;
        w[i] = u32::from_be_bytes([
            block[base],
            block[base + 1],
            block[base + 2],
            block[base + 3],
        ]);
        i += 1;
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    // Rounds 0..16: use initial 16 big-endian words directly (2 unrolled 8-round groups).
    macro_rules! eight_rounds_initial {
        ($base:expr) => {
            sha256_round(
                a,
                b,
                c,
                &mut d,
                e,
                f,
                g,
                &mut h,
                K[$base].wrapping_add(w[$base]),
            );
            sha256_round(
                h,
                a,
                b,
                &mut c,
                d,
                e,
                f,
                &mut g,
                K[$base + 1].wrapping_add(w[$base + 1]),
            );
            sha256_round(
                g,
                h,
                a,
                &mut b,
                c,
                d,
                e,
                &mut f,
                K[$base + 2].wrapping_add(w[$base + 2]),
            );
            sha256_round(
                f,
                g,
                h,
                &mut a,
                b,
                c,
                d,
                &mut e,
                K[$base + 3].wrapping_add(w[$base + 3]),
            );
            sha256_round(
                e,
                f,
                g,
                &mut h,
                a,
                b,
                c,
                &mut d,
                K[$base + 4].wrapping_add(w[$base + 4]),
            );
            sha256_round(
                d,
                e,
                f,
                &mut g,
                h,
                a,
                b,
                &mut c,
                K[$base + 5].wrapping_add(w[$base + 5]),
            );
            sha256_round(
                c,
                d,
                e,
                &mut f,
                g,
                h,
                a,
                &mut b,
                K[$base + 6].wrapping_add(w[$base + 6]),
            );
            sha256_round(
                b,
                c,
                d,
                &mut e,
                f,
                g,
                h,
                &mut a,
                K[$base + 7].wrapping_add(w[$base + 7]),
            );
        };
    }

    // Rounds 16..64: rolling 16-word message schedule in 8-round unrolled groups.
    macro_rules! eight_rounds_scheduled {
        ($kbase:expr, $wbase:expr) => {
            let w0 = schedule_word(&mut w, $wbase);
            sha256_round(a, b, c, &mut d, e, f, g, &mut h, K[$kbase].wrapping_add(w0));
            let w1 = schedule_word(&mut w, $wbase + 1);
            sha256_round(
                h,
                a,
                b,
                &mut c,
                d,
                e,
                f,
                &mut g,
                K[$kbase + 1].wrapping_add(w1),
            );
            let w2 = schedule_word(&mut w, $wbase + 2);
            sha256_round(
                g,
                h,
                a,
                &mut b,
                c,
                d,
                e,
                &mut f,
                K[$kbase + 2].wrapping_add(w2),
            );
            let w3 = schedule_word(&mut w, $wbase + 3);
            sha256_round(
                f,
                g,
                h,
                &mut a,
                b,
                c,
                d,
                &mut e,
                K[$kbase + 3].wrapping_add(w3),
            );
            let w4 = schedule_word(&mut w, $wbase + 4);
            sha256_round(
                e,
                f,
                g,
                &mut h,
                a,
                b,
                c,
                &mut d,
                K[$kbase + 4].wrapping_add(w4),
            );
            let w5 = schedule_word(&mut w, $wbase + 5);
            sha256_round(
                d,
                e,
                f,
                &mut g,
                h,
                a,
                b,
                &mut c,
                K[$kbase + 5].wrapping_add(w5),
            );
            let w6 = schedule_word(&mut w, $wbase + 6);
            sha256_round(
                c,
                d,
                e,
                &mut f,
                g,
                h,
                a,
                &mut b,
                K[$kbase + 6].wrapping_add(w6),
            );
            let w7 = schedule_word(&mut w, $wbase + 7);
            sha256_round(
                b,
                c,
                d,
                &mut e,
                f,
                g,
                h,
                &mut a,
                K[$kbase + 7].wrapping_add(w7),
            );
        };
    }

    eight_rounds_initial!(0);
    eight_rounds_initial!(8);
    eight_rounds_scheduled!(16, 0);
    eight_rounds_scheduled!(24, 8);
    eight_rounds_scheduled!(32, 0);
    eight_rounds_scheduled!(40, 8);
    eight_rounds_scheduled!(48, 0);
    eight_rounds_scheduled!(56, 8);

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

/// Format a 32-byte SHA-256 digest as 64 lowercase hexadecimal ASCII characters.
#[must_use]
pub fn hex_digest(digest: [u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Compute the lowercase hex SHA-256 digest of a byte slice in one call.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex_digest(hasher.finalize())
}

/// Stream-hash all bytes from `reader` in `O(1)` memory, returning `(sha256_hex, bytes)`.
pub fn hash_reader<R: Read>(mut reader: R) -> io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        bytes = bytes.saturating_add(n as u64);
    }
    Ok((hex_digest(hasher.finalize()), bytes))
}

/// Streaming `BufRead` wrapper that computes `(sha256_hex, byte_count)` on-the-fly
/// in `O(1)` extra memory as bytes are consumed.
///
/// Bytes are hashed exclusively when consumed (via [`Read::read`] or
/// [`BufRead::consume`]), so repeated [`BufRead::fill_buf`] peeks never
/// double-count bytes.
pub struct HashingBufReader<R: BufRead> {
    inner: R,
    hasher: Sha256,
    bytes: u64,
}

impl<R: BufRead> HashingBufReader<R> {
    #[must_use]
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    /// Consume and hash any remaining unread bytes until EOF in `O(1)` memory.
    ///
    /// Useful after early-stopping tools (such as `moonwater.seq-detect`) so
    /// receipts always bind the full input stream.
    pub fn drain_to_eof(&mut self) -> io::Result<()> {
        loop {
            let available = self.fill_buf()?.len();
            if available == 0 {
                return Ok(());
            }
            self.consume(available);
        }
    }

    /// Number of bytes hashed so far.
    #[must_use]
    pub fn bytes_hashed(&self) -> u64 {
        self.bytes
    }

    /// Snapshot `(sha256_hex, byte_count)` without consuming the reader.
    #[must_use]
    pub fn snapshot(&self) -> (String, u64) {
        (hex_digest(self.hasher.clone().finalize()), self.bytes)
    }

    /// Consume the wrapper and return `(sha256_hex, byte_count)`.
    #[must_use]
    pub fn finish(self) -> (String, u64) {
        (hex_digest(self.hasher.finalize()), self.bytes)
    }

    /// Unwrap and return the underlying reader.
    #[must_use]
    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: BufRead> Read for HashingBufReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
            self.bytes = self.bytes.saturating_add(n as u64);
        }
        Ok(n)
    }
}

impl<R: BufRead> BufRead for HashingBufReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        if amt == 0 {
            return;
        }
        if let Ok(buf) = self.inner.fill_buf() {
            let take = amt.min(buf.len());
            self.hasher.update(&buf[..take]);
            self.bytes = self.bytes.saturating_add(take as u64);
        }
        self.inner.consume(amt);
    }
}

/// Shared handle to observe `(sha256_hex, byte_count)` produced by a
/// [`SharedHashingBufReader`] even after the boxed reader has been moved into
/// an owned `Box<dyn BufRead + Send>` interface such as `run_tool_multi`.
#[derive(Debug, Clone)]
pub struct SharedHashHandle {
    state: Arc<Mutex<(Sha256, u64)>>,
}

impl SharedHashHandle {
    /// Snapshot `(sha256_hex, byte_count)` hashed so far.
    #[must_use]
    pub fn snapshot(&self) -> (String, u64) {
        let guard = self.state.lock().expect("hasher mutex not poisoned");
        (hex_digest(guard.0.clone().finalize()), guard.1)
    }
}

/// Owned `BufRead` wrapper that records consumed bytes into a [`SharedHashHandle`]
/// without per-line mutex contention (ADR-0016).
///
/// Updates are accumulated in a local SHA-256 state on the owning thread and
/// published to `state` every `DEFAULT_IO_BUFFER_BYTES` (256 KiB), at EOF,
/// via [`Self::sync_shared`], and on [`Drop`].
pub struct SharedHashingBufReader<R: BufRead> {
    inner: R,
    local_hasher: Sha256,
    local_bytes: u64,
    unsynced_bytes: usize,
    state: Arc<Mutex<(Sha256, u64)>>,
}

impl<R: BufRead> SharedHashingBufReader<R> {
    #[must_use]
    pub fn new(inner: R) -> (Self, SharedHashHandle) {
        let state = Arc::new(Mutex::new((Sha256::new(), 0u64)));
        (
            Self {
                inner,
                local_hasher: Sha256::new(),
                local_bytes: 0,
                unsynced_bytes: 0,
                state: Arc::clone(&state),
            },
            SharedHashHandle { state },
        )
    }

    /// Synchronize accumulated local digest state into [`SharedHashHandle`].
    pub fn sync_shared(&mut self) {
        if self.unsynced_bytes == 0 {
            return;
        }
        let mut guard = self.state.lock().expect("hasher mutex not poisoned");
        *guard = (self.local_hasher.clone(), self.local_bytes);
        self.unsynced_bytes = 0;
    }

    fn record_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.local_hasher.update(data);
        self.local_bytes = self.local_bytes.saturating_add(data.len() as u64);
        self.unsynced_bytes = self.unsynced_bytes.saturating_add(data.len());
        if self.unsynced_bytes >= DEFAULT_IO_BUFFER_BYTES {
            self.sync_shared();
        }
    }
}

impl<R: BufRead> Drop for SharedHashingBufReader<R> {
    fn drop(&mut self) {
        self.sync_shared();
    }
}

impl<R: BufRead> Read for SharedHashingBufReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.record_bytes(&buf[..n]);
        } else {
            self.sync_shared();
        }
        Ok(n)
    }
}

impl<R: BufRead> BufRead for SharedHashingBufReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let is_eof = self.inner.fill_buf()?.is_empty();
        if is_eof {
            self.sync_shared();
        }
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        if amt == 0 {
            return;
        }
        if let Ok(buf) = self.inner.fill_buf() {
            let take = amt.min(buf.len());
            if take > 0 {
                self.local_hasher.update(&buf[..take]);
                self.local_bytes = self.local_bytes.saturating_add(take as u64);
                self.unsynced_bytes = self.unsynced_bytes.saturating_add(take);
            }
        }
        self.inner.consume(amt);
        if self.unsynced_bytes >= DEFAULT_IO_BUFFER_BYTES {
            self.sync_shared();
        }
    }
}

/// Streaming `Write` wrapper that computes `(sha256_hex, byte_count)` on-the-fly
/// in `O(1)` extra memory as bytes are written.
#[derive(Debug)]
pub struct HashingWriter<W: Write> {
    inner: W,
    hasher: Sha256,
    bytes: u64,
}

impl<W: Write> HashingWriter<W> {
    #[must_use]
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    /// Number of bytes written and hashed so far.
    #[must_use]
    pub fn bytes_hashed(&self) -> u64 {
        self.bytes
    }

    /// Snapshot `(sha256_hex, byte_count)` without consuming the writer.
    #[must_use]
    pub fn snapshot(&self) -> (String, u64) {
        (hex_digest(self.hasher.clone().finalize()), self.bytes)
    }

    /// Consume the wrapper and return `(sha256_hex, byte_count)`.
    #[must_use]
    pub fn finish(self) -> (String, u64) {
        (hex_digest(self.hasher.finalize()), self.bytes)
    }

    /// Unwrap and return the underlying writer.
    #[must_use]
    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
            self.bytes = self.bytes.saturating_add(n as u64);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Output stream wrapper that layers a 256 KiB `BufWriter` in front of a
/// [`HashingWriter`] so SHA-256 hashes large contiguous blocks instead of
/// per-record `write_all` calls (ADR-0016).
#[derive(Debug)]
pub struct BufferedHashingWriter<W: Write> {
    inner: BufWriter<HashingWriter<W>>,
}

impl<W: Write> BufferedHashingWriter<W> {
    /// Construct a `BufferedHashingWriter` with a 256 KiB buffer.
    #[must_use]
    pub fn new(writer: W) -> Self {
        Self {
            inner: BufWriter::with_capacity(DEFAULT_IO_BUFFER_BYTES, HashingWriter::new(writer)),
        }
    }

    /// Flush buffered bytes into the underlying [`HashingWriter`] and return `(sha256_hex, bytes)`.
    pub fn finish(self) -> io::Result<(String, u64)> {
        let hashing = self.inner.into_inner().map_err(|err| err.into_error())?;
        Ok(hashing.finish())
    }
}

impl<W: Write> Write for BufferedHashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    #[test]
    fn nist_fips_180_4_test_vectors() {
        // Official NIST FIPS 180-4 / CSRC SHA-256 example vectors.
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 896-bit (112-byte) multi-block NIST FIPS 180-4 example vector.
        assert_eq!(
            sha256_hex(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            ),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );

        // 1,000,000 repetitions of 'a' (NIST FIPS 180-4 long message vector).
        let mut h = Sha256::new();
        let block = [b'a'; 1000];
        for _ in 0..1000 {
            h.update(&block);
        }
        assert_eq!(
            hex_digest(h.finalize()),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn nist_shavs_monte_carlo_and_padding_boundaries() {
        // Exact SHA-256 block-padding boundaries (1, 55, 56, 57, 63, 64, 65, 119, 120, 128 bytes)
        // cross-checked against OpenSSL / Python hashlib.
        let boundary_expected: &[(usize, &str)] = &[
            (
                1,
                "9d1e0e2d9459d06523ad13e28a4093c2316baafe7aec5b25f30eba2e113599c4",
            ),
            (
                55,
                "bf914f015cb740a4f6e96e8fa7f74f2176690cbd8a680c31edaabe960010aac2",
            ),
            (
                56,
                "00d0a20468c67ad008bc2eedefc80807244fe8ac10cd8b80daf4a4131507c7b9",
            ),
            (
                57,
                "5647d0fb96d7915154bc168d30196b90f3a5a7a7cc73d1c3b5674fafdf5d742f",
            ),
            (
                63,
                "3c1b4a8e85b28e59cebfd68ebd452e369762511123db8b33ca25c2b48c87e4e7",
            ),
            (
                64,
                "b3789bd66f7c59090ef934647fa6fd1b0c559d4b883df09800c88e543cc538c0",
            ),
            (
                65,
                "a003c517e5f4e35f2ab551b38a0e68389f8bb3073c8abe920d4d7e9d4a7324e2",
            ),
            (
                119,
                "9b094733fd1cfbe36fe43c303019f3de53ead2bb54b660ccec9104057fdd4031",
            ),
            (
                120,
                "8ede23dd142b7217bcc453861bb9916c81ebce69997663cc3f212e4ffb0ac08c",
            ),
            (
                128,
                "88d13d4dadf6d93ee67daf4dba4a7dd9c99ffde5629cc0b986a48dbfb641f536",
            ),
        ];
        for &(len, expected) in boundary_expected {
            let msg: Vec<u8> = (0..len)
                .map(|i| (i.wrapping_mul(37).wrapping_add(13) & 0xff) as u8)
                .collect();
            assert_eq!(sha256_hex(&msg), expected, "boundary len={len}");
        }

        // NIST SHAVS §6.4 Pseudorandom Monte Carlo protocol (100 outer checkpoints x
        // 1,000 chained 96-byte compressions = 100,000 SHA-256 evaluations), seeded from
        // the official NIST FIPS 180-4 SHA-256("abc") digest and cross-checked against
        // OpenSSL (Python hashlib + Node node:crypto).
        let mut h_seed = Sha256::new();
        h_seed.update(b"abc");
        let mut seed = h_seed.finalize();

        let checkpoints: &[(usize, &str)] = &[
            (
                0,
                "269003806eb0c9b55906581212ed933277f5153fd34012c82d45ce3698808257",
            ),
            (
                1,
                "6e91af19b2a03b1383b3a45af32bb87d1f6d824a8fb5b59218dfce715a53048b",
            ),
            (
                9,
                "5713933cbc26eec170869cdbc80d490dcb630ed66691ad8f2d942dcfafcd29ea",
            ),
            (
                49,
                "53e1b4bc678220e7d5b724baa52e0a691cd1c8d923fe3deb2eb5823176ede45b",
            ),
            (
                99,
                "fae3d52f23700ef0a4c30700eea322cb116f6721c4df0d8a3582ac69fa6c7c90",
            ),
        ];

        for j in 0..100usize {
            let mut md0 = seed;
            let mut md1 = seed;
            let mut md2 = seed;
            for _ in 0..1000 {
                let mut h = Sha256::new();
                h.update(&md0);
                h.update(&md1);
                h.update(&md2);
                let md_next = h.finalize();
                md0 = md1;
                md1 = md2;
                md2 = md_next;
            }
            seed = md2;
            if let Some(&(_, expected)) = checkpoints.iter().find(|&&(idx, _)| idx == j) {
                assert_eq!(hex_digest(seed), expected, "SHAVS Monte Carlo j={j}");
            }
        }
    }

    #[test]
    fn block_boundary_lengths_and_multi_chunk_equivalence() {
        let base = b"The quick brown fox jumps over the lazy dog and verifies SHA-256 block padding boundaries accurately!";
        for len in [0usize, 1, 55, 56, 57, 63, 64, 65, base.len()] {
            let msg = &base[..len];
            let expected = sha256_hex(msg);

            for chunk_size in [1usize, 2, 3, 7, 16, 63, 64, 65] {
                let mut h = Sha256::new();
                for chunk in msg.chunks(chunk_size) {
                    h.update(chunk);
                }
                assert_eq!(
                    hex_digest(h.finalize()),
                    expected,
                    "chunk mismatch for len={len}, chunk_size={chunk_size}"
                );
            }
        }
    }

    #[test]
    fn hashing_buf_reader_one_byte_reads_and_bufread_peeks_match_sha256() {
        let payload = b">seq1\nACGTACGT\n>seq2\nTTTTGGGGCCCCAAAA\n";
        let expected = sha256_hex(payload);

        // 1-byte Read::read loop.
        let mut r1 = HashingBufReader::new(Cursor::new(payload.as_slice()));
        let mut out = Vec::new();
        let mut byte = [0u8; 1];
        while r1.read(&mut byte).unwrap() == 1 {
            out.push(byte[0]);
        }
        assert_eq!(out, payload);
        assert_eq!(r1.finish(), (expected.clone(), payload.len() as u64));

        // Repeated fill_buf() peeks + 1-byte consume() + consume(0) + drain_to_eof().
        let mut r2 = HashingBufReader::new(BufReader::with_capacity(5, Cursor::new(payload)));
        let _ = r2.fill_buf().unwrap();
        let _ = r2.fill_buf().unwrap();
        r2.consume(0);
        let peek = r2.fill_buf().unwrap();
        assert_eq!(peek[0], b'>');
        r2.consume(1);
        let mut line = String::new();
        r2.read_line(&mut line).unwrap();
        assert_eq!(line, "seq1\n");
        r2.drain_to_eof().unwrap();
        assert_eq!(r2.finish(), (expected.clone(), payload.len() as u64));

        // SharedHashingBufReader behind Box<dyn BufRead + Send>.
        let (shared_reader, handle) =
            SharedHashingBufReader::new(BufReader::with_capacity(7, Cursor::new(payload)));
        let mut boxed: Box<dyn BufRead + Send> = Box::new(shared_reader);
        let mut collected = String::new();
        boxed.read_to_string(&mut collected).unwrap();
        drop(boxed);
        assert_eq!(collected.as_bytes(), payload);
        assert_eq!(handle.snapshot(), (expected, payload.len() as u64));
    }

    #[test]
    fn hashing_writer_one_byte_and_chunked_writes_match_sha256() {
        let payload = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        let expected = sha256_hex(payload);

        let mut w1 = HashingWriter::new(Vec::new());
        for b in payload {
            assert_eq!(w1.write(&[*b]).unwrap(), 1);
        }
        w1.flush().unwrap();
        let (digest1, bytes1) = w1.snapshot();
        assert_eq!(digest1, expected);
        assert_eq!(bytes1, payload.len() as u64);
        assert_eq!(w1.into_inner(), payload);

        let mut w2 = HashingWriter::new(io::sink());
        w2.write_all(payload).unwrap();
        w2.flush().unwrap();
        assert_eq!(w2.finish(), (expected.clone(), payload.len() as u64));

        let mut w3 = BufferedHashingWriter::new(Vec::new());
        for b in payload {
            w3.write_all(&[*b]).unwrap();
        }
        assert_eq!(w3.finish().unwrap(), (expected, payload.len() as u64));
    }

    #[test]
    fn shared_hashing_buf_reader_large_multi_block_syncs_cleanly() {
        let payload = vec![b'A'; DEFAULT_IO_BUFFER_BYTES * 2 + 12345];
        let expected = sha256_hex(&payload);
        let (mut reader, handle) =
            SharedHashingBufReader::new(BufReader::with_capacity(64, Cursor::new(&payload)));
        let mut line = Vec::new();
        let mut sink_len = 0usize;
        while let Ok(buf) = reader.fill_buf() {
            if buf.is_empty() {
                break;
            }
            let take = buf.len().min(40);
            line.extend_from_slice(&buf[..take]);
            sink_len += take;
            reader.consume(take);
        }
        drop(reader);
        assert_eq!(sink_len, payload.len());
        assert_eq!(handle.snapshot(), (expected, payload.len() as u64));
    }
}

//! Moonwater Helper Module: `moonwater.sha256-wasm`
//! Version: `1.0.0`
//! Contract: `docs/decisions/0030-standalone-wasm-sha256-helper.md` (FIPS 180-4 SHA-256 block compression, ADR-0030)
//! License: `MIT OR Apache-2.0`
//! Classification: Zero-dependency standalone WASM helper (`0` external crates, `0` WASM host imports,
//! zero `unsafe {}` blocks; all SHA-256 logic lives in `#[forbid(unsafe_code)] pub mod core`).
//!
//! Provenance notice: This file is designed to be inspected and copied directly
//! into your own codebase. If you modify this file, update its provenance
//! identifiers—upstream Moonwater conformance evidence applies only to the
//! unmodified `1.0.0` implementation.

#![deny(unsafe_code)]

/// Pure-Rust, `#![forbid(unsafe_code)]` FIPS 180-4 SHA-256 block compression core.
#[forbid(unsafe_code)]
pub mod core {
    use std::cell::RefCell;

    /// Static linear-memory transfer buffer capacity (256 KiB = 4,096 SHA-256 blocks).
    /// Matches Moonwater's `DEFAULT_IO_BUFFER_BYTES` (ADR-0016) so 1 MiB streaming
    /// chunks cross the JS->WASM boundary in only 4 calls.
    pub const BUF_CAP: usize = 256 * 1024;
    pub const MAX_BLOCKS: usize = BUF_CAP / 64;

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

    /// Stateless per-call scratch host residing in static linear memory (zero allocator).
    struct CompressHost {
        state: [u32; 8],
        buf: [u8; BUF_CAP],
    }

    thread_local! {
        static HOST: RefCell<CompressHost> = const {
            RefCell::new(CompressHost {
                state: [0u32; 8],
                buf: [0u8; BUF_CAP],
            })
        };
    }

    /// Compress a single 64-byte SHA-256 block into `state` (FIPS 180-4 Section 6.2.2).
    #[inline]
    pub fn compress_block(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, slot) in w[..16].iter_mut().enumerate() {
            let j = i * 4;
            *slot = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
        }
        for i in 16..64 {
            let w15 = w[i - 15];
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let w2 = w[i - 2];
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

        macro_rules! round {
            ($a:ident, $b:ident, $c:ident, $d:ident, $e:ident, $f:ident, $g:ident, $h:ident, $k:expr, $w:expr) => {{
                let s1 = $e.rotate_right(6) ^ $e.rotate_right(11) ^ $e.rotate_right(25);
                let ch = ($e & $f) ^ ((!$e) & $g);
                let temp1 = $h
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add($k)
                    .wrapping_add($w);
                let s0 = $a.rotate_right(2) ^ $a.rotate_right(13) ^ $a.rotate_right(22);
                let maj = ($a & $b) ^ ($a & $c) ^ ($b & $c);
                let temp2 = s0.wrapping_add(maj);
                $d = $d.wrapping_add(temp1);
                $h = temp1.wrapping_add(temp2);
            }};
        }

        for g8 in 0..8 {
            let base = g8 * 8;
            round!(a, b, c, d, e, f, g, h, K[base], w[base]);
            round!(h, a, b, c, d, e, f, g, K[base + 1], w[base + 1]);
            round!(g, h, a, b, c, d, e, f, K[base + 2], w[base + 2]);
            round!(f, g, h, a, b, c, d, e, K[base + 3], w[base + 3]);
            round!(e, f, g, h, a, b, c, d, K[base + 4], w[base + 4]);
            round!(d, e, f, g, h, a, b, c, K[base + 5], w[base + 5]);
            round!(c, d, e, f, g, h, a, b, K[base + 6], w[base + 6]);
            round!(b, c, d, e, f, g, h, a, K[base + 7], w[base + 7]);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    /// Compress `data.len() / 64` consecutive 64-byte blocks from `data` into `state`.
    #[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
    pub fn compress_slice(state: &mut [u32; 8], data: &[u8]) {
        for chunk in data.chunks_exact(64) {
            if let Ok(block) = <&[u8; 64]>::try_from(chunk) {
                compress_block(state, block);
            }
        }
    }

    pub fn state_ptr() -> u32 {
        HOST.with(|cell| match cell.try_borrow() {
            Ok(host) => host.state.as_ptr() as usize as u32,
            Err(_) => 0,
        })
    }

    pub fn buf_ptr() -> u32 {
        HOST.with(|cell| match cell.try_borrow() {
            Ok(host) => host.buf.as_ptr() as usize as u32,
            Err(_) => 0,
        })
    }

    pub fn compress_blocks(num_blocks: u32) -> u32 {
        let blocks = num_blocks as usize;
        if blocks > MAX_BLOCKS {
            return 1;
        }
        let byte_len = blocks * 64;
        HOST.with(|cell| match cell.try_borrow_mut() {
            Ok(mut host) => {
                let CompressHost { state, buf } = &mut *host;
                compress_slice(state, &buf[..byte_len]);
                0
            }
            Err(_) => 1,
        })
    }
}

pub use crate::core::{compress_block, compress_slice, BUF_CAP};

/// Pointer in WASM linear memory to the 8-word (`32`-byte) SHA-256 state `[u32; 8]`.
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn mw_sha256_state_ptr() -> u32 {
    core::state_ptr()
}

/// Pointer in WASM linear memory to the 256 KiB input transfer buffer.
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn mw_sha256_buf_ptr() -> u32 {
    core::buf_ptr()
}

/// Capacity in bytes of the input transfer buffer (`262,144` bytes = `4,096` blocks).
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn mw_sha256_buf_cap() -> u32 {
    BUF_CAP as u32
}

/// Compress `num_blocks` 64-byte blocks starting at `mw_sha256_buf_ptr()` into the
/// 8-word state at `mw_sha256_state_ptr()`.
///
/// Returns `0` on success, or `1` if `num_blocks > BUF_CAP / 64`.
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn mw_sha256_compress_blocks(num_blocks: u32) -> u32 {
    core::compress_blocks(num_blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H0: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    fn sha256_hex_via_compress(data: &[u8]) -> String {
        let mut state = H0;
        let full_len = (data.len() / 64) * 64;
        compress_slice(&mut state, &data[..full_len]);
        let rem = &data[full_len..];
        let mut pad = [0u8; 128];
        pad[..rem.len()].copy_from_slice(rem);
        pad[rem.len()] = 0x80;
        let pad_len = if rem.len() < 56 { 64 } else { 128 };
        let bit_len = (data.len() as u64).wrapping_mul(8);
        pad[pad_len - 8..pad_len].copy_from_slice(&bit_len.to_be_bytes());
        compress_slice(&mut state, &pad[..pad_len]);
        let mut hex = String::with_capacity(64);
        for w in state {
            hex.push_str(&format!("{w:08x}"));
        }
        hex
    }

    #[test]
    fn nist_vectors_match_fips_180_4() {
        assert_eq!(
            sha256_hex_via_compress(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex_via_compress(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex_via_compress(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex_via_compress(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            ),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
    }

    #[test]
    fn wasm_exports_reject_out_of_bounds_block_count() {
        assert_eq!(mw_sha256_buf_cap(), BUF_CAP as u32);
        assert_ne!(mw_sha256_state_ptr(), 0);
        assert_ne!(mw_sha256_buf_ptr(), 0);
        assert_eq!(mw_sha256_compress_blocks(0), 0);
        assert_eq!(
            mw_sha256_compress_blocks((crate::core::MAX_BLOCKS + 1) as u32),
            1
        );
    }
}

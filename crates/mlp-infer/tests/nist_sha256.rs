//! NIST FIPS 180-4 & SHAVS §6.4 SHA-256 conformance tests for `moonwater-mlp-infer`'s
//! zero-dependency model digest implementation (`modelSha256`).

#![forbid(unsafe_code)]

use moonwater_mlp_infer::sha256_hex;

fn decode_hex_32(hex: &str) -> [u8; 32] {
    assert_eq!(hex.len(), 64);
    let bytes = hex.as_bytes();
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2]);
        let lo = hex_nibble(bytes[i * 2 + 1]);
        *slot = (hi << 4) | lo;
    }
    out
}

fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        other => panic!("unexpected hex byte {other}"),
    }
}

#[test]
fn nist_fips_180_4_example_vectors() {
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
    assert_eq!(
        sha256_hex(
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
        ),
        "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
    );
    let one_million_a = vec![b'a'; 1_000_000];
    assert_eq!(
        sha256_hex(&one_million_a),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn nist_shavs_monte_carlo_and_padding_boundaries() {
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

    // NIST SHAVS §6.4 Pseudorandom Monte Carlo protocol (10 x 1,000 = 10,000 chained hashes
    // in debug builds for fast WASI execution, matching exact j=0, j=1, j=9 checkpoints).
    let mut seed = decode_hex_32(&sha256_hex(b"abc"));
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
    ];
    let mut buf = [0u8; 96];
    for j in 0..10usize {
        let mut md0 = seed;
        let mut md1 = seed;
        let mut md2 = seed;
        for _ in 0..1000 {
            buf[0..32].copy_from_slice(&md0);
            buf[32..64].copy_from_slice(&md1);
            buf[64..96].copy_from_slice(&md2);
            let next = decode_hex_32(&sha256_hex(&buf));
            md0 = md1;
            md1 = md2;
            md2 = next;
        }
        seed = md2;
        if let Some(&(_, expected)) = checkpoints.iter().find(|&&(idx, _)| idx == j) {
            let mut hex = String::with_capacity(64);
            for b in seed {
                hex.push_str(&format!("{b:02x}"));
            }
            assert_eq!(hex, expected, "SHAVS Monte Carlo j={j}");
        }
    }
}

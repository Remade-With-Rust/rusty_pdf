//! `flate_encode` against flate2's `ZlibEncoder` at its default level, the
//! encoder rusty_pdf_core used before it called rusty_zlib directly. The bytes
//! must match exactly: a saved document's Flate streams do not change because
//! the plumbing around the compressor did.

use std::io::Write;

fn flate2_zlib(plain: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(plain).expect("write to a Vec");
    enc.finish().expect("finish into a Vec")
}

/// A deterministic mix of text-like, repetitive and noisy bytes.
fn sample(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let words: [&[u8]; 6] = [b"BT ", b"/F1 12 Tf ", b"(Hello) Tj ", b"ET\n", b"0 0 m 10 10 l S\n", b"q 1 0 0 1 0 0 cm Q\n"];
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        if x.is_multiple_of(4) {
            out.push((x >> 24) as u8);
        } else {
            out.extend_from_slice(words[(x >> 8) as usize % words.len()]);
        }
    }
    out.truncate(len);
    out
}

#[test]
fn flate_encode_matches_flate2_zlib_default() {
    let mut inputs: Vec<Vec<u8>> = vec![Vec::new(), b"a".to_vec(), vec![0; 100_000]];
    for (i, len) in [7, 100, 4_095, 4_096, 32_768, 65_535, 65_536, 300_000, 1_000_003, 2_000_000, 5_000_000].into_iter().enumerate() {
        inputs.push(sample(len, 0x9E37_79B9_7F4A_7C15 ^ i as u64));
    }
    for plain in &inputs {
        assert_eq!(rusty_pdf_core::flate_encode(plain), flate2_zlib(plain), "input of {} bytes", plain.len());
    }
}

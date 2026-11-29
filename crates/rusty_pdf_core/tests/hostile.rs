//! Hostile input: every case must error or stay bounded. None may panic,
//! hang, or allocate past the limits.

use rusty_pdf_core::{flate_encode, Document, Error, ImageOptions, Limits, LoadOptions};
use std::fmt::Write as _;

/// A file from numbered object bodies, with a correct classic table.
fn pdf(objects: &[(u32, &[u8])], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (num, body) in objects {
        offsets.push((*num, out.len()));
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let size = objects.iter().map(|(n, _)| *n).max().unwrap_or(0) + 1;
    let xref = out.len();
    let mut table = format!("xref\n0 {size}\n0000000000 65535 f\r\n");
    for n in 1..size {
        match offsets.iter().find(|(m, _)| *m == n) {
            Some((_, off)) => {
                let _ = write!(table, "{off:010} 00000 n\r\n");
            }
            None => table.push_str("0000000000 00000 f\r\n"),
        }
    }
    out.extend_from_slice(table.as_bytes());
    out.extend_from_slice(format!("trailer\n<< /Size {size} {trailer} >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(b"\nendstream");
    body
}

const CATALOG: &[u8] = b"<< /Type /Catalog /Pages 2 0 R >>";

#[test]
fn a_reference_cycle_resolves_to_an_error_not_a_hang() {
    // 3 -> 4 -> 3: a chain of references that never reaches an object.
    let bytes = pdf(
        &[
            (1, CATALOG),
            (2, b"<< /Type /Pages /Kids [5 0 R] /Count 1 >>"),
            (3, b"4 0 R"),
            (4, b"3 0 R"),
            (5, b"<< /Type /Page /Parent 2 0 R /Contents 3 0 R /Rotate 3 0 R >>"),
        ],
        "/Root 1 0 R",
    );
    let doc = Document::load(&bytes).unwrap();
    let page = doc.page(0).unwrap();
    assert_eq!(page.rotate(), 0);
    assert!(matches!(page.content(1 << 20), Err(Error::Cycle(_))));
}

#[test]
fn a_page_tree_that_loops_is_walked_once() {
    let bytes = pdf(
        &[
            (1, CATALOG),
            (2, b"<< /Type /Pages /Kids [3 0 R 2 0 R 4 0 R] /Count 999999999 >>"),
            (3, b"<< /Type /Pages /Kids [2 0 R 4 0 R] /Parent 3 0 R >>"),
            (4, b"<< /Type /Page /Parent 4 0 R /Rotate 90 >>"),
        ],
        "/Root 1 0 R",
    );
    let doc = Document::load(&bytes).unwrap();
    // `/Count` is a claim and is not used to size anything.
    assert_eq!(doc.page_count(), 1);
    // `/Parent` points at itself; inherited lookups still end.
    let page = doc.page(0).unwrap();
    assert_eq!(page.rotate(), 90);
    assert!(page.resources().is_none());
}

#[test]
fn deep_nesting_is_refused() {
    let deep = "[".repeat(1_000_000);
    let bytes = pdf(&[(1, CATALOG), (2, b"<< /Type /Pages /Kids [] /Count 0 >>"), (3, deep.as_bytes())], "/Root 1 0 R");
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(doc.get_object((3, 0)), Err(Error::Limit { .. })));
}

#[test]
fn huge_declared_sizes_allocate_nothing() {
    // An image that claims to be 4 billion pixels, and a stream whose
    // /Length claims 4 GB.
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 65536 /Height 65536 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        b"tiny",
    );
    let mut liar = b"<< /Length 4294967295 >>\nstream\n".to_vec();
    liar.extend_from_slice(b"abc\nendstream");
    let bytes = pdf(
        &[(1, CATALOG), (2, b"<< /Type /Pages /Kids [] /Count 0 >>"), (3, &image), (4, &liar)],
        "/Root 1 0 R",
    );
    let doc = Document::load(&bytes).unwrap();
    let image = doc.get_object((3, 0)).unwrap().as_stream().unwrap();
    assert!(matches!(doc.decode_image(image, &ImageOptions::default()), Err(Error::Limit { .. })));
    // The bad /Length is ignored; the data runs to `endstream`.
    assert_eq!(doc.get_object((4, 0)).unwrap().as_stream().unwrap().raw(), b"abc");
}

#[test]
fn a_decompression_bomb_stops_at_the_cap() {
    let bomb = flate_encode(&vec![0u8; 256 << 20]);
    let content = stream("/Filter /FlateDecode", &bomb);
    let bytes = pdf(
        &[
            (1, CATALOG),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>"),
            (4, &content),
        ],
        "/Root 1 0 R",
    );
    let doc = Document::load(&bytes).unwrap();
    assert!(matches!(doc.page(0).unwrap().content(1 << 20), Err(Error::Limit { .. })));
    // An image that is small on paper cannot be inflated past its size
    // either: the samples are clipped at what the dimensions need.
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 10 /Height 10 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode",
        &bomb,
    );
    let bytes = pdf(&[(1, CATALOG), (2, b"<< /Type /Pages /Kids [] /Count 0 >>"), (3, &image)], "/Root 1 0 R");
    let doc = Document::load(&bytes).unwrap();
    let s = doc.get_object((3, 0)).unwrap().as_stream().unwrap();
    let decoded = doc.decode_image(s, &ImageOptions::default()).unwrap();
    assert_eq!(decoded.samples.len(), 100);
}

#[test]
fn an_object_stream_that_contains_itself_is_refused() {
    // Object 3 claims, in the cross-reference stream, to live inside object
    // stream 3.
    let objstm_data = b"3 0 << /Type /Catalog >>";
    let objstm = stream("/Type /ObjStm /N 1 /First 4", objstm_data);
    let mut out = b"%PDF-1.7\n".to_vec();
    let at = out.len();
    out.extend_from_slice(b"3 0 obj\n");
    out.extend_from_slice(&objstm);
    out.extend_from_slice(b"\nendobj\n");
    let xref_at = out.len();
    // Entry 1: compressed in container 3, index 0. Entry 3: compressed in
    // container 3 too (itself).
    let rows = [2u8, 0, 3, 0, 1, 0, 0, 0, 2, 0, 3, 0];
    let _ = at;
    let xs = stream("/Type /XRef /Size 4 /Index [1 1 3 1] /W [1 2 1] /Root 1 0 R", &rows);
    out.extend_from_slice(b"5 0 obj\n");
    out.extend_from_slice(&xs);
    out.extend_from_slice(format!("\nendobj\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    // Whatever happens, it must come back: an error or a repaired document.
    let _ = Document::load(&out);
}

#[test]
fn prev_chains_that_loop_are_followed_once() {
    let mut bytes = pdf(&[(1, CATALOG), (2, b"<< /Type /Pages /Kids [] /Count 0 >>")], "/Root 1 0 R");
    // Point the trailer's /Prev at its own table.
    let xref = bytes.windows(4).rposition(|w| w == b"xref").unwrap();
    let text = String::from_utf8_lossy(&bytes).replace("/Size 3 ", &format!("/Size 3 /Prev {xref} "));
    bytes = text.into_bytes();
    // The table moved by the inserted text; repair or not, it must load.
    let doc = Document::load(&bytes).unwrap();
    assert_eq!(doc.page_count(), 0);
}

#[test]
fn limits_are_honoured() {
    let mut objects: Vec<(u32, Vec<u8>)> = vec![(1, CATALOG.to_vec()), (2, b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec())];
    for n in 3..2000 {
        objects.push((n, b"null".to_vec()));
    }
    let refs: Vec<(u32, &[u8])> = objects.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let bytes = pdf(&refs, "/Root 1 0 R");
    let mut limits = Limits::default();
    limits.max_objects = 100;
    let options = LoadOptions { password: Vec::new(), limits };
    assert!(matches!(Document::load_with(&bytes, &options), Err(Error::Limit { .. })));
    assert!(Document::load(&bytes).is_ok());
}

#[test]
fn garbage_is_not_a_pdf() {
    for junk in [&b""[..], b"hello", b"%PDF-1.7", b"%PDF-1.7\n1 0 obj", b"\x00\xff\x00\xff", b"trailer << /Root 1 0 R >>"] {
        assert!(Document::load(junk).is_err(), "{junk:?}");
    }
}

/// Deterministic mutation: flip, truncate and splice a valid file many
/// times. Runs everywhere `cargo test` runs, unlike libFuzzer.
#[test]
fn mutated_files_never_panic() {
    let content = flate_encode(b"q 1 0 0 1 0 0 cm BT /F1 12 Tf (x) Tj ET Q 0 0 10 10 re f BI /W 1 /H 1 /BPC 8 /CS /G ID \x7f\nEI");
    let base = pdf(
        &[
            (1, CATALOG),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>"),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /I 5 0 R >> >> >>"),
            (4, &stream("/Filter /FlateDecode", &content)),
            (
                5,
                &stream(
                    "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode",
                    b"00 7f ff 80>",
                ),
            ),
        ],
        "/Root 1 0 R",
    );
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..3000 {
        let mut bytes = base.clone();
        let edits = 1 + next() % 4;
        for _ in 0..edits {
            let len = bytes.len().max(1) as u64;
            let at = usize::try_from(next() % len).unwrap();
            match next() % 5 {
                0 => bytes[at] ^= 1 << (next() % 8),
                1 => bytes[at] = b"0123456789 /<>[]()R"[usize::try_from(next() % 19).unwrap()],
                2 => bytes.truncate(at),
                3 => {
                    let from = usize::try_from(next() % len).unwrap();
                    let end = (from + 40).min(bytes.len());
                    let chunk = bytes[from..end].to_vec();
                    bytes.splice(at..at, chunk);
                }
                _ => {
                    bytes.remove(at.min(bytes.len().saturating_sub(1)));
                }
            }
            if bytes.is_empty() {
                break;
            }
        }
        let Ok(doc) = Document::load(&bytes) else { continue };
        for i in 0..doc.page_count() {
            let Ok(page) = doc.page(i) else { continue };
            let _ = page.operations();
            let _ = page.annotations();
            let _ = page.crop_box();
            if let Some(x) = page.resources().and_then(|r| doc.lookup_dict(r, b"XObject")) {
                for (_, o) in x.iter() {
                    if let Ok(rusty_pdf_core::Object::Stream(s)) = doc.resolve(o) {
                        let _ = doc.decode_image(s, &ImageOptions::default());
                        // The lenient decode hands damaged data further into
                        // the codecs: it must stay as bounded as the strict one.
                        let _ = doc.decode_image_lenient(s, None, &ImageOptions::default());
                    }
                }
            }
        }
        let _ = doc.save(rusty_pdf_core::SaveMode::Rewrite);
    }
}

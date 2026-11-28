//! Regressions found on the pdf.js corpus. Each test runs only when the
//! corpus has been fetched (`scripts/fetch-corpus.sh`) and is skipped
//! otherwise, so a fresh checkout still passes.

use rusty_pdf_core::{ColorSpace, Document, ImageOptions, Object};
use std::path::PathBuf;

fn corpus(name: &str) -> Option<Vec<u8>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../corpus/pdfjs/test/pdfs").join(name);
    let bytes = std::fs::read(&path).ok();
    if bytes.is_none() {
        eprintln!("skipped: {} not fetched", path.display());
    }
    bytes
}

fn images(doc: &Document, page: usize) -> Vec<rusty_pdf_core::Image> {
    let page = doc.page(page).unwrap();
    let x = page.resources().and_then(|r| doc.lookup_dict(r, b"XObject")).unwrap();
    x.iter()
        .filter_map(|(_, o)| match doc.resolve(o) {
            Ok(Object::Stream(s)) if s.dict.get_name(b"Subtype") == Some(b"Image") => {
                Some(doc.decode_image(s, &ImageOptions::default()).unwrap())
            }
            _ => None,
        })
        .collect()
}

/// A JPEG 2000 image in an /Indexed space: the samples are palette indexes
/// and must not be stretched to 0..=255 (they were, and missed the palette).
#[test]
fn issue12213_jpx_indexes_stay_inside_the_palette() {
    let Some(bytes) = corpus("issue12213.pdf") else { return };
    let doc = Document::load(&bytes).unwrap();
    let image = images(&doc, 0).remove(0);
    let ColorSpace::Indexed { palette, base } = &image.color_space else { panic!("{:?}", image.color_space) };
    let entries = palette.len() / base.components();
    assert_eq!(entries, 16);
    assert!(image.samples.iter().all(|i| usize::from(*i) < entries), "an index falls outside the palette");
    assert!(image.samples.iter().any(|i| *i > 0), "all indexes are zero");
}

/// CCITT G4 with /EndOfBlock false: all 26 rows decode, the last one being
/// the image's solid bottom border (the `fax` crate stops a row short).
#[test]
fn ccitt_end_of_block_false_keeps_its_last_row() {
    let Some(bytes) = corpus("ccitt_EndOfBlock_false.pdf") else { return };
    let doc = Document::load(&bytes).unwrap();
    for image in images(&doc, 0) {
        assert_eq!((image.width, image.height), (81, 26));
        let last = &image.samples[81 * 25..];
        assert!(last.iter().all(|p| *p == 0), "the bottom border row is missing");
    }
}

/// PNG predictors: the samples come out exactly width x height x colours,
/// with no row tag bytes left in (lopdf leaves them in for these files).
#[test]
fn predicted_images_have_exactly_their_declared_size() {
    for (name, page) in [("issue14814.pdf", 1), ("issue5280.pdf", 0), ("issue6410.pdf", 0), ("bug1815476.pdf", 0)] {
        let Some(bytes) = corpus(name) else { return };
        let doc = Document::load(&bytes).unwrap();
        for image in images(&doc, page) {
            let n = image.color_space.components();
            assert_eq!(image.samples.len(), image.width as usize * image.height as usize * n, "{name}");
        }
    }
}

/// A JPEG with /Decode [1 0 1 0 1 0] comes out inverted.
#[test]
fn issue7406_jpeg_decode_array_is_applied() {
    let Some(bytes) = corpus("issue7406.pdf") else { return };
    let doc = Document::load(&bytes).unwrap();
    let page = doc.page(0).unwrap();
    let x = page.resources().and_then(|r| doc.lookup_dict(r, b"XObject")).unwrap();
    let Some(Object::Stream(s)) = x.iter().find_map(|(_, o)| doc.resolve(o).ok()) else { panic!() };
    let decoded = doc.decode_image(s, &ImageOptions::default()).unwrap();
    let mut plain = s.clone();
    plain.dict.remove(b"Decode");
    let raw = doc.decode_image(&plain, &ImageOptions::default()).unwrap();
    assert!(decoded.samples.iter().zip(&raw.samples).all(|(a, b)| *a == 255 - *b));
}

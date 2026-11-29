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

const JPX_FILES: [&str; 4] = ["issue12213.pdf", "jpx_smaskindata.pdf", "red_stamp.pdf", "issue3371.pdf"];

/// Calls `f` with every JPEG 2000 image stream (a bare `/Filter
/// /JPXDecode`) in the listed corpus files that have been fetched.
fn for_each_jpx(mut f: impl FnMut(&str, &Document, &rusty_pdf_core::Stream)) {
    for name in JPX_FILES {
        let Some(bytes) = corpus(name) else { continue };
        // Some need a password the test does not hold.
        let Ok(doc) = Document::load(&bytes) else { continue };
        let ids: Vec<_> = doc.object_ids().collect();
        for id in ids {
            if let Ok(Object::Stream(s)) = doc.get_object(id) {
                if matches!(s.dict.get(b"Filter"), Some(Object::Name(n)) if n.as_slice() == b"JPXDecode") {
                    f(name, &doc, s);
                }
            }
        }
    }
}

/// The lenient image decode returns exactly the strict decode, with nothing
/// concealed, on images that decode whole.
#[test]
fn lenient_image_decode_matches_strict_on_whole_images() {
    let options = ImageOptions::default();
    for_each_jpx(|name, doc, stream| {
        let Ok(strict) = doc.decode_image(stream, &options) else { return };
        let lenient = doc.decode_image_lenient(stream, None, &options).unwrap();
        assert!(lenient.is_complete(), "{name}: {:?}", lenient.concealed);
        assert_eq!(lenient.image, strict, "{name}");
    });
}

/// A JPEG 2000 image cut short: the strict decode fails, and the lenient one
/// either fails too (the cut took header data, which nothing can stand in
/// for) or returns the full-size image and says what it concealed. Never a
/// damaged image presented as whole.
#[test]
fn lenient_image_decode_conceals_a_truncated_jpx_and_says_so() {
    let options = ImageOptions::default();
    let mut concealed = 0;
    for_each_jpx(|name, doc, stream| {
        let Ok(whole) = doc.decode_image(stream, &options) else { return };
        let raw = stream.raw();
        let cut = rusty_pdf_core::Stream::new(stream.dict.clone(), raw[..raw.len() * 3 / 4].to_vec());
        assert!(doc.decode_image(&cut, &options).is_err(), "{name}: the strict decode accepted a truncated image");
        let Ok(lenient) = doc.decode_image_lenient(&cut, None, &options) else { return };
        assert!(!lenient.is_complete(), "{name}: a truncated image reported nothing concealed");
        assert!(lenient.concealed.iter().all(|c| c.starts_with("JPEG 2000")), "{name}: {:?}", lenient.concealed);
        assert_eq!((lenient.image.width, lenient.image.height), (whole.width, whole.height), "{name}");
        assert_eq!(lenient.image.samples.len(), whole.samples.len(), "{name}");
        concealed += 1;
    });
    // issue12213.pdf's image is large enough that a quarter off the end is
    // all packet data: it must come back concealed.
    if corpus(JPX_FILES[0]).is_some() {
        assert!(concealed > 0, "no truncated JPEG 2000 image was recovered");
    }
}

/// The first image stream in a corpus file, if the file has been fetched.
fn first_image(name: &str, mut f: impl FnMut(&Document, &rusty_pdf_core::Stream)) {
    let Some(bytes) = corpus(name) else { return };
    let doc = Document::load(&bytes).unwrap();
    let ids: Vec<_> = doc.object_ids().collect();
    for id in ids {
        if let Ok(Object::Stream(s)) = doc.get_object(id) {
            if s.dict.get_name(b"Subtype") == Some(b"Image") {
                f(&doc, s);
                return;
            }
        }
    }
    panic!("{name}: no image");
}

/// A JPEG missing only its end-of-image marker decodes every pixel
/// (rusty_jpeg's `MissingEoi`, harmless): the strict decode accepts it. Cut
/// in half, the same JPEG has grey where the data ran out: the strict decode
/// refuses it (those pixels are a stand-in), the lenient one returns it and
/// says what was filled.
#[test]
fn truncated_jpeg_is_refused_strictly_and_concealed_leniently() {
    let options = ImageOptions::default();
    first_image("issue12841_reduced.pdf", |doc, s| {
        assert_eq!(s.dict.get_name(b"Filter"), Some(&b"DCTDecode"[..]));
        let whole = doc.decode_image(s, &options).unwrap();
        let lenient = doc.decode_image_lenient(s, None, &options).unwrap();
        assert!(lenient.is_complete() && lenient.damaged.is_empty(), "{lenient:?}");
        assert_eq!(lenient.image, whole);

        let raw = s.raw();
        let cut = rusty_pdf_core::Stream::new(s.dict.clone(), raw[..raw.len() / 2].to_vec());
        let err = doc.decode_image(&cut, &options).unwrap_err().to_string();
        assert!(err.contains("damaged image data"), "{err}");
        let lenient = doc.decode_image_lenient(&cut, None, &options).unwrap();
        assert!(!lenient.is_complete());
        assert!(lenient.concealed.iter().all(|c| c.starts_with("JPEG: ")), "{:?}", lenient.concealed);
        assert_eq!(lenient.image.samples.len(), whole.samples.len());
    });
}

/// Stray bytes between JPEG segments are skipped with every pixel decoded:
/// the strict decode accepts the image, and the lenient one has nothing to
/// report.
#[test]
fn jpeg_with_stray_bytes_decodes_whole() {
    let options = ImageOptions::default();
    for name in ["multiple-filters-length-zero.pdf", "scan-bad.pdf"] {
        first_image(name, |doc, s| {
            let strict = doc.decode_image(s, &options).unwrap_or_else(|e| panic!("{name}: {e}"));
            let lenient = doc.decode_image_lenient(s, None, &options).unwrap();
            assert!(lenient.is_complete(), "{name}: {:?}", lenient.concealed);
            // Stray bytes are harmless: not damage either.
            assert!(lenient.damaged.is_empty(), "{name}: {:?}", lenient.damaged);
            assert_eq!(lenient.image, strict, "{name}");
        });
    }
}

/// CCITT fax: an intact image decodes leniently exactly as strictly, with
/// nothing concealed; cut in half, the strict decode refuses it and the
/// lenient one returns the full-size image with the stop row named.
#[test]
fn ccitt_lenient_matches_strict_whole_and_conceals_a_cut() {
    let Some(bytes) = corpus("ccitt_EndOfBlock_false.pdf") else { return };
    let doc = Document::load(&bytes).unwrap();
    let options = ImageOptions::default();
    let mut checked = 0;
    let ids: Vec<_> = doc.object_ids().collect();
    for id in ids {
        let Ok(Object::Stream(s)) = doc.get_object(id) else { continue };
        if s.dict.get_name(b"Filter") != Some(&b"CCITTFaxDecode"[..]) {
            continue;
        }
        let whole = doc.decode_image(s, &options).unwrap();
        let lenient = doc.decode_image_lenient(s, None, &options).unwrap();
        assert!(lenient.is_complete(), "{:?}", lenient.concealed);
        assert_eq!(lenient.image, whole);

        let raw = s.raw();
        let cut = rusty_pdf_core::Stream::new(s.dict.clone(), raw[..raw.len() / 2].to_vec());
        assert!(doc.decode_image(&cut, &options).is_err(), "the strict decode accepted a cut fax image");
        let lenient = doc.decode_image_lenient(&cut, None, &options).unwrap();
        assert!(!lenient.is_complete());
        // The fax decoder names the row where the data stops (rusty_tiff
        // 0.1.13 reports every output short of `Rows`); rows it did not
        // return are the image's generic shortfall, reported as well.
        assert!(lenient.concealed.iter().any(|c| c.starts_with("CCITT fax data stops")), "{:?}", lenient.concealed);
        assert!(
            lenient.concealed.iter().all(|c| c.starts_with("CCITT fax") || c.ends_with("the rest are zero")),
            "{:?}",
            lenient.concealed
        );
        assert_eq!(lenient.image.samples.len(), whole.samples.len());
        checked += 1;
    }
    assert!(checked > 0, "no CCITT image was checked");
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

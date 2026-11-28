//! Load arbitrary bytes, walk every page, decode every image, save.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rusty_pdf_core::{Document, ImageOptions, Limits, LoadOptions, Object, SaveMode};

fuzz_target!(|data: &[u8]| {
    // Tight limits keep each run fast; the bounds themselves are under test.
    let mut limits = Limits::default();
    limits.max_stream_bytes = 4 << 20;
    limits.max_object_stream_total = 16 << 20;
    let options = LoadOptions { password: Vec::new(), limits };
    let Ok(doc) = Document::load_with(data, &options) else { return };
    let image_options = ImageOptions::with_max_pixels(1 << 20);
    for i in 0..doc.page_count().min(16) {
        let Ok(page) = doc.page(i) else { continue };
        let _ = page.operations();
        let _ = page.annotations();
        if let Some(x) = page.resources().and_then(|r| doc.lookup_dict(r, b"XObject")) {
            for (_, o) in x.iter() {
                if let Ok(Object::Stream(s)) = doc.resolve(o) {
                    let _ = doc.decode_image(s, &image_options);
                }
            }
        }
    }
    let _ = doc.save(SaveMode::Rewrite);
});

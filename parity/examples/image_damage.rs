//! Every image the strict decode refuses but the lenient one recovers, with
//! what was concealed: the images a viewer shows that `decode_image` will not.
//!
//! ```text
//! cargo run --release -p rusty_pdf_parity --example image_damage -- corpus/pdfjs/test/pdfs
//! ```

use rusty_pdf_core::{Document, ImageOptions, Object};

fn main() {
    let dir = std::env::args().nth(1).expect("usage: image_damage <dir of PDFs>");
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")))
        .collect();
    names.sort();
    let options = ImageOptions::default();
    let (mut refused, mut recovered) = (0, 0);
    for path in names {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(doc) = Document::load(&bytes) else { continue };
        let ids: Vec<_> = doc.object_ids().collect();
        for id in ids {
            let Ok(Object::Stream(s)) = doc.get_object(id) else { continue };
            if s.dict.get_name(b"Subtype") != Some(b"Image") {
                continue;
            }
            let Err(strict) = doc.decode_image(s, &options) else { continue };
            refused += 1;
            if let Ok(lenient) = doc.decode_image_lenient(s, None, &options) {
                recovered += 1;
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                println!("{name} obj {}: strict: {strict}", id.0);
                for c in &lenient.concealed {
                    println!("    {c}");
                }
            }
        }
    }
    println!("refused by the strict decode: {refused}; recovered by the lenient one: {recovered}");
}

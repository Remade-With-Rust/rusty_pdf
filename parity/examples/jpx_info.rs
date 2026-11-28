//! Describe the JPEG 2000 streams in a PDF: components, bits, roles, and
//! whether the file carries its own palette.
use rusty_pdf_core::{Document, Object};

fn main() {
    let bytes = std::fs::read(std::env::args().nth(1).expect("file")).expect("read");
    let doc = Document::load(&bytes).expect("load");
    for id in doc.object_ids().collect::<Vec<_>>() {
        let Ok(Object::Stream(s)) = doc.get_object(id) else { continue };
        if s.dict.get_name(b"Filter") != Some(b"JPXDecode") {
            continue;
        }
        for palette in [true, false] {
            let o = rusty_jpx::DecodeOptions::new().with_apply_palette(palette);
            match rusty_jpx::decode_jpx_with(s.raw(), &o) {
                Ok(j) => {
                    let comps: Vec<String> = j.components.iter().map(|c| format!("{}b {:?} max {:?}", c.bits, c.role, c.data.iter().max())).collect();
                    println!("object {} apply_palette {palette}: {}x{} color {:?} components {comps:?}", id.0, j.width, j.height, j.color);
                }
                Err(e) => println!("object {} apply_palette {palette}: {e}", id.0),
            }
        }
    }
}

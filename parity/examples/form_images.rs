//! List every image a page reaches through form XObjects, at any depth (up
//! to 6), and decode each.
use rusty_pdf_core::{Dictionary, Document, ImageOptions, Object};

fn walk(doc: &Document, resources: Option<&Dictionary>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Some(x) = resources.and_then(|r| doc.lookup_dict(r, b"XObject")) else { return };
    let pad = "  ".repeat(depth);
    for (name, o) in x.iter() {
        let Ok(Object::Stream(s)) = doc.resolve(o) else { continue };
        let show = |k: &[u8]| s.dict.get(k).map(|v| format!("{:?}", doc.resolve(v).unwrap_or(v))).unwrap_or_else(|| "-".into());
        if s.dict.get_name(b"Subtype") == Some(b"Image") {
            println!(
                "{pad}/{} image {}x{} Filter {} Parms {} CS {} BPC {} Decode {} ImageMask {}",
                String::from_utf8_lossy(name), show(b"Width"), show(b"Height"), show(b"Filter"), show(b"DecodeParms"),
                show(b"ColorSpace").chars().take(60).collect::<String>(), show(b"BitsPerComponent"), show(b"Decode"), show(b"ImageMask")
            );
            match doc.decode_image(s, &ImageOptions::default()) {
                Ok(img) => println!("{pad}   ours: {:?} {} samples", img.color_space, img.samples.len()),
                Err(e) => println!("{pad}   ours: {e}"),
            }
        } else {
            println!("{pad}/{} form", String::from_utf8_lossy(name));
            walk(doc, doc.lookup_dict(&s.dict, b"Resources"), depth + 1);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("read");
    let index: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let doc = Document::load(&bytes).expect("load");
    let page = doc.page(index).expect("page");
    walk(&doc, page.resources(), 0);
}

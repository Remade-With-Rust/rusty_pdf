//! List the image XObjects one page draws, with what decides how their
//! samples come out: filters, colour space, bits, `/Decode`, masks.
//!
//! ```text
//! cargo run --release -p rusty_pdf_parity --example page_images -- file.pdf page
//! ```

use rusty_pdf_core::{Document, ImageOptions, Object};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("read");
    let index: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let doc = Document::load(&bytes).expect("load");
    let page = doc.page(index).expect("page");
    let Some(x) = page.resources().and_then(|r| doc.lookup_dict(r, b"XObject")) else {
        println!("no XObjects");
        return;
    };
    for (name, o) in x.iter() {
        let Ok(Object::Stream(s)) = doc.resolve(o) else { continue };
        if s.dict.get_name(b"Subtype") != Some(b"Image") {
            continue;
        }
        let show = |k: &[u8]| s.dict.get(k).map(|v| format!("{:?}", doc.resolve(v).unwrap_or(v))).unwrap_or_else(|| "-".into());
        let cs = show(b"ColorSpace");
        let cs: String = cs.chars().take(80).collect();
        println!(
            "/{}: {}x{} Filter {} Parms {} CS {} BPC {} Decode {} SMask {} Mask {}",
            String::from_utf8_lossy(name),
            show(b"Width"),
            show(b"Height"),
            show(b"Filter"),
            show(b"DecodeParms"),
            cs,
            show(b"BitsPerComponent"),
            show(b"Decode"),
            if s.dict.has(b"SMask") { "yes" } else { "-" },
            if s.dict.has(b"Mask") { "yes" } else { "-" },
        );
        match doc.decode_image(s, &ImageOptions::default()) {
            Ok(img) => println!("   ours: {:?}, {} samples, stencil {}", img.color_space_name(), img.samples.len(), img.stencil),
            Err(e) => println!("   ours: {e}"),
        }
    }
}

trait Name {
    fn color_space_name(&self) -> String;
}

impl Name for rusty_pdf_core::Image {
    fn color_space_name(&self) -> String {
        match &self.color_space {
            rusty_pdf_core::ColorSpace::Indexed { base, palette } => format!("Indexed({base:?}, {} entries)", palette.len() / base.components().max(1)),
            other => format!("{other:?}"),
        }
    }
}

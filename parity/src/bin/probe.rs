//! Explain one file: encryption parameters, image errors, and each object
//! on which we and lopdf disagree.
//!
//! ```text
//! cargo run --release -p rusty_pdf_parity --bin probe -- file.pdf [password]
//! ```

use rusty_pdf_core::{Document, ImageOptions, LoadOptions, Object};
use rusty_pdf_parity::{diff, load_lopdf, load_ours, Value};

fn short(v: Option<&Value>) -> String {
    let s = format!("{v:?}");
    if s.len() > 300 {
        format!("{}…", &s[..s.char_indices().nth(300).map_or(s.len(), |(i, _)| i)])
    } else {
        s
    }
}

fn encryption(bytes: &[u8]) {
    // Read the /Encrypt dictionary with lopdf, which loads even when it
    // cannot decrypt.
    let Ok(doc) = lopdf::Document::load_mem(bytes) else { return };
    let Ok(enc) = doc.trailer.get(b"Encrypt") else { return };
    let enc = match enc {
        lopdf::Object::Reference(id) => doc.get_object(*id).ok().and_then(|o| o.as_dict().ok()),
        lopdf::Object::Dictionary(d) => Some(d),
        _ => None,
    };
    if let Some(enc) = enc {
        let get = |k: &[u8]| enc.get(k).map(|o| format!("{o:?}")).unwrap_or_default();
        println!(
            "encrypt: Filter {} V {} R {} Length {} StmF {} StrF {} CF {} EncryptMetadata {}",
            get(b"Filter"),
            get(b"V"),
            get(b"R"),
            get(b"Length"),
            get(b"StmF"),
            get(b"StrF"),
            get(b"CF"),
            get(b"EncryptMetadata")
        );
        println!("lopdf: still encrypted after load = {}", doc.is_encrypted());
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: probe <file> [password]");
    let password = args.get(2).cloned().unwrap_or_default();
    let bytes = std::fs::read(path).expect("read");
    encryption(&bytes);

    match Document::load_with(&bytes, &LoadOptions::with_password(password.as_bytes())) {
        Err(e) => println!("ours: {e}"),
        Ok(doc) => {
            println!("ours: {} pages, repaired {}, encrypted {}", doc.page_count(), doc.was_repaired(), doc.is_encrypted());
            for i in 0..doc.page_count() {
                let Ok(page) = doc.page(i) else { continue };
                if let Err(e) = page.operations() {
                    println!("page {i}: {e}");
                }
                let Some(x) = page.resources().and_then(|r| doc.lookup_dict(r, b"XObject")) else { continue };
                for (name, o) in x.iter() {
                    if let Ok(Object::Stream(s)) = doc.resolve(o) {
                        if s.dict.get_name(b"Subtype") == Some(b"Image") {
                            if let Err(e) = doc.decode_image(s, &ImageOptions::default()) {
                                println!("page {i} image /{}: {e}  {:?}", String::from_utf8_lossy(name), s.dict);
                            }
                        }
                    }
                }
            }
        }
    }

    let (Ok(mine), Ok(theirs)) = (load_ours(&bytes, password.as_bytes()), load_lopdf(&bytes, &password)) else {
        return;
    };
    let d = diff(&mine, &theirs);
    println!("same {}", d.same);
    for n in d.different.iter().take(6) {
        println!("DIFFERENT {n}\n  ours   {}\n  lopdf  {}", short(mine.get(n)), short(theirs.get(n)));
    }
    for n in d.only_ours.iter().take(4) {
        println!("ONLY OURS {n}: {}", short(mine.get(n)));
    }
    for n in d.only_theirs.iter().take(4) {
        println!("ONLY LOPDF {n}: {}  (ours: {})", short(theirs.get(n)), short(mine.get(n)));
    }
}

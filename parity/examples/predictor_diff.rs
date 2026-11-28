//! For every Flate stream with a `/Predictor` in a PDF, compare our decoded
//! bytes with lopdf's, and write both, plus the raw inflated bytes, to a
//! directory so a third implementation can judge.
//!
//! ```text
//! cargo run --release -p rusty_pdf_parity --example predictor_diff -- file.pdf out_dir
//! ```

use rusty_pdf_core::{Document, Object};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("read");
    let out = std::path::PathBuf::from(&args[2]);
    std::fs::create_dir_all(&out).expect("out dir");
    let ours = Document::load(&bytes).expect("ours");
    let theirs = lopdf::Document::load_mem(&bytes).expect("lopdf");
    for id in ours.object_ids().collect::<Vec<_>>() {
        let Ok(Object::Stream(s)) = ours.get_object(id) else { continue };
        let Some(parms) = s.dict.get(b"DecodeParms").and_then(|p| ours.resolve(p).ok()) else { continue };
        let parms = match parms {
            Object::Dictionary(d) => d.clone(),
            Object::Array(a) => match a.first().and_then(|o| ours.resolve(o).ok()) {
                Some(Object::Dictionary(d)) => d.clone(),
                _ => continue,
            },
            _ => continue,
        };
        if parms.get_i64(b"Predictor").unwrap_or(1) < 2 {
            continue;
        }
        let mine = ours.decode_stream(s, 1 << 28);
        let lop = theirs
            .get_object((id.0, id.1))
            .ok()
            .and_then(|o| o.as_stream().ok())
            .map(|st| st.decompressed_content());
        let inflated = rusty_pdf_core::Document::load(&bytes)
            .ok()
            .and_then(|d| {
                let mut plain = s.clone();
                plain.dict.remove(b"DecodeParms");
                d.decode_stream(&plain, 1 << 28).ok()
            });
        let summary = match (&mine, &lop) {
            (Ok(a), Some(Ok(b))) if a == b => "same".to_string(),
            (Ok(a), Some(Ok(b))) => {
                let first = a.iter().zip(b.iter()).position(|(x, y)| x != y);
                format!("DIFFER: ours {} bytes, lopdf {} bytes, first difference at {:?}", a.len(), b.len(), first)
            }
            (a, b) => format!("ours {:?} / lopdf {:?}", a.as_ref().map(Vec::len), b.as_ref().map(|r| r.as_ref().map(Vec::len))),
        };
        println!("object {} {:?}: {summary}", id.0, parms);
        let stem = out.join(format!("obj{}", id.0));
        if let Ok(a) = &mine {
            let _ = std::fs::write(stem.with_extension("ours"), a);
        }
        if let Some(Ok(b)) = &lop {
            let _ = std::fs::write(stem.with_extension("lopdf"), b);
        }
        if let Some(raw) = &inflated {
            let _ = std::fs::write(stem.with_extension("inflated"), raw);
        }
    }
}

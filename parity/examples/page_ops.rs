//! Print a page's operations as both readers parse them, side by side, as
//! far as they agree, and then where they part.
//!
//! ```text
//! cargo run --release -p rusty_pdf_parity --example page_ops -- file.pdf page
//! ```

use rusty_pdf_core::Document;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("read");
    let index: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let ours = Document::load(&bytes).expect("ours");
    let page = ours.page(index).expect("page");
    let mine: Vec<String> = page
        .operations()
        .map(|ops| ops.iter().map(|o| format!("{} {}", o.operands.len(), o.operator)).collect())
        .unwrap_or_else(|e| vec![format!("ERROR {e}")]);

    let theirs = lopdf::Document::load_mem(&bytes).expect("lopdf");
    let pages = theirs.get_pages();
    let number = u32::try_from(index + 1).unwrap_or(1);
    let lop: Vec<String> = match pages.get(&number) {
        Some(id) => match theirs.get_and_decode_page_content(*id) {
            Ok(c) => c.operations.iter().map(|o| format!("{} {}", o.operands.len(), o.operator)).collect(),
            Err(e) => vec![format!("ERROR {e}")],
        },
        None => vec!["(no such page in lopdf)".into()],
    };
    println!("ours: {} operations, page id {:?}; lopdf: {} operations, page id {:?}", mine.len(), page.id(), lop.len(), pages.get(&number));
    let same = mine.iter().zip(&lop).take_while(|(a, b)| a == b).count();
    println!("identical for the first {same}");
    for i in same..(same + 12).min(mine.len().max(lop.len())) {
        println!("{i:5}  ours {:<28} lopdf {}", mine.get(i).map_or("-", String::as_str), lop.get(i).map_or("-", String::as_str));
    }
}

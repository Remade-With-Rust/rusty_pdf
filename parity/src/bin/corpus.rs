//! Run the reader over a directory of PDFs and compare with lopdf.
//!
//! ```text
//! cargo run --release -p rusty_pdf_parity --bin corpus -- corpus/pdfjs/test/pdfs [out.tsv]
//! ```
//!
//! For each file, with a time limit: load it, walk every page (decode and
//! parse the content, decode every image XObject the page's resources
//! name), and diff the object tree against lopdf's. A panic in our reader
//! is a bug and is counted separately; a panic in lopdf is lopdf's.
//!
//! The files are untrusted input and are only ever read as bytes.

use rusty_pdf_core::{Document, Error, ImageOptions, LoadOptions, Object};
use rusty_pdf_parity::{diff, load_lopdf, load_ours};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TIME_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Default, Clone)]
struct Row {
    file: String,
    /// `ok`, `error: …`, `panic`, `timeout`.
    ours: String,
    repaired: bool,
    encrypted: bool,
    pages: usize,
    pages_ok: usize,
    /// First page error, if any.
    page_error: String,
    images: usize,
    images_ok: usize,
    image_error: String,
    millis: u128,
    /// `ok`, `error`, `panic`, `timeout`.
    lopdf: String,
    same: usize,
    different: usize,
    only_ours: usize,
    only_theirs: usize,
}

fn kind(e: &Error) -> String {
    let s = e.to_string();
    // Keep the class of error, not the offsets and object numbers in it.
    s.split(|c: char| c.is_ascii_digit()).next().unwrap_or("").trim().chars().take(70).collect()
}

/// Our reader's work on one file.
fn walk(bytes: &[u8], password: &str, row: &mut Row) {
    let doc = match Document::load_with(bytes, &LoadOptions::with_password(password)) {
        Ok(d) => d,
        Err(e) => {
            row.ours = format!("error: {}", kind(&e));
            return;
        }
    };
    row.repaired = doc.was_repaired();
    row.encrypted = doc.is_encrypted();
    row.pages = doc.page_count();
    let options = ImageOptions::default();
    for i in 0..row.pages {
        let page = match doc.page(i) {
            Ok(p) => p,
            Err(e) => {
                if row.page_error.is_empty() {
                    row.page_error = kind(&e);
                }
                continue;
            }
        };
        // The text layer walks the same content again, through fonts and
        // CMaps; only its not panicking is checked here.
        let _ = page.extract_text(64 << 20);
        match page.operations() {
            Ok(_) => row.pages_ok += 1,
            Err(e) => {
                if row.page_error.is_empty() {
                    row.page_error = kind(&e);
                }
            }
        }
        let Some(xobjects) = page.resources().and_then(|r| doc.lookup_dict(r, b"XObject")) else {
            continue;
        };
        for (_, x) in xobjects.iter() {
            let Ok(Object::Stream(s)) = doc.resolve(x) else { continue };
            if s.dict.get_name(b"Subtype") != Some(b"Image") {
                continue;
            }
            row.images += 1;
            match doc.decode_image(s, &options) {
                Ok(_) => row.images_ok += 1,
                Err(e) => {
                    if row.image_error.is_empty() {
                        row.image_error = kind(&e);
                    }
                }
            }
        }
    }
    row.ours = "ok".into();
}

fn run_ours(bytes: Vec<u8>, password: String, row: &mut Row) {
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let mut working = row.clone();
    std::thread::spawn(move || {
        let outcome = catch_unwind(AssertUnwindSafe(|| walk(&bytes, &password, &mut working)));
        let _ = tx.send(outcome.map(|()| working));
    });
    match rx.recv_timeout(TIME_LIMIT) {
        Ok(Ok(done)) => *row = done,
        Ok(Err(_)) => row.ours = "panic".into(),
        // The thread is left behind; the run goes on.
        Err(_) => row.ours = "timeout".into(),
    }
    row.millis = start.elapsed().as_millis();
}

fn run_diff(bytes: Vec<u8>, password: String, row: &mut Row) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let theirs = load_lopdf(&bytes, &password);
        // lopdf returns a document even when it cannot decrypt it, with the
        // objects still encrypted. That is not an open.
        let undecrypted = catch_unwind(AssertUnwindSafe(|| {
            let options = lopdf::LoadOptions { password: Some(password.clone()), ..lopdf::LoadOptions::default() };
            lopdf::Document::load_mem_with_options(&bytes, options).is_ok_and(|d| d.is_encrypted())
        }))
        .unwrap_or(false);
        let mine = catch_unwind(AssertUnwindSafe(|| load_ours(&bytes, password.as_bytes()))).ok().and_then(Result::ok);
        let _ = tx.send((theirs, undecrypted, mine));
    });
    match rx.recv_timeout(TIME_LIMIT) {
        Ok((Ok(_), true, _)) => row.lopdf = "undecrypted".into(),
        Ok((Ok(theirs), false, mine)) => {
            row.lopdf = "ok".into();
            if let Some(mine) = mine {
                let d = diff(&mine, &theirs);
                row.same = d.same;
                row.different = d.different.len();
                row.only_ours = d.only_ours.len();
                row.only_theirs = d.only_theirs.len();
            }
        }
        Ok((Err(e), _, _)) => row.lopdf = if e == "panicked" { "panic".into() } else { "error".into() },
        Err(_) => row.lopdf = "timeout".into(),
    }
}

/// File name to password, from pdf.js's `test/test_manifest.json` (the
/// directory above the PDFs). Only string values are read, so this scans
/// for `"file"` and `"password"` pairs inside each object rather than
/// parsing JSON in general.
fn manifest_passwords(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(text) = dir.parent().and_then(|p| std::fs::read_to_string(p.join("test_manifest.json")).ok()) else {
        return out;
    };
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut depth = 0usize;
    let (mut file, mut password, mut key): (Option<String>, Option<String>, Option<String>) = (None, None, None);
    while i < chars.len() {
        match chars[i] {
            '{' => {
                depth += 1;
                if depth == 1 {
                    file = None;
                    password = None;
                }
            }
            '}' => {
                if depth == 1 {
                    if let (Some(f), Some(p)) = (file.take(), password.take()) {
                        out.insert(f.rsplit('/').next().unwrap_or(&f).to_owned(), p);
                    }
                }
                depth = depth.saturating_sub(1);
            }
            '"' => {
                let mut s = String::new();
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                        match chars[i] {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'u' => {
                                let hex: String = chars.iter().skip(i + 1).take(4).collect();
                                if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                    s.push(c);
                                }
                                i += 4;
                            }
                            other => s.push(other),
                        }
                    } else {
                        s.push(chars[i]);
                    }
                    i += 1;
                }
                // A string followed by `:` is a key; otherwise a value.
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if chars.get(j) == Some(&':') {
                    key = Some(s);
                } else if depth == 1 {
                    match key.as_deref() {
                        Some("file") => file = Some(s),
                        Some("password") => password = Some(s),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    out.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) && p.is_file());
    out.sort();
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(dir) = args.get(1) else {
        eprintln!("usage: corpus <dir> [out.tsv]");
        std::process::exit(2);
    };
    let paths = files(Path::new(dir));
    let passwords = manifest_passwords(Path::new(dir));
    println!("passwords from the pdf.js manifest: {}", passwords.len());
    let mut rows = Vec::with_capacity(paths.len());
    for (n, path) in paths.iter().enumerate() {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let mut row = Row { file: path.file_name().unwrap_or_default().to_string_lossy().into_owned(), ..Row::default() };
        let password = passwords.get(&row.file).cloned().unwrap_or_default();
        run_ours(bytes.clone(), password.clone(), &mut row);
        run_diff(bytes, password, &mut row);
        if row.ours == "panic" || row.ours == "timeout" {
            eprintln!("[{n}] {}: {}", row.file, row.ours);
        }
        rows.push(row);
    }

    let mut tsv = String::from(
        "file\tours\trepaired\tencrypted\tpages\tpages_ok\tpage_error\timages\timages_ok\timage_error\tms\tlopdf\tsame\tdifferent\tonly_ours\tonly_theirs\n",
    );
    for r in &rows {
        let _ = writeln!(
            tsv,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.file, r.ours, r.repaired, r.encrypted, r.pages, r.pages_ok, r.page_error, r.images, r.images_ok,
            r.image_error, r.millis, r.lopdf, r.same, r.different, r.only_ours, r.only_theirs
        );
    }
    let out = args.get(2).map_or_else(|| PathBuf::from("parity/out/corpus.tsv"), PathBuf::from);
    if let Some(parent) = out.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&out, tsv);

    // Summary.
    let count = |f: &dyn Fn(&Row) -> bool| rows.iter().filter(|r| f(r)).count();
    let total = rows.len();
    println!("files                      {total}");
    println!("ours: open                 {}", count(&|r| r.ours == "ok"));
    println!("ours: open, every page ok  {}", count(&|r| r.ours == "ok" && r.pages > 0 && r.pages_ok == r.pages));
    println!("ours: repaired             {}", count(&|r| r.repaired));
    println!("ours: PANIC                {}", count(&|r| r.ours == "panic"));
    println!("ours: TIMEOUT              {}", count(&|r| r.ours == "timeout"));
    println!("lopdf: open                {}", count(&|r| r.lopdf == "ok"));
    println!("lopdf: panic               {}", count(&|r| r.lopdf == "panic"));
    println!("lopdf: loaded, not decrypted {}", count(&|r| r.lopdf == "undecrypted"));
    println!("both open                  {}", count(&|r| r.ours == "ok" && r.lopdf == "ok"));
    println!("ours only                  {}", count(&|r| r.ours == "ok" && r.lopdf != "ok"));
    println!("lopdf only                 {}", count(&|r| r.ours != "ok" && r.lopdf == "ok"));
    println!("both open, trees identical {}", count(&|r| r.ours == "ok" && r.lopdf == "ok" && r.different + r.only_ours + r.only_theirs == 0));
    let pages: usize = rows.iter().map(|r| r.pages).sum();
    let pages_ok: usize = rows.iter().map(|r| r.pages_ok).sum();
    let images: usize = rows.iter().map(|r| r.images).sum();
    let images_ok: usize = rows.iter().map(|r| r.images_ok).sum();
    println!("pages parsed               {pages_ok} / {pages}");
    println!("images decoded             {images_ok} / {images}");
    let slowest = rows.iter().max_by_key(|r| r.millis);
    if let Some(r) = slowest {
        println!("slowest                    {} ms ({})", r.millis, r.file);
    }
    let mut errors: BTreeMap<&str, usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.ours.starts_with("error")) {
        *errors.entry(r.ours.as_str()).or_default() += 1;
    }
    println!("\nload errors:");
    for (e, n) in &errors {
        println!("  {n:4}  {e}");
    }
    let mut page_errors: BTreeMap<&str, usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| !r.page_error.is_empty()) {
        *page_errors.entry(r.page_error.as_str()).or_default() += 1;
    }
    println!("\npage errors (files):");
    for (e, n) in &page_errors {
        println!("  {n:4}  {e}");
    }
    let mut image_errors: BTreeMap<&str, usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| !r.image_error.is_empty()) {
        *image_errors.entry(r.image_error.as_str()).or_default() += 1;
    }
    println!("\nimage errors (files):");
    for (e, n) in &image_errors {
        println!("  {n:4}  {e}");
    }
    println!("\nrows written to {}", out.display());
}

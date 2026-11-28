//! The twin-vs-scalar oracle and byte census over a corpus, and the timed
//! workload for each codec class.
//!
//! ```text
//! rusty_pdf_bench <dir>                     census + one hash per class (deterministic)
//! rusty_pdf_bench <dir> --time <class> <n>  time <n> passes over that class, in memory
//! ```
//!
//! Build it once per arm (features `inflate-simd`, `jpeg-scalar`, or a
//! `--cfg aes_backend="soft"` RUSTFLAGS) and compare the hashes: a SIMD twin
//! matches its scalar path exactly when every class hash is equal.
//!
//! Classes: `flate` (every non-image stream with a Flate or LZW filter,
//! decoded), `dct`, `jpx`, `jbig2`, `ccitt`, `raw` (image samples), and
//! `crypt` (every object of every encrypted file, decrypted).
//!
//! The timed mode loads every file first and times only the class's decodes,
//! with `std::time::Instant`. It prints `TIME_NS <best> LOOPS <n>` and the
//! clock's observed quantum, and the same work counters as the census.

mod alloc;

use rusty_pdf_core::{Document, ImageOptions, LoadOptions, Object, ObjectId};

#[global_allocator]
static ALLOC: alloc::Counting = alloc::Counting;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

const CLASSES: [&str; 7] = ["flate", "dct", "jpx", "jbig2", "ccitt", "raw", "crypt"];

/// FNV-1a 64, folded over (length, bytes) so empty outputs still count.
#[derive(Clone, Copy)]
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn eat(&mut self, bytes: &[u8]) {
        for b in (bytes.len() as u64).to_le_bytes().iter().chain(bytes) {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

#[derive(Clone, Copy)]
struct Tally {
    items: u64,
    bytes: u64,
    errors: u64,
    hash: Fnv,
}

impl Default for Tally {
    fn default() -> Self {
        Self { items: 0, bytes: 0, errors: 0, hash: Fnv::new() }
    }
}

impl Tally {
    fn ok(&mut self, out: &[u8]) {
        self.items += 1;
        self.bytes += out.len() as u64;
        self.hash.eat(out);
    }
    fn err(&mut self, what: &str) {
        self.errors += 1;
        self.hash.eat(what.as_bytes());
    }
}

/// Which class a stream belongs to, if any.
fn class_of(doc: &Document, dict: &rusty_pdf_core::Dictionary) -> Option<&'static str> {
    let filters: Vec<Vec<u8>> = match dict.get(b"Filter").and_then(|f| doc.resolve(f).ok()) {
        Some(Object::Name(n)) => vec![n.clone()],
        Some(Object::Array(a)) => a.iter().filter_map(|o| doc.resolve(o).ok()?.as_name().ok().map(<[u8]>::to_vec)).collect(),
        _ => Vec::new(),
    };
    let image = dict.get_name(b"Subtype") == Some(b"Image");
    let last = filters.last().map(Vec::as_slice);
    match last {
        Some(b"DCTDecode" | b"DCT") => Some("dct"),
        Some(b"JPXDecode") => Some("jpx"),
        Some(b"JBIG2Decode") => Some("jbig2"),
        Some(b"CCITTFaxDecode" | b"CCF") => Some("ccitt"),
        _ if image => Some("raw"),
        _ if filters.iter().any(|f| matches!(f.as_slice(), b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW")) => Some("flate"),
        _ => None,
    }
}

struct Loaded {
    doc: Document,
    /// Objects per class, in object order.
    work: BTreeMap<&'static str, Vec<ObjectId>>,
}

fn passwords(dir: &Path) -> BTreeMap<String, String> {
    // The same manifest scan as the corpus runner, reduced: `"file"` then
    // `"password"` within one object.
    let mut out = BTreeMap::new();
    let Some(text) = dir.parent().and_then(|p| std::fs::read_to_string(p.join("test_manifest.json")).ok()) else {
        return out;
    };
    for obj in text.split('}') {
        let field = |key: &str| {
            let at = obj.find(&format!("\"{key}\""))?;
            let rest = &obj[at + key.len() + 2..];
            let start = rest.find('"')? + 1;
            let end = start + rest[start..].find('"')?;
            Some(rest[start..end].to_owned())
        };
        if let (Some(f), Some(p)) = (field("file"), field("password")) {
            // Non-ASCII passwords in the manifest are \u escapes; decode them.
            let mut decoded = String::new();
            let mut chars = p.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '\\' && chars.peek() == Some(&'u') {
                    chars.next();
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        decoded.push(ch);
                    }
                } else {
                    decoded.push(c);
                }
            }
            out.insert(f.rsplit('/').next().unwrap_or(&f).to_owned(), decoded);
        }
    }
    out
}

/// Every PDF in `dir` as (bytes, password), read before anything is counted.
fn read_all(dir: &Path) -> Vec<(Vec<u8>, String)> {
    let pw = passwords(dir);
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    paths.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")));
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let bytes = std::fs::read(&path).ok()?;
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            Some((bytes, pw.get(&name).cloned().unwrap_or_default()))
        })
        .collect()
}

fn load_all(dir: &Path) -> Vec<Loaded> {
    let pw = passwords(dir);
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    paths.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")));
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let password = pw.get(&name).cloned().unwrap_or_default();
        let Ok(doc) = Document::load_with(&bytes, &LoadOptions::with_password(password)) else { continue };
        let mut work: BTreeMap<&'static str, Vec<ObjectId>> = BTreeMap::new();
        for id in doc.object_ids().collect::<Vec<_>>() {
            if let Ok(Object::Stream(s)) = doc.get_object(id) {
                if let Some(c) = class_of(&doc, &s.dict) {
                    work.entry(c).or_default().push(id);
                }
            }
            if doc.is_encrypted() {
                work.entry("crypt").or_default().push(id);
            }
        }
        out.push(Loaded { doc, work });
    }
    out
}

/// One item's output: its bytes and any alpha plane, or why it failed.
type Output = Result<(Vec<u8>, Option<Vec<u8>>), String>;

/// Fold one output into a tally (items, bytes, errors, FNV over everything).
fn fold(tally: &mut Tally, out: &Output) {
    match out {
        Ok((bytes, alpha)) => {
            tally.ok(bytes);
            if let Some(a) = alpha {
                tally.hash.eat(a);
            }
        }
        Err(e) => tally.err(e),
    }
}

/// Do one class's work over every file, handing each output to `sink` by
/// move. The sink decides what it costs: the census and timing modes hash in
/// it, the instruction-count mode only stores, so hashing never enters a count.
fn run_class(files: &[Loaded], class: &str, sink: &mut dyn FnMut(Output)) {
    let options = ImageOptions::default();
    // Page-level classes: every page's operations, or its text layer. The
    // anchor is the operation count / the text itself.
    if class == "content" || class == "text" {
        for f in files {
            for i in 0..f.doc.page_count() {
                let Ok(page) = f.doc.page(i) else { continue };
                if class == "content" {
                    sink(page.operations().map(|ops| ((ops.len() as u64).to_le_bytes().to_vec(), None)).map_err(|e| e.to_string()));
                } else {
                    sink(page.extract_text(64 << 20).map(|t| (t.into_bytes(), None)).map_err(|e| e.to_string()));
                }
            }
        }
        return;
    }
    for f in files {
        let Some(ids) = f.work.get(class) else { continue };
        for id in ids {
            if class == "crypt" {
                // The object as decrypted at load.
                sink(match f.doc.get_object(*id) {
                    Ok(Object::Stream(s)) => Ok((s.raw().to_vec(), None)),
                    Ok(o) => Ok((format!("{o:?}").into_bytes(), None)),
                    Err(e) => Err(e.to_string()),
                });
                continue;
            }
            let Ok(Object::Stream(s)) = f.doc.get_object(*id) else { continue };
            if class == "flate" {
                sink(f.doc.decode_stream_lenient(s, 256 << 20).map(|(d, _)| (d, None)).map_err(|e| e.to_string()));
            } else {
                sink(f.doc.decode_image(s, &options).map(|img| (img.samples, img.alpha)).map_err(|e| e.to_string()));
            }
        }
    }
}

/// `run_class` folding straight into a tally.
fn tally_class(files: &[Loaded], class: &str, tally: &mut Tally) {
    run_class(files, class, &mut |out| fold(tally, &out));
}

// `aes_backend` is RustCrypto's cfg, set through RUSTFLAGS for the soft arm.
#[allow(unexpected_cfgs)]
fn arm() -> String {
    let mut parts = Vec::new();
    parts.push(if cfg!(feature = "inflate-simd") { "inflate=simd" } else { "inflate=scalar" });
    parts.push(if cfg!(feature = "jpeg-scalar") { "jpeg=scalar" } else { "jpeg=simd" });
    parts.push(if cfg!(aes_backend = "soft") { "aes=soft" } else { "aes=auto" });
    parts.join(" ")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(args.get(1).expect("usage: rusty_pdf_bench <dir> [--time <class> <n>]"));
    if args.get(2).map(String::as_str) == Some("--alloc") {
        alloc_census(&dir);
        return;
    }
    // `--ir <class> [limit]`: the instruction-count workload. Run under
    // callgrind with `--collect-atstart=no --toggle-collect=*ir_work*` (or
    // `*ir_load*` for the `load` class): only that one function's work is
    // counted, so file reading and setup never enter the number.
    if args.get(2).map(String::as_str) == Some("--ir") {
        let class = args.get(3).expect("class").clone();
        let limit = args.get(4).and_then(|n| n.parse().ok()).unwrap_or(usize::MAX);
        let mut raw = read_all(&dir);
        raw.truncate(limit);
        let docs = ir_load(&raw);
        if class == "load" {
            println!("IR load docs {}", docs.len());
            return;
        }
        let files = classify(docs);
        let outputs = ir_work(&files, &class);
        // Hashed here, after the counted function has returned.
        let mut tally = Tally::default();
        for out in &outputs {
            fold(&mut tally, out);
        }
        println!("IR {class} ITEMS {} BYTES {} ERRORS {} HASH {:016x}", tally.items, tally.bytes, tally.errors, tally.hash.0);
        return;
    }
    let files = load_all(&dir);
    println!("ARM {}  files {}", arm(), files.len());

    // `--items <class> [dump_dir]`: one line per item (file index, object,
    // hash, length); with a directory, also each item's output bytes, so two
    // arms can be compared sample by sample.
    if args.get(2).map(String::as_str) == Some("--items") {
        let class = args.get(3).expect("class").as_str();
        let dump = args.get(4).map(PathBuf::from);
        if let Some(d) = &dump {
            std::fs::create_dir_all(d).expect("dump dir");
        }
        let options = ImageOptions::default();
        for (fi, f) in files.iter().enumerate() {
            let Some(ids) = f.work.get(class) else { continue };
            for id in ids {
                let Ok(Object::Stream(s)) = f.doc.get_object(*id) else { continue };
                let out = if class == "flate" {
                    f.doc.decode_stream_lenient(s, 256 << 20).map(|(d, _)| d).map_err(|e| e.to_string())
                } else {
                    f.doc
                        .decode_image(s, &options)
                        .map(|img| {
                            println!("  dims {}x{} {:?}", img.width, img.height, img.color_space);
                            img.samples
                        })
                        .map_err(|e| e.to_string())
                };
                let mut h = Fnv::new();
                match &out {
                    Ok(bytes) => h.eat(bytes),
                    Err(e) => h.eat(e.as_bytes()),
                }
                println!("ITEM {fi} {} {:016x} {}", id.0, h.0, out.as_ref().map_or(0, Vec::len));
                if let (Some(d), Ok(bytes)) = (&dump, &out) {
                    std::fs::write(d.join(format!("{fi}_{}.bin", id.0)), bytes).expect("dump");
                }
            }
        }
        return;
    }

    if args.get(2).map(String::as_str) == Some("--time") {
        let class = args.get(3).expect("class").as_str();
        // Decryption happens while a file loads, outside any timed region, so
        // the crypt class is an oracle class only.
        assert!(
            class != "crypt" && (CLASSES.contains(&class) || class == "content" || class == "text"),
            "time one of flate, dct, jpx, jbig2, ccitt, raw, content, text"
        );
        let loops: u32 = args.get(4).and_then(|n| n.parse().ok()).unwrap_or(5);
        let mut best = u128::MAX;
        let mut readings = Vec::new();
        let mut tally = Tally::default();
        for _ in 0..loops {
            tally = Tally::default();
            let t = Instant::now();
            tally_class(&files, class, &mut tally);
            let ns = t.elapsed().as_nanos();
            readings.push(ns);
            best = best.min(ns);
        }
        readings.sort_unstable();
        let quantum = readings.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0).min().unwrap_or(0);
        println!(
            "CLASS {class} ITEMS {} BYTES {} ERRORS {} HASH {:016x} TIME_NS {best} LOOPS {loops} QUANTUM_NS {quantum}",
            tally.items, tally.bytes, tally.errors, tally.hash.0
        );
        return;
    }

    for class in CLASSES {
        let mut tally = Tally::default();
        tally_class(&files, class, &mut tally);
        println!(
            "CLASS {class:<6} ITEMS {:>6} BYTES {:>12} ERRORS {:>4} HASH {:016x}",
            tally.items, tally.bytes, tally.errors, tally.hash.0
        );
    }
}

/// `--alloc`: allocations, bytes and reallocations per phase of real work, with
/// sampled call sites and the work anchor (class hashes) beside them.
fn alloc_census(dir: &Path) {
    let raw = read_all(dir);
    let mut docs: Vec<Document> = Vec::new();
    let report = |phase: &str, c: alloc::Census, anchor: String| {
        println!(
            "PHASE {phase:<7} ALLOCS {:>10} BYTES {:>13} REALLOCS {:>8} REALLOC_BYTES {:>13} {anchor}",
            c.calls, c.bytes, c.reallocs, c.realloc_bytes
        );
        for (site, n) in c.sites.iter().take(8) {
            println!("    ~{:>9}  {site}", n * alloc::SAMPLE_EVERY);
        }
    };
    let c = alloc::census(|| {
        for (bytes, password) in &raw {
            if let Ok(d) = Document::load_with(bytes, &LoadOptions::with_password(password.as_str())) {
                docs.push(d);
            }
        }
    });
    report("load", c, format!("docs {}", docs.len()));
    // Classes need the per-document work lists; build them uncounted.
    let files: Vec<Loaded> = docs
        .into_iter()
        .map(|doc| {
            let mut work: BTreeMap<&'static str, Vec<ObjectId>> = BTreeMap::new();
            for id in doc.object_ids().collect::<Vec<_>>() {
                if let Ok(Object::Stream(s)) = doc.get_object(id) {
                    if let Some(class) = class_of(&doc, &s.dict) {
                        work.entry(class).or_default().push(id);
                    }
                }
            }
            Loaded { doc, work }
        })
        .collect();
    for class in ["flate", "dct", "jpx", "jbig2", "ccitt", "raw"] {
        let mut tally = Tally::default();
        let c = alloc::census(|| tally_class(&files, class, &mut tally));
        report(class, c, format!("items {} hash {:016x}", tally.items, tally.hash.0));
    }
    let mut ops = 0u64;
    let c = alloc::census(|| {
        for f in &files {
            for i in 0..f.doc.page_count() {
                if let Ok(o) = f.doc.page(i).and_then(|p| p.operations()) {
                    ops += o.len() as u64;
                }
            }
        }
    });
    report("content", c, format!("operations {ops}"));
    let mut chars = 0u64;
    let mut h = Fnv::new();
    let c = alloc::census(|| {
        for f in &files {
            for i in 0..f.doc.page_count() {
                if let Ok(t) = f.doc.page(i).and_then(|p| p.extract_text(64 << 20)) {
                    chars += t.chars().count() as u64;
                    h.eat(t.as_bytes());
                }
            }
        }
    });
    report("text", c, format!("chars {chars} hash {:016x}", h.0));
}

/// Load every file: the counted region of `--ir load`.
#[inline(never)]
fn ir_load(raw: &[(Vec<u8>, String)]) -> Vec<Document> {
    raw.iter()
        .filter_map(|(bytes, password)| Document::load_with(bytes, &LoadOptions::with_password(password.as_str())).ok())
        .collect()
}

/// One class's work over every file: the counted region of `--ir <class>`.
/// Outputs are kept, not hashed: the instructions counted are the library's.
#[inline(never)]
fn ir_work(files: &[Loaded], class: &str) -> Vec<Output> {
    let mut outputs = Vec::new();
    run_class(files, class, &mut |out| outputs.push(out));
    outputs
}

/// Attach each document's per-class work list (uncounted setup).
fn classify(docs: Vec<Document>) -> Vec<Loaded> {
    docs.into_iter()
        .map(|doc| {
            let mut work: BTreeMap<&'static str, Vec<ObjectId>> = BTreeMap::new();
            for id in doc.object_ids().collect::<Vec<_>>() {
                if let Ok(Object::Stream(s)) = doc.get_object(id) {
                    if let Some(class) = class_of(&doc, &s.dict) {
                        work.entry(class).or_default().push(id);
                    }
                }
            }
            Loaded { doc, work }
        })
        .collect()
}

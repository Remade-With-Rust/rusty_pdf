//! `rusty_pdf_core` against lopdf, on files lopdf writes and files we write.
//!
//! lopdf is the independent producer here: classic and modern (object
//! streams, cross-reference streams) layouts, and every encryption scheme
//! of the standard security handler.

use lopdf::encryption::crypt_filters::{Aes128CryptFilter, Aes256CryptFilter, CryptFilter};
use lopdf::{dictionary, EncryptionState, EncryptionVersion, Permissions};
use rusty_pdf_core::{Document, Error, LoadOptions, Object, SaveMode};
use rusty_pdf_parity::{diff, load_lopdf, load_ours};
use std::collections::BTreeMap;
use std::sync::Arc;

const CONTENT: &[u8] = b"BT /F1 24 Tf 72 700 Td (Hello, parity) Tj ET\n0.5 g 10 10 100 50 re f";

/// A three-page document with the usual object shapes.
fn sample() -> lopdf::Document {
    let mut doc = lopdf::Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let mut kids = Vec::new();
    for i in 0..3i64 {
        let mut content = lopdf::Stream::new(dictionary! {}, CONTENT.to_vec());
        if i != 1 {
            content.compress().unwrap();
        }
        let content = doc.add_object(content);
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content,
            "Rotate" => i * 90,
            "Annots" => vec![lopdf::Object::Dictionary(dictionary! {
                "Type" => "Annot", "Subtype" => "Text",
                "Rect" => vec![1.into(), 2.5.into(), 30.into(), 40.into()],
                "Contents" => lopdf::Object::string_literal(format!("note (on) page {i} \\ end")),
            })],
        });
        kids.push(lopdf::Object::Reference(page));
    }
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => 3,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        }),
    );
    let info = doc.add_object(dictionary! {
        "Title" => lopdf::Object::string_literal("Parity sample"),
        "Producer" => lopdf::Object::String(vec![0xFE, 0xFF, 0x00, 0x41], lopdf::StringFormat::Hexadecimal),
    });
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Info", info);
    doc.trailer.set(
        "ID",
        vec![
            lopdf::Object::String(b"0123456789abcdef".to_vec(), lopdf::StringFormat::Hexadecimal),
            lopdf::Object::String(b"fedcba9876543210".to_vec(), lopdf::StringFormat::Hexadecimal),
        ],
    );
    doc
}

/// lopdf 0.47 writes a cross-reference stream by default, and the save
/// options cannot turn that off; the document's own table type decides.
fn save_classic(doc: &mut lopdf::Document) -> Vec<u8> {
    let mut out = Vec::new();
    doc.reference_table.cross_reference_type = lopdf::xref::XrefType::CrossReferenceTable;
    doc.save_to(&mut out).unwrap();
    assert!(has_classic_trailer(&out), "not a classic layout");
    out
}

fn has_classic_trailer(bytes: &[u8]) -> bool {
    bytes.windows(8).any(|w| w == b"\ntrailer" || w == b"trailer\n")
}

fn classic() -> Vec<u8> {
    save_classic(&mut sample())
}

fn modern() -> Vec<u8> {
    let mut out = Vec::new();
    sample().save_modern(&mut out).unwrap();
    out
}

/// What every sample file must look like through our reader.
fn check_document(doc: &Document) {
    check_pages(doc);
    check_info(doc);
}

/// The pages, which a repair can always recover.
fn check_pages(doc: &Document) {
    assert_eq!(doc.page_count(), 3);
    for i in 0..3 {
        let page = doc.page(i).unwrap();
        assert_eq!(page.rotate(), u16::try_from(i * 90).unwrap());
        assert_eq!(page.media_box().width(), 595.0);
        assert_eq!(page.content(1 << 20).unwrap(), [CONTENT, b"\n"].concat());
        let ops = page.operations().unwrap();
        assert_eq!(ops.len(), 8);
        assert_eq!(ops[3].operator, "Tj");
        assert_eq!(ops[3].operands[0], Object::string("Hello, parity"));
        let annots = page.annotations().unwrap();
        assert_eq!(annots.len(), 1);
        assert_eq!(
            annots[0].get(b"Contents").unwrap().as_str().unwrap(),
            format!("note (on) page {i} \\ end").as_bytes()
        );
        assert!(page.resources().unwrap().has(b"Font"));
    }
}

/// The document information dictionary, which only the trailer names.
fn check_info(doc: &Document) {
    let info = doc.lookup(doc.trailer(), b"Info").unwrap().as_dict().unwrap();
    assert_eq!(info.get(b"Title").unwrap().as_str().unwrap(), b"Parity sample");
    assert_eq!(info.get(b"Producer").unwrap().as_str().unwrap(), [0xFE, 0xFF, 0x00, 0x41]);
}

fn assert_same_tree(bytes: &[u8], password: &str) {
    let mine = load_ours(bytes, password.as_bytes()).unwrap();
    let theirs = load_lopdf(bytes, password).unwrap();
    let d = diff(&mine, &theirs);
    assert!(d.is_clean(), "trees differ: {d:?}");
    assert!(d.same >= 10, "only {} objects compared", d.same);
}

#[test]
fn the_text_layer_agrees_with_lopdf() {
    for bytes in [classic(), modern()] {
        let doc = Document::load(&bytes).unwrap();
        let theirs = lopdf::Document::load_mem(&bytes).unwrap();
        for i in 0..3 {
            let ours = doc.page(i).unwrap().extract_text(1 << 20).unwrap();
            assert_eq!(ours, "Hello, parity");
            let number = u32::try_from(i + 1).unwrap();
            let lopdf_text = theirs.extract_text(&[number]).unwrap();
            assert_eq!(lopdf_text.trim(), ours, "page {i}");
        }
    }
}

#[test]
fn classic_layout() {
    let bytes = classic();
    let doc = Document::load(&bytes).unwrap();
    assert!(!doc.was_repaired() && !doc.is_encrypted());
    check_document(&doc);
    assert_same_tree(&bytes, "");
}

#[test]
fn object_streams_and_cross_reference_streams() {
    let bytes = modern();
    // The point of this file: no classic table anywhere.
    assert!(!has_classic_trailer(&bytes));
    let doc = Document::load(&bytes).unwrap();
    assert!(!doc.was_repaired());
    check_document(&doc);
    assert_same_tree(&bytes, "");
}

fn encrypted(version: u8, modern_layout: bool) -> Vec<u8> {
    let mut doc = sample();
    let permissions = Permissions::PRINTABLE | Permissions::COPYABLE;
    let key = [0x42u8; 32];
    let aes128: Arc<dyn CryptFilter> = Arc::new(Aes128CryptFilter);
    let aes256: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let requested = match version {
        1 => EncryptionVersion::V1 { document: &doc, owner_password: "owner", user_password: "user", permissions },
        2 => EncryptionVersion::V2 {
            document: &doc,
            owner_password: "owner",
            user_password: "user",
            key_length: 128,
            permissions,
        },
        4 => EncryptionVersion::V4 {
            document: &doc,
            encrypt_metadata: true,
            crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), aes128)]),
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password: "owner",
            user_password: "user",
            permissions,
        },
        _ => EncryptionVersion::V5 {
            encrypt_metadata: true,
            crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), aes256)]),
            file_encryption_key: &key,
            stream_filter: b"StdCF".to_vec(),
            string_filter: b"StdCF".to_vec(),
            owner_password: "owner",
            user_password: "user",
            permissions,
        },
    };
    let state = EncryptionState::try_from(requested).unwrap();
    doc.encrypt(&state).unwrap();
    if modern_layout {
        let mut out = Vec::new();
        doc.save_modern(&mut out).unwrap();
        out
    } else {
        save_classic(&mut doc)
    }
}

#[test]
fn every_encryption_scheme_opens_with_either_password() {
    for modern_layout in [false, true] {
        for version in [1u8, 2, 4, 5] {
            let bytes = encrypted(version, modern_layout);
            let what = format!("V{version}, modern layout {modern_layout}");
            // The text must not be readable in the file itself.
            assert!(!bytes.windows(13).any(|w| w == b"Parity sample"), "{what}: not encrypted");

            assert_eq!(Document::load(&bytes).unwrap_err(), Error::Password, "{what}");
            let wrong = LoadOptions::with_password("nope");
            assert_eq!(Document::load_with(&bytes, &wrong).unwrap_err(), Error::Password, "{what}");

            for (password, owner) in [("user", false), ("owner", true)] {
                let doc = Document::load_with(&bytes, &LoadOptions::with_password(password)).unwrap();
                assert!(doc.is_encrypted(), "{what}");
                assert_eq!(doc.opened_as_owner(), owner, "{what} with {password}");
                check_document(&doc);
            }
            assert_same_tree(&bytes, "user");

            // A rewrite comes out decrypted and whole.
            let doc = Document::load_with(&bytes, &LoadOptions::with_password("user")).unwrap();
            let plain = doc.save(SaveMode::Rewrite).unwrap();
            let again = Document::load(&plain).unwrap();
            assert!(!again.is_encrypted(), "{what}");
            check_document(&again);
            assert!(load_lopdf(&plain, "").is_ok(), "{what}: lopdf rejects our rewrite");
        }
    }
}

#[test]
fn our_rewrite_reads_back_the_same_in_both_readers() {
    for bytes in [classic(), modern()] {
        let doc = Document::load(&bytes).unwrap();
        let saved = doc.save(SaveMode::Rewrite).unwrap();
        check_document(&Document::load(&saved).unwrap());
        // lopdf reads our output as the tree lopdf read from the original.
        let before = load_lopdf(&bytes, "").unwrap();
        let after = load_lopdf(&saved, "").unwrap();
        let d = diff(&after, &before);
        assert!(d.is_clean(), "{d:?}");
        // Saving is deterministic.
        assert_eq!(saved, Document::load(&bytes).unwrap().save(SaveMode::Rewrite).unwrap());
    }
}

#[test]
fn incremental_save_appends_and_both_readers_see_the_change() {
    for bytes in [classic(), modern()] {
        let mut doc = Document::load(&bytes).unwrap();
        // Unchanged: byte for byte the original.
        assert_eq!(doc.save(SaveMode::Incremental).unwrap(), bytes);

        let page = doc.pages().unwrap()[0];
        doc.get_object_mut(page).unwrap().as_dict_mut().unwrap().set("Rotate", 270);
        let note = doc.add_object(Object::string("added later"));
        doc.trailer_mut().set("Note", note);
        let doomed = doc.pages().unwrap()[2];
        let annots = doc.get_dictionary(doomed).unwrap().get(b"Contents").unwrap().as_reference().unwrap();
        doc.delete_object(annots);

        let saved = doc.save(SaveMode::Incremental).unwrap();
        assert!(saved.starts_with(&bytes), "the original bytes must be untouched");
        assert!(saved.len() > bytes.len());

        let again = Document::load(&saved).unwrap();
        assert!(!again.was_repaired(), "our own update must be readable without repair");
        assert_eq!(again.page(0).unwrap().rotate(), 270);
        assert_eq!(again.page(1).unwrap().rotate(), 90);
        assert_eq!(again.lookup(again.trailer(), b"Note").unwrap().as_str().unwrap(), b"added later");
        assert_eq!(again.page(2).unwrap().content(1 << 20).unwrap(), b"", "a deleted object reads as null");

        let theirs = lopdf::Document::load_mem(&saved).unwrap();
        let rotate = theirs.get_dictionary((page.0, page.1)).unwrap().get(b"Rotate").unwrap().as_i64().unwrap();
        assert_eq!(rotate, 270);
        assert!(theirs.get_object((note.0, note.1)).is_ok());
    }
}

/// Damage the cross-reference data in ways real files are damaged, and
/// expect the same document back, flagged as repaired.
#[test]
fn broken_cross_reference_data_is_rebuilt() {
    let good = classic();
    let reference = load_ours(&good, b"").unwrap();
    let position = |needle: &[u8]| good.windows(needle.len()).rposition(|w| w == needle).unwrap();

    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    // startxref points into the middle of nowhere.
    let mut bytes = good.clone();
    let at = position(b"startxref") + 10;
    bytes[at] = b'7';
    cases.push(("wrong startxref", bytes));
    // No startxref, no trailer keyword, no %%EOF: cut before the table.
    cases.push(("truncated before xref", good[..position(b"\nxref")].to_vec()));
    // Every offset in the table shifted: junk prepended to the file.
    cases.push(("junk before the header", [b"junk junk junk\n".as_slice(), &good].concat()));
    // The table itself overwritten.
    let mut bytes = good.clone();
    let table = position(b"\nxref") + 1;
    for b in &mut bytes[table + 5..table + 60] {
        *b = b'9';
    }
    cases.push(("garbage in the table", bytes));

    for (what, bytes) in cases {
        let doc = Document::load(&bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!(doc.was_repaired(), "{what}");
        check_pages(&doc);
        // A file cut before its trailer has lost `/Info`: nothing else
        // names it. Every other case keeps everything.
        let trailer_survived = what != "truncated before xref";
        if trailer_survived {
            check_info(&doc);
            let mine = load_ours(&bytes, b"").unwrap();
            let d = diff(&mine, &reference);
            assert!(d.is_clean(), "{what}: {d:?}");
        }
        // A repaired file cannot be saved incrementally, and says so; a
        // rewrite produces a clean one.
        assert!(matches!(doc.save(SaveMode::Incremental), Err(Error::Unsupported(_))), "{what}");
        let clean = Document::load(&doc.save(SaveMode::Rewrite).unwrap()).unwrap();
        assert!(!clean.was_repaired(), "{what}");
        check_pages(&clean);
    }
}

/// The same for a file with no classic table at all: the objects live in
/// object streams, which a scan for `N G obj` cannot see directly.
#[test]
fn a_broken_cross_reference_stream_is_rebuilt_through_the_object_streams() {
    let good = modern();
    let at = good.windows(9).rposition(|w| w == b"startxref").unwrap();
    let bytes = good[..at].to_vec();
    let doc = Document::load(&bytes).unwrap();
    assert!(doc.was_repaired());
    check_document(&doc);
    let d = diff(&load_ours(&bytes, b"").unwrap(), &load_ours(&good, b"").unwrap());
    assert!(d.is_clean(), "{d:?}");
}

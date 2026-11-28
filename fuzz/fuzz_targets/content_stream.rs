//! Parse arbitrary bytes as a content stream and round-trip them.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rusty_pdf_core::Content;

fuzz_target!(|data: &[u8]| {
    if let Ok(content) = Content::parse(data) {
        let encoded = content.encode();
        // What we write, we read back to the same operations.
        let again = Content::parse(&encoded).expect("re-parse of our own output");
        assert_eq!(again.operations.len(), content.operations.len());
    }
});

//! Serialising objects and saving documents.

use crate::document::Document;
use crate::error::{Error, Result};
use crate::object::{Dictionary, Object, ObjectId, StringFormat};
use crate::parser::is_regular;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;

/// How [`Document::save`] writes the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SaveMode {
    /// Write a new file from the objects reachable from the trailer.
    /// Unreachable objects are dropped, object streams are unpacked, and an
    /// encrypted source comes out decrypted.
    #[default]
    Rewrite,
    /// Keep every byte of the loaded file and append the changed objects
    /// with a new cross-reference section. Existing digital signatures stay
    /// valid. Not available for a document whose cross-reference data had
    /// to be rebuilt, nor (yet) for an encrypted one.
    Incremental,
}

/// Trailer keys that describe the old file's layout, not the document.
const LAYOUT_KEYS: [&[u8]; 9] =
    [b"Prev", b"XRefStm", b"Size", b"W", b"Index", b"Filter", b"DecodeParms", b"Length", b"Type"];

pub(crate) fn write_name(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'/');
    for &b in name {
        if is_regular(b) && b != b'#' && (0x21..=0x7E).contains(&b) {
            out.push(b);
        } else {
            let _ = write!(out, "#{b:02X}");
        }
    }
}

fn write_string(out: &mut Vec<u8>, bytes: &[u8], format: StringFormat) {
    match format {
        StringFormat::Hex => {
            out.push(b'<');
            for b in bytes {
                let _ = write!(out, "{b:02X}");
            }
            out.push(b'>');
        }
        StringFormat::Literal => {
            out.push(b'(');
            for &b in bytes {
                match b {
                    b'(' | b')' | b'\\' => {
                        out.push(b'\\');
                        out.push(b);
                    }
                    // A raw CR would be read back as LF.
                    b'\r' => out.extend_from_slice(b"\\r"),
                    _ => out.push(b),
                }
            }
            out.push(b')');
        }
    }
}

fn write_real(out: &mut Vec<u8>, value: f64) {
    if !value.is_finite() {
        out.push(b'0');
        return;
    }
    // `Display` for f64 never uses an exponent, which PDF does not have, and
    // prints the shortest digits that read back to the same value.
    let text = value.to_string();
    out.extend_from_slice(text.as_bytes());
    if !text.contains('.') {
        // Keep it a real when read back.
        out.extend_from_slice(b".0");
    }
}

/// Whether the token for `object` starts with a regular character, and so
/// needs white space after a preceding regular token.
const fn starts_regular(object: &Object) -> bool {
    matches!(
        object,
        Object::Null | Object::Boolean(_) | Object::Integer(_) | Object::Real(_) | Object::Reference(_)
    )
}

/// Serialise `object`. `generation` gives the generation to write for a
/// reference to an object number, so that references agree with the object
/// headers written.
pub(crate) fn write_object(out: &mut Vec<u8>, object: &Object, generation: &dyn Fn(u32) -> u16) {
    match object {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Boolean(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Object::Integer(i) => {
            let _ = write!(out, "{i}");
        }
        Object::Real(r) => write_real(out, *r),
        Object::Name(n) => write_name(out, n),
        Object::String(s, format) => write_string(out, s, *format),
        Object::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_object(out, item, generation);
            }
            out.push(b']');
        }
        Object::Dictionary(d) => write_dictionary(out, d, generation),
        // A stream is only meaningful as an indirect object; nested in
        // another object it can only be written as its dictionary.
        Object::Stream(s) => write_dictionary(out, &s.dict, generation),
        Object::Reference((num, _)) => {
            let _ = write!(out, "{num} {} R", generation(*num));
        }
    }
}

fn write_dictionary(out: &mut Vec<u8>, dict: &Dictionary, generation: &dyn Fn(u32) -> u16) {
    out.extend_from_slice(b"<<");
    for (key, value) in dict.iter() {
        write_name(out, key);
        if starts_regular(value) {
            out.push(b' ');
        }
        write_object(out, value, generation);
    }
    out.extend_from_slice(b">>");
}

/// `N G obj … endobj`, with stream data when the object is a stream.
fn write_indirect(out: &mut Vec<u8>, id: ObjectId, object: &Object, generation: &dyn Fn(u32) -> u16) {
    let _ = writeln!(out, "{} {} obj", id.0, id.1);
    match object {
        Object::Stream(s) => {
            // The length written is the length of the bytes written,
            // whatever the dictionary said (it may have been indirect).
            let mut dict = s.dict.clone();
            dict.set("Length", s.raw().len());
            write_dictionary(out, &dict, generation);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(s.raw());
            out.extend_from_slice(b"\nendstream");
        }
        other => write_object(out, other, generation),
    }
    out.extend_from_slice(b"\nendobj\n");
}

/// Every reference inside `object`, pushed onto `found`.
fn references(object: &Object, found: &mut Vec<u32>) {
    let mut stack = vec![object];
    while let Some(o) = stack.pop() {
        match o {
            Object::Reference((num, _)) => found.push(*num),
            Object::Array(items) => stack.extend(items.iter()),
            Object::Dictionary(d) => stack.extend(d.iter().map(|(_, v)| v)),
            Object::Stream(s) => stack.extend(s.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
}

/// A classic cross-reference section for `entries` (object number to
/// `Some((offset, generation))`, or `None` for a free entry).
fn write_xref_table(out: &mut Vec<u8>, entries: &BTreeMap<u32, Option<(usize, u16)>>) {
    out.extend_from_slice(b"xref\n");
    let numbers: Vec<u32> = entries.keys().copied().collect();
    let mut i = 0;
    while i < numbers.len() {
        let mut j = i;
        while j + 1 < numbers.len() && numbers[j + 1] == numbers[j] + 1 {
            j += 1;
        }
        let _ = writeln!(out, "{} {}", numbers[i], j - i + 1);
        for num in &numbers[i..=j] {
            // Each entry is exactly 20 bytes (7.5.4).
            match entries.get(num).copied().flatten() {
                Some((offset, generation)) => {
                    let _ = write!(out, "{offset:010} {generation:05} n\r\n");
                }
                None => {
                    let generation = if *num == 0 { 65535 } else { 0 };
                    let _ = write!(out, "{:010} {generation:05} f\r\n", 0);
                }
            }
        }
        i = j + 1;
    }
}

impl Document {
    /// Serialise the document.
    pub fn save(&self, mode: SaveMode) -> Result<Vec<u8>> {
        match mode {
            SaveMode::Rewrite => self.save_rewrite(),
            SaveMode::Incremental => self.save_incremental(),
        }
    }

    fn document_trailer(&self) -> Dictionary {
        let mut trailer = self.trailer.clone();
        for key in LAYOUT_KEYS {
            trailer.remove(key);
        }
        trailer
    }

    fn save_rewrite(&self) -> Result<Vec<u8>> {
        let generation = |num: u32| self.generation_of(num);
        let mut trailer = self.document_trailer();
        // The output is not encrypted: every object is written decrypted.
        trailer.remove(b"Encrypt");

        // Everything reachable from the trailer, breadth first.
        let mut queue = Vec::new();
        references(&Object::Dictionary(trailer.clone()), &mut queue);
        let mut reachable = BTreeSet::new();
        while let Some(num) = queue.pop() {
            if !reachable.insert(num) {
                continue;
            }
            match self.get_object((num, 0)) {
                Ok(object) => references(object, &mut queue),
                Err(e @ Error::Limit { .. }) => return Err(e),
                // An object that cannot be read is a null object, which is
                // what leaving it out makes it.
                Err(_) => {
                    reachable.remove(&num);
                }
            }
        }

        let (major, minor) = self.version();
        let mut out = Vec::new();
        // The second line marks the file as binary for transfer programs.
        let _ = writeln!(out, "%PDF-{major}.{minor}");
        out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");
        let mut entries: BTreeMap<u32, Option<(usize, u16)>> = BTreeMap::new();
        entries.insert(0, None);
        for num in &reachable {
            let Ok(object) = self.get_object((*num, 0)) else { continue };
            // Cross-reference and object streams describe the old layout.
            if let Object::Stream(s) = object {
                if s.dict.is_type(b"XRef") || s.dict.is_type(b"ObjStm") {
                    continue;
                }
            }
            let id = (*num, generation(*num));
            entries.insert(*num, Some((out.len(), id.1)));
            write_indirect(&mut out, id, object, &generation);
        }
        let size = entries.keys().next_back().map_or(1, |n| u64::from(*n) + 1);
        trailer.set("Size", Object::Integer(i64::try_from(size).unwrap_or(i64::MAX)));
        let xref_at = out.len();
        write_xref_table(&mut out, &entries);
        out.extend_from_slice(b"trailer\n");
        write_dictionary(&mut out, &trailer, &generation);
        let _ = write!(out, "\nstartxref\n{xref_at}\n%%EOF\n");
        Ok(out)
    }

    fn save_incremental(&self) -> Result<Vec<u8>> {
        let Some((previous, previous_is_stream)) = self.previous_xref else {
            return Err(Error::Unsupported(
                "an incremental save needs the file's own cross-reference data, which was missing or had to be rebuilt; use SaveMode::Rewrite".into(),
            ));
        };
        if self.security().is_some() {
            return Err(Error::Unsupported(
                "incremental save of an encrypted document is not implemented; use SaveMode::Rewrite".into(),
            ));
        }
        let generation = |num: u32| self.generation_of(num);
        let mut out = self.data.to_vec();
        if !self.is_modified() {
            return Ok(out);
        }
        if out.last().is_some_and(|b| *b != b'\n' && *b != b'\r') {
            out.push(b'\n');
        }
        let mut entries: BTreeMap<u32, Option<(usize, u16)>> = BTreeMap::new();
        for num in &self.dirty {
            let object = self.get_object((*num, 0))?;
            let id = (*num, generation(*num));
            entries.insert(*num, Some((out.len(), id.1)));
            write_indirect(&mut out, id, object, &generation);
        }
        for num in &self.deleted {
            entries.insert(*num, None);
        }

        let mut trailer = self.document_trailer();
        trailer.set("Prev", previous);
        let xref_at = out.len();
        if previous_is_stream {
            // A file that uses cross-reference streams is updated with one
            // (7.5.8.4): objects in object streams cannot be reached through
            // a classic table.
            let num = self.max_object_number().saturating_add(1);
            entries.insert(num, Some((xref_at, 0)));
            trailer.set("Size", Object::Integer(i64::from(num) + 1));
            trailer.set("Type", "XRef");
            // Type (1 byte), offset (8 bytes), generation (2 bytes).
            trailer.set("W", vec![Object::Integer(1), Object::Integer(8), Object::Integer(2)]);
            let mut index = Vec::new();
            let mut rows = Vec::with_capacity(entries.len() * 11);
            let numbers: Vec<u32> = entries.keys().copied().collect();
            let mut i = 0;
            while i < numbers.len() {
                let mut j = i;
                while j + 1 < numbers.len() && numbers[j + 1] == numbers[j] + 1 {
                    j += 1;
                }
                index.push(Object::from(numbers[i]));
                index.push(Object::from(j - i + 1));
                i = j + 1;
            }
            for entry in entries.values() {
                match entry {
                    Some((offset, generation)) => {
                        rows.push(1);
                        rows.extend_from_slice(&(*offset as u64).to_be_bytes());
                        rows.extend_from_slice(&generation.to_be_bytes());
                    }
                    None => rows.extend_from_slice(&[0; 11]),
                }
            }
            trailer.set("Index", index);
            let stream = crate::Stream::new(trailer, rows);
            write_indirect(&mut out, (num, 0), &Object::Stream(stream), &generation);
        } else {
            let size = u64::from(self.max_object_number()) + 1;
            trailer.set("Size", Object::Integer(i64::try_from(size).unwrap_or(i64::MAX)));
            write_xref_table(&mut out, &entries);
            out.extend_from_slice(b"trailer\n");
            write_dictionary(&mut out, &trailer, &generation);
            out.push(b'\n');
        }
        let _ = write!(out, "startxref\n{xref_at}\n%%EOF\n");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    fn round_trip(object: &Object) -> Object {
        let mut out = Vec::new();
        write_object(&mut out, object, &|_| 0);
        Parser::new(&out, 0, 64).object().unwrap()
    }

    #[test]
    fn objects_survive_serialising() {
        let dict = crate::dictionary! {
            "Name" => Object::name("A B#/(x)\u{7f}"),
            "Str" => Object::string(b"a(b)\\c\r\n\x00\xff".to_vec()),
            "Hex" => Object::String(vec![0, 1, 254], StringFormat::Hex),
            "Real" => 5.0,
            "Small" => 0.000_001_5,
            "Neg" => -3,
            "Arr" => vec![Object::Null, true.into(), Object::Reference((7, 0)), Object::name("")],
            "Empty" => crate::Dictionary::new(),
        };
        let object = Object::Dictionary(dict);
        assert_eq!(round_trip(&object), object);
    }

    #[test]
    fn reals_have_no_exponent_and_stay_real() {
        let mut out = Vec::new();
        write_real(&mut out, 1e-7);
        write_real(&mut out, f64::NAN);
        write_real(&mut out, 3.0);
        assert_eq!(out, b"0.000000103.0");
    }
}

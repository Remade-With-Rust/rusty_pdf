//! Differential checks of `rusty_pdf_core` against `lopdf`.
//!
//! Both readers load the same bytes. Each object tree is converted to one
//! neutral shape ([`Value`]) and the two are compared object by object.
//! lopdf is an oracle here, never a dependency of a published crate.

use rusty_pdf_core as ours;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// A PDF object in a reader-neutral shape.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `null`.
    Null,
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A real.
    Real(f64),
    /// A name.
    Name(Vec<u8>),
    /// A string (decrypted).
    Str(Vec<u8>),
    /// An array.
    Array(Vec<Value>),
    /// A dictionary.
    Dict(BTreeMap<Vec<u8>, Value>),
    /// A stream: its dictionary and stored (decrypted, still encoded) bytes.
    Stream(BTreeMap<Vec<u8>, Value>, Vec<u8>),
    /// A reference, by object number.
    Ref(u32),
}

fn ours_dict(d: &ours::Dictionary) -> BTreeMap<Vec<u8>, Value> {
    d.iter().map(|(k, v)| (k.to_vec(), from_ours(v))).collect()
}

/// Convert one of our objects.
#[must_use]
pub fn from_ours(o: &ours::Object) -> Value {
    match o {
        ours::Object::Null => Value::Null,
        ours::Object::Boolean(b) => Value::Bool(*b),
        ours::Object::Integer(i) => Value::Int(*i),
        ours::Object::Real(r) => Value::Real(*r),
        ours::Object::Name(n) => Value::Name(n.clone()),
        ours::Object::String(s, _) => Value::Str(s.clone()),
        ours::Object::Array(a) => Value::Array(a.iter().map(from_ours).collect()),
        ours::Object::Dictionary(d) => Value::Dict(ours_dict(d)),
        ours::Object::Stream(s) => Value::Stream(ours_dict(&s.dict), s.raw().to_vec()),
        ours::Object::Reference(id) => Value::Ref(id.0),
    }
}

fn lopdf_dict(d: &lopdf::Dictionary) -> BTreeMap<Vec<u8>, Value> {
    d.iter().map(|(k, v)| (k.clone(), from_lopdf(v))).collect()
}

/// Convert one of lopdf's objects.
#[must_use]
pub fn from_lopdf(o: &lopdf::Object) -> Value {
    match o {
        lopdf::Object::Null => Value::Null,
        lopdf::Object::Boolean(b) => Value::Bool(*b),
        lopdf::Object::Integer(i) => Value::Int(*i),
        lopdf::Object::Real(r) => Value::Real(f64::from(*r)),
        lopdf::Object::Name(n) => Value::Name(n.clone()),
        lopdf::Object::String(s, _) => Value::Str(s.clone()),
        lopdf::Object::Array(a) => Value::Array(a.iter().map(from_lopdf).collect()),
        lopdf::Object::Dictionary(d) => Value::Dict(lopdf_dict(d)),
        lopdf::Object::Stream(s) => Value::Stream(lopdf_dict(&s.dict), s.content.clone()),
        lopdf::Object::Reference(id) => Value::Ref(id.0),
    }
}

/// Whether two values agree. Reals are compared at single precision, which
/// is all lopdf keeps; an integer and a real of the same value agree, since
/// the readers differ on how they read a number too large for an `i64`.
#[must_use]
pub fn same(a: &Value, b: &Value) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() <= 1e-5 * x.abs().max(y.abs()).max(1.0);
    // Precision loss past 2^53 does not matter to a tolerance comparison.
    #[allow(clippy::cast_precision_loss)]
    let int = |i: i64| i as f64;
    let dicts = |x: &BTreeMap<Vec<u8>, Value>, y: &BTreeMap<Vec<u8>, Value>| {
        // `/Length` is bookkeeping: one reader may keep an indirect one and
        // the other the resolved number.
        let keys = |d: &BTreeMap<Vec<u8>, Value>| d.keys().filter(|k| k.as_slice() != b"Length").cloned().collect::<Vec<_>>();
        keys(x) == keys(y) && keys(x).iter().all(|k| same(&x[k], &y[k]))
    };
    match (a, b) {
        (Value::Real(x), Value::Real(y)) => close(*x, *y),
        (Value::Int(x), Value::Real(y)) | (Value::Real(y), Value::Int(x)) => close(int(*x), *y),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Dict(x), Value::Dict(y)) => dicts(x, y),
        (Value::Stream(xd, xb), Value::Stream(yd, yb)) => dicts(xd, yd) && xb == yb,
        _ => a == b,
    }
}

/// Our reader's view of a file: every object, or why it would not load.
pub fn load_ours(bytes: &[u8], password: &[u8]) -> Result<BTreeMap<u32, Value>, String> {
    let options = ours::LoadOptions::with_password(password);
    let doc = ours::Document::load_with(bytes, &options).map_err(|e| e.to_string())?;
    // The encryption dictionary describes how the file is stored. lopdf
    // drops it once the file is decrypted; it is left out on our side too.
    let encrypt = doc.trailer().get(b"Encrypt").and_then(|o| o.as_reference().ok()).map(|id| id.0);
    Ok(doc
        .object_ids()
        .filter(|id| Some(id.0) != encrypt)
        .filter_map(|id| doc.get_object(id).ok().map(|o| (id.0, from_ours(o))))
        .collect())
}

/// lopdf's view of a file. A panic inside lopdf is reported as an error.
pub fn load_lopdf(bytes: &[u8], password: &str) -> Result<BTreeMap<u32, Value>, String> {
    let loaded = catch_unwind(AssertUnwindSafe(|| {
        if password.is_empty() {
            lopdf::Document::load_mem(bytes)
        } else {
            let options = lopdf::LoadOptions { password: Some(password.to_owned()), ..lopdf::LoadOptions::default() };
            lopdf::Document::load_mem_with_options(bytes, options)
        }
    }));
    match loaded {
        Ok(Ok(doc)) => Ok(doc.objects.iter().map(|(id, o)| (id.0, from_lopdf(o))).collect()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("panicked".into()),
    }
}

/// Whether an object only describes the file's layout (a cross-reference
/// stream or an object stream), which readers are free to keep or drop.
fn is_layout(v: &Value) -> bool {
    let Value::Stream(d, _) = v else { return false };
    matches!(d.get(b"Type".as_slice()), Some(Value::Name(n)) if n == b"XRef" || n == b"ObjStm")
}

/// The result of comparing two object trees.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Diff {
    /// Objects both readers have and agree on.
    pub same: usize,
    /// Object numbers both have, with different content.
    pub different: Vec<u32>,
    /// Object numbers only we have.
    pub only_ours: Vec<u32>,
    /// Object numbers only the oracle has.
    pub only_theirs: Vec<u32>,
}

impl Diff {
    /// No differences of any kind.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.different.is_empty() && self.only_ours.is_empty() && self.only_theirs.is_empty()
    }
}

/// Compare two object trees. Layout-only objects and null objects are left
/// out on both sides: a missing object *is* a null object.
#[must_use]
pub fn diff(mine: &BTreeMap<u32, Value>, theirs: &BTreeMap<u32, Value>) -> Diff {
    let counts = |v: &Value| !is_layout(v) && *v != Value::Null;
    let mut out = Diff::default();
    for (num, a) in mine.iter().filter(|(_, v)| counts(v)) {
        match theirs.get(num).filter(|v| counts(v)) {
            Some(b) if same(a, b) => out.same += 1,
            Some(_) => out.different.push(*num),
            None => out.only_ours.push(*num),
        }
    }
    for (num, _) in theirs.iter().filter(|(_, v)| counts(v)) {
        if !mine.get(num).is_some_and(counts) {
            out.only_theirs.push(*num);
        }
    }
    out
}

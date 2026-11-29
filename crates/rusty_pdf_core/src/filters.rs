//! Stream filters: Flate, LZW, ASCII85, ASCIIHex, RunLength and the PNG and
//! TIFF predictors.
//!
//! Every decoder takes `max`, the most bytes it may produce, and stops with
//! [`Error::Limit`] when the data would exceed it. Nothing is allocated from
//! a size the file declares.
//!
//! Each decoder returns the bytes and whether the encoded data was
//! **complete**: a stream that ends early, or turns to garbage part-way,
//! yields what was decoded before that point with `complete == false`. The
//! callers decide whether an incomplete result is acceptable.

use crate::error::{Error, Result};
use crate::object::Dictionary;
use rusty_zlib::{Deflate, DeflateFlush, Inflate, InflateFlush, Status};

/// What a decoder produced: the bytes, and whether the input was whole.
pub(crate) type Decoded = (Vec<u8>, bool);

/// An output bound for a decoder.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cap {
    /// Most bytes to produce.
    pub(crate) max: usize,
    /// What to do when the data holds more: `false` is an error, `true`
    /// stops at `max` and returns what fits. Clipping is for callers that
    /// know exactly how much they need (an image's samples) and must not
    /// fail over trailing bytes.
    pub(crate) clip: bool,
}

impl Cap {
    pub(crate) const fn strict(max: usize) -> Self {
        Self { max, clip: false }
    }

    pub(crate) const fn clip(max: usize) -> Self {
        Self { max, clip: true }
    }

    /// `out` grew past the bound: clip it, or fail.
    fn exceeded(self, mut out: Vec<u8>) -> Result<Decoded> {
        if self.clip {
            out.truncate(self.max);
            Ok((out, true))
        } else {
            Err(over(self.max))
        }
    }
}

fn over(max: usize) -> Error {
    Error::Limit { what: "decoded stream size", limit: max as u64 }
}

fn bad(filter: &str, message: impl Into<String>) -> Error {
    Error::Filter { filter: filter.into(), message: message.into() }
}

/// Canonical name of a filter, expanding the inline-image abbreviations.
pub(crate) fn canonical_name(name: &[u8]) -> &[u8] {
    match name {
        b"Fl" => b"FlateDecode",
        b"LZW" => b"LZWDecode",
        b"A85" => b"ASCII85Decode",
        b"AHx" => b"ASCIIHexDecode",
        b"RL" => b"RunLengthDecode",
        b"CCF" => b"CCITTFaxDecode",
        b"DCT" => b"DCTDecode",
        other => other,
    }
}

/// Whether `name` is an image codec, which [`decode`] does not handle.
pub(crate) fn is_image_filter(name: &[u8]) -> bool {
    matches!(
        canonical_name(name),
        b"DCTDecode" | b"JPXDecode" | b"CCITTFaxDecode" | b"JBIG2Decode"
    )
}

/// Run one non-image filter. `parms` is the filter's `/DecodeParms` entry,
/// already resolved.
pub(crate) fn decode(name: &[u8], parms: Option<&Dictionary>, data: &[u8], cap: Cap) -> Result<Decoded> {
    // A predictor's input is larger than its output (PNG rows carry a tag
    // byte each), so the decoder in front of one gets room for that.
    let predictor = match canonical_name(name) {
        b"FlateDecode" | b"LZWDecode" => parms.and_then(Predictor::from_parms).transpose()?,
        _ => None,
    };
    let inner = match &predictor {
        Some(p) => Cap { max: p.encoded_len(cap.max), clip: cap.clip },
        None => cap,
    };
    let (out, complete) = match canonical_name(name) {
        b"FlateDecode" => flate_decode(data, inner)?,
        b"LZWDecode" => {
            let early = parms.and_then(|p| p.get_i64(b"EarlyChange")).unwrap_or(1) != 0;
            lzw_decode(data, early, inner)?
        }
        b"ASCII85Decode" => ascii85_decode(data, inner)?,
        b"ASCIIHexDecode" => asciihex_decode(data, inner)?,
        b"RunLengthDecode" => runlength_decode(data, inner)?,
        // Decryption happens when the object is loaded; by now the bytes are
        // plain.
        b"Crypt" => (data.to_vec(), true),
        other => return Err(Error::UnsupportedFilter(String::from_utf8_lossy(other).into_owned())),
    };
    match predictor {
        Some(p) => {
            let out = p.undo(&out);
            if out.len() > cap.max {
                return cap.exceeded(out);
            }
            Ok((out, complete))
        }
        None => Ok((out, complete)),
    }
}

// ---------------------------------------------------------------- Flate

/// Inflate zlib (or bare deflate) data.
///
/// The zlib header is checked by hand and the body inflated as raw deflate,
/// so a missing or wrong Adler-32 trailer, which many writers produce and
/// every reader accepts, is not an error.
pub(crate) fn flate_decode(data: &[u8], cap: Cap) -> Result<Decoded> {
    let max = cap.max;
    let zlib_header = data.len() >= 2
        && data[0] & 0x0F == 8
        && (u16::from(data[0]) << 8 | u16::from(data[1])) % 31 == 0
        && data[1] & 0x20 == 0;
    let body = if zlib_header { &data[2..] } else { data };
    // Raw deflate with a 32 KiB window, as flate2's `Decompress::new(false)`.
    let mut inflater = Inflate::new(false, 15);
    // Size the output from the input instead of doubling from nothing: a
    // clipped decode knows exactly what it needs (an image's samples), but
    // never more than deflate's ~1032:1 ceiling can produce from this input,
    // so a short stream that claims a huge image allocates for what it holds;
    // an open-ended decode starts at a typical ratio.
    let initial = if cap.clip {
        max.min(body.len().saturating_mul(1032).saturating_add(64))
    } else {
        body.len().saturating_mul(4).max(4096).min(max.saturating_add(1))
    };
    let mut out: Vec<u8> = Vec::with_capacity(initial);
    loop {
        if out.len() > max {
            return cap.exceeded(out);
        }
        if cap.clip && out.len() == max {
            // Everything the caller asked for is here.
            return Ok((out, true));
        }
        if out.capacity() == out.len() {
            // Grow geometrically, but never reserve more than one byte past
            // the cap: the allocation is bounded by what the caller allowed.
            let want = out.len().max(4096).min((max - out.len()).saturating_add(1));
            out.reserve(want);
        }
        // `total_in` cannot exceed `body.len()`, which is a `usize`.
        let consumed = usize::try_from(inflater.total_in()).unwrap_or(usize::MAX).min(body.len());
        let before = (inflater.total_in(), out.len());
        match inflater.decompress_vec(&body[consumed..], &mut out, InflateFlush::NoFlush) {
            Ok(Status::StreamEnd) => {
                if out.len() > max {
                    return cap.exceeded(out);
                }
                return Ok((out, true));
            }
            Ok(Status::Ok | Status::BufError) => {
                if (inflater.total_in(), out.len()) == before && out.capacity() > out.len() {
                    // No progress with room to write: the input ended early.
                    return incomplete("FlateDecode", out, "data ends before the stream does");
                }
            }
            Err(e) => {
                // zlib's own message ("invalid block type", ...), worded as
                // flate2 worded it, so error text did not change with the
                // switch to rusty_zlib.
                let detail = match e {
                    rusty_zlib::InflateError::NeedDict { .. } => Some("requires a dictionary"),
                    _ => inflater.error_message(),
                };
                let message = match detail {
                    Some(d) => format!("deflate decompression error: {d}"),
                    None => String::from("deflate decompression error"),
                };
                return incomplete("FlateDecode", out, message);
            }
        }
    }
}

/// A decoder stopped early. With some output it is an incomplete result;
/// with none it is an error.
fn incomplete(filter: &str, out: Vec<u8>, message: impl Into<String>) -> Result<Decoded> {
    if out.is_empty() {
        Err(bad(filter, message))
    } else {
        Ok((out, false))
    }
}

/// Compress `plain` as a zlib stream.
#[must_use]
pub fn flate_encode(plain: &[u8]) -> Vec<u8> {
    // Level 6 with a zlib header and a 32 KiB window: flate2's
    // `ZlibEncoder` at `Compression::default()`, byte for byte (the parity
    // suite's `flate_encode` test holds that).
    let mut enc = Deflate::new(6, true, 15);
    // And the same calls as flate2's writer: all remaining input under
    // `NoFlush`, then `Finish` with none, each into a 32 KiB buffer emptied
    // between calls. The encoder's block boundaries depend on both the flush
    // sequence and the output space per call: a single `Finish` into one big
    // buffer gave different bytes for a 2 MB stream.
    const STEP: usize = 32 * 1024;
    let mut out = Vec::with_capacity(plain.len() / 2 + 64);
    let mut step: Vec<u8> = Vec::with_capacity(STEP);
    loop {
        step.clear();
        let consumed = usize::try_from(enc.total_in()).unwrap_or(usize::MAX).min(plain.len());
        let (input, flush) = if consumed < plain.len() {
            (&plain[consumed..], DeflateFlush::NoFlush)
        } else {
            (&plain[..0], DeflateFlush::Finish)
        };
        let result = enc.compress_vec(input, &mut step, flush);
        out.extend_from_slice(&step);
        match result {
            Ok(Status::StreamEnd) => return out,
            Ok(Status::Ok | Status::BufError) => {}
            // Compressing into a `Vec` does not fail. If it ever did, stored
            // blocks are still a valid zlib stream of the same data.
            Err(_) => return flate_stored(plain),
        }
    }
}

fn flate_stored(plain: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = plain.chunks(0xFFFF).peekable();
    if chunks.peek().is_none() {
        out.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(c) = chunks.next() {
        // A chunk is at most 0xFFFF bytes.
        let len = u16::try_from(c.len()).unwrap_or(u16::MAX);
        out.push(u8::from(chunks.peek().is_none()));
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in plain {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&(b << 16 | a).to_be_bytes());
    out
}

// ---------------------------------------------------------------- LZW

/// PDF LZW: variable 9 to 12 bit codes, most significant bit first, clear
/// code 256, end-of-data 257.
pub(crate) fn lzw_decode(data: &[u8], early_change: bool, cap: Cap) -> Result<Decoded> {
    let max = cap.max;
    const CLEAR: u16 = 256;
    const EOD: u16 = 257;
    // Entry i (for i >= 258) is entry `prefix[i]` followed by `suffix[i]`.
    let mut prefix: Vec<u16> = Vec::with_capacity(4096);
    let mut suffix: Vec<u8> = Vec::with_capacity(4096);
    let mut length: Vec<u16> = Vec::with_capacity(4096);
    let reset = |prefix: &mut Vec<u16>, suffix: &mut Vec<u8>, length: &mut Vec<u16>| {
        prefix.clear();
        suffix.clear();
        length.clear();
        for i in 0..258u16 {
            prefix.push(0);
            // Truncation intended: entries past 255 are the two control codes.
            suffix.push((i & 0xFF) as u8);
            length.push(1);
        }
    };
    reset(&mut prefix, &mut suffix, &mut length);

    let mut out: Vec<u8> = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut width = 9u32;
    let mut previous: Option<u16> = None;
    let mut input = data.iter();
    let early = u16::from(early_change);
    loop {
        while bits < width {
            let Some(b) = input.next() else {
                // No end-of-data code: writers do omit it.
                return Ok((out, true));
            };
            acc = acc << 8 | u32::from(*b);
            bits += 8;
        }
        // `width` is at most 12, so the masked value fits.
        let code = ((acc >> (bits - width)) & ((1 << width) - 1)) as u16;
        bits -= width;
        if code == EOD {
            return Ok((out, true));
        }
        if code == CLEAR {
            reset(&mut prefix, &mut suffix, &mut length);
            width = 9;
            previous = None;
            continue;
        }
        let next = prefix.len();
        let (entry, first_override) = if usize::from(code) < next {
            (code, None)
        } else if usize::from(code) == next {
            // The code being defined right now: previous + its own first byte.
            match previous {
                Some(p) => (p, Some(())),
                None => return incomplete("LZWDecode", out, "code before any data"),
            }
        } else {
            return incomplete("LZWDecode", out, "code beyond the table");
        };
        // Emit `entry` by walking its prefix chain backwards.
        let len = usize::from(length[usize::from(entry)]);
        let extra = usize::from(first_override.is_some());
        // One entry is at most 4096 bytes: when clipping, write it and cut.
        let overflow = out.len() + len + extra > max;
        if overflow && !cap.clip {
            return Err(over(max));
        }
        let base = out.len();
        out.resize(base + len, 0);
        let mut at = entry;
        for slot in out[base..].iter_mut().rev() {
            *slot = suffix[usize::from(at)];
            at = prefix[usize::from(at)];
        }
        let first = out[base];
        if first_override.is_some() {
            out.push(first);
        }
        if overflow {
            return cap.exceeded(out);
        }
        if let Some(p) = previous {
            if next < 4096 {
                prefix.push(p);
                suffix.push(first);
                length.push(length[usize::from(p)].saturating_add(1));
            }
        }
        previous = Some(code.min(4095));
        // The table has `prefix.len()` entries; the width grows one code
        // early by default (`EarlyChange 1`).
        let size = u16::try_from(prefix.len()).unwrap_or(4096) + early;
        width = match size {
            0..=511 => 9,
            512..=1023 => 10,
            1024..=2047 => 11,
            _ => 12,
        };
    }
}

// ---------------------------------------------------------------- ASCII

pub(crate) fn asciihex_decode(data: &[u8], cap: Cap) -> Result<Decoded> {
    let max = cap.max;
    let mut out = Vec::new();
    let mut high: Option<u8> = None;
    let mut complete = false;
    for &b in data {
        let v = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            b'>' => {
                complete = true;
                break;
            }
            _ => continue,
        };
        match high.take() {
            Some(h) => {
                out.push(h << 4 | v);
                if out.len() > max {
                    return cap.exceeded(out);
                }
            }
            None => high = Some(v),
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
        if out.len() > max {
            return cap.exceeded(out);
        }
    }
    // A missing `>` terminator is routine and loses nothing.
    let _ = complete;
    Ok((out, true))
}

pub(crate) fn ascii85_decode(data: &[u8], cap: Cap) -> Result<Decoded> {
    let max = cap.max;
    let mut data = data;
    // An optional `<~` opener (not part of PDF, but present in the wild).
    while let Some((first, rest)) = data.split_first() {
        if crate::parser::is_whitespace(*first) {
            data = rest;
        } else {
            break;
        }
    }
    if data.starts_with(b"<~") {
        data = &data[2..];
    }
    let mut out = Vec::new();
    let mut group = [0u8; 5];
    let mut n = 0usize;
    let flush = |group: &[u8; 5], n: usize, out: &mut Vec<u8>| -> Result<bool> {
        // A partial group of n characters carries n - 1 bytes; pad with `u`.
        let mut v: u64 = 0;
        for (i, slot) in group.iter().enumerate() {
            let digit = if i < n { *slot } else { 84 };
            v = v * 85 + u64::from(digit);
        }
        if v > u64::from(u32::MAX) {
            return Ok(false);
        }
        // Checked just above.
        let bytes = u32::try_from(v).unwrap_or(u32::MAX).to_be_bytes();
        out.extend_from_slice(&bytes[..n - 1]);
        Ok(true)
    };
    for &b in data {
        match b {
            b'~' => break,
            b'z' if n == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group[n] = b - b'!';
                n += 1;
                if n == 5 {
                    if !flush(&group, 5, &mut out)? {
                        return incomplete("ASCII85Decode", out, "group out of range");
                    }
                    n = 0;
                }
            }
            b if crate::parser::is_whitespace(b) => continue,
            _ => return incomplete("ASCII85Decode", out, "character outside the alphabet"),
        }
        // At most four bytes were just added.
        if out.len() > max {
            return cap.exceeded(out);
        }
    }
    if n >= 2 && !flush(&group, n, &mut out)? {
        return incomplete("ASCII85Decode", out, "group out of range");
    }
    if out.len() > max {
        return cap.exceeded(out);
    }
    Ok((out, true))
}

// ---------------------------------------------------------------- RunLength

pub(crate) fn runlength_decode(data: &[u8], cap: Cap) -> Result<Decoded> {
    let max = cap.max;
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&n) = data.get(i) {
        i += 1;
        match n {
            128 => return Ok((out, true)),
            0..=127 => {
                let len = usize::from(n) + 1;
                let Some(run) = data.get(i..i + len) else {
                    // The run is cut short by the end of the data.
                    out.extend_from_slice(&data[i.min(data.len())..]);
                    if out.len() > max {
                        return cap.exceeded(out);
                    }
                    return Ok((out, false));
                };
                out.extend_from_slice(run);
                i += len;
            }
            129..=255 => {
                let Some(&b) = data.get(i) else { return Ok((out, false)) };
                i += 1;
                out.resize(out.len() + 257 - usize::from(n), b);
            }
        }
        // A run adds at most 128 bytes.
        if out.len() > max {
            return cap.exceeded(out);
        }
    }
    // No end-of-data marker: writers omit it.
    Ok((out, true))
}

// ---------------------------------------------------------------- predictors

/// A `/Predictor` and its row geometry, checked.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Predictor {
    png: bool,
    row_bytes: usize,
    bytes_per_pixel: usize,
    colors: usize,
    bits: usize,
}

impl Predictor {
    /// The predictor `parms` describes: `None` when there is none, an error
    /// when its parameters are out of range.
    pub(crate) fn from_parms(parms: &Dictionary) -> Option<Result<Self>> {
        let predictor = parms.get_i64(b"Predictor").unwrap_or(1);
        if predictor <= 1 {
            return None;
        }
        Some(Self::new(
            predictor,
            parms.get_i64(b"Colors").unwrap_or(1),
            parms.get_i64(b"BitsPerComponent").unwrap_or(8),
            parms.get_i64(b"Columns").unwrap_or(1),
        ))
    }

    pub(crate) fn new(predictor: i64, colors: i64, bpc: i64, columns: i64) -> Result<Self> {
        let bad_parms = || bad("Predictor", "parameters out of range");
        let colors = usize::try_from(colors).ok().filter(|c| (1..=64).contains(c)).ok_or_else(bad_parms)?;
        let bits = usize::try_from(bpc)
            .ok()
            .filter(|b| matches!(b, 1 | 2 | 4 | 8 | 16))
            .ok_or_else(bad_parms)?;
        let columns = usize::try_from(columns).ok().filter(|c| *c >= 1).ok_or_else(bad_parms)?;
        let bits_per_row = colors
            .checked_mul(bits)
            .and_then(|v| v.checked_mul(columns))
            .ok_or_else(bad_parms)?;
        let png = match predictor {
            2 => false,
            10..=15 => true,
            other => return Err(bad("Predictor", format!("unknown predictor {other}"))),
        };
        Ok(Self {
            png,
            row_bytes: bits_per_row.div_ceil(8),
            bytes_per_pixel: (colors * bits).div_ceil(8),
            colors,
            bits,
        })
    }

    /// How many predicted bytes it takes to produce `out_len` bytes.
    fn encoded_len(&self, out_len: usize) -> usize {
        if self.png {
            // One tag byte per row, counting a final partial row.
            out_len.saturating_add(out_len / self.row_bytes).saturating_add(1)
        } else {
            out_len
        }
    }

    /// Undo the prediction. The output is never larger than the input.
    pub(crate) fn undo(&self, data: &[u8]) -> Vec<u8> {
        if self.png {
            png_unpredict(data, self.row_bytes, self.bytes_per_pixel)
        } else {
            tiff_unpredict(data, self.row_bytes, self.colors, self.bits)
        }
    }
}

#[cfg(test)]
fn unpredict(data: &[u8], predictor: i64, colors: i64, bpc: i64, columns: i64) -> Result<Vec<u8>> {
    Predictor::new(predictor, colors, bpc, columns).map(|p| p.undo(data))
}

fn png_unpredict(data: &[u8], row_bytes: usize, bpp: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(data.len());
    // The row above the first is all zeros (PNG section 9.2); one zero row
    // lets every filter run the same loop instead of testing for it per byte.
    let zeros = vec![0u8; row_bytes];
    let mut prev_start: Option<usize> = None;
    for chunk in data.chunks(row_bytes + 1) {
        let Some((&tag, row)) = chunk.split_first() else { break };
        let start = out.len();
        out.extend_from_slice(row);
        let n = row.len();
        let (head, cur) = out.split_at_mut(start);
        let prev = match prev_start {
            Some(p) => &head[p..p + n],
            None => &zeros[..n],
        };
        // The filter is decided once per row, not once per byte.
        match tag {
            1 => {
                for i in bpp.min(n)..n {
                    cur[i] = cur[i].wrapping_add(cur[i - bpp]);
                }
            }
            2 => {
                for (c, u) in cur.iter_mut().zip(prev) {
                    *c = c.wrapping_add(*u);
                }
            }
            3 => {
                for i in 0..n {
                    let left = if i >= bpp { u16::from(cur[i - bpp]) } else { 0 };
                    // The sum of two bytes halved fits a byte.
                    cur[i] = cur[i].wrapping_add(((left + u16::from(prev[i])) / 2) as u8);
                }
            }
            4 => {
                for i in 0..bpp.min(n) {
                    // Paeth with no left neighbour picks the byte above.
                    cur[i] = cur[i].wrapping_add(prev[i]);
                }
                for i in bpp.min(n)..n {
                    cur[i] = cur[i].wrapping_add(paeth(cur[i - bpp], prev[i], prev[i - bpp]));
                }
            }
            // 0 is None; an unknown filter type predicts nothing, as before.
            _ => {}
        }
        prev_start = Some(start);
    }
    out
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn tiff_unpredict(data: &[u8], row_bytes: usize, colors: usize, bpc: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for row in out.chunks_mut(row_bytes) {
        match bpc {
            8 => {
                for i in colors..row.len() {
                    row[i] = row[i].wrapping_add(row[i - colors]);
                }
            }
            16 => {
                let step = colors * 2;
                let mut i = step;
                while i + 1 < row.len() {
                    let cur = u16::from_be_bytes([row[i], row[i + 1]]);
                    let left = u16::from_be_bytes([row[i - step], row[i - step + 1]]);
                    let v = cur.wrapping_add(left).to_be_bytes();
                    row[i] = v[0];
                    row[i + 1] = v[1];
                    i += 2;
                }
            }
            _ => {
                // 1, 2 or 4 bits per component: samples packed MSB first.
                let samples = row.len() * 8 / bpc;
                let mask = (1u8 << bpc) - 1;
                let get = |row: &[u8], s: usize| {
                    let bit = s * bpc;
                    (row[bit / 8] >> (8 - bpc - bit % 8)) & mask
                };
                for s in colors..samples {
                    let v = (get(row, s) + get(row, s - colors)) & mask;
                    let bit = s * bpc;
                    let shift = 8 - bpc - bit % 8;
                    row[bit / 8] = row[bit / 8] & !(mask << shift) | v << shift;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flate_round_trip_and_cap() {
        let plain: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let z = flate_encode(&plain);
        assert_eq!(flate_decode(&z, Cap::strict(1 << 20)).unwrap(), (plain.clone(), true));
        assert!(matches!(flate_decode(&z, Cap::strict(1000)), Err(Error::Limit { .. })));
        assert_eq!(flate_decode(&z, Cap::strict(plain.len())).unwrap().0.len(), plain.len());
        // Stored fallback is a valid stream too.
        assert_eq!(flate_decode(&flate_stored(&plain), Cap::strict(1 << 20)).unwrap().0, plain);
        assert_eq!(flate_decode(&flate_stored(b""), Cap::strict(10)).unwrap().0, b"");
    }

    #[test]
    fn flate_tolerates_a_bad_checksum_and_reports_truncation() {
        let plain = vec![7u8; 10_000];
        let mut z = flate_encode(&plain);
        let n = z.len();
        z[n - 1] ^= 0xFF;
        assert_eq!(flate_decode(&z, Cap::strict(1 << 20)).unwrap(), (plain.clone(), true));
        z.truncate(n - 4);
        assert_eq!(flate_decode(&z, Cap::strict(1 << 20)).unwrap(), (plain, true));
        let noisy: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let z = flate_encode(&noisy);
        let (got, complete) = flate_decode(&z[..z.len() / 2], Cap::strict(1 << 20)).unwrap();
        assert!(!complete);
        assert!(!got.is_empty() && noisy.starts_with(&got));
        assert!(flate_decode(b"\x78\x9c\xff\xff\xff", Cap::strict(100)).is_err());
    }

    #[test]
    fn a_flate_bomb_stops_at_the_cap() {
        // 64 MiB of zeros compresses to about 64 KiB.
        let z = flate_encode(&vec![0u8; 64 << 20]);
        assert!(z.len() < 1 << 17);
        assert!(matches!(flate_decode(&z, Cap::strict(1 << 20)), Err(Error::Limit { .. })));
    }

    #[test]
    fn lzw() {
        // The example from ISO 32000-1, 7.4.4.2.
        let encoded = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        let (out, complete) = lzw_decode(&encoded, true, Cap::strict(100)).unwrap();
        assert_eq!(out, [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]);
        assert!(complete);
        assert!(matches!(lzw_decode(&encoded, true, Cap::strict(5)), Err(Error::Limit { .. })));
    }

    #[test]
    fn ascii_filters() {
        assert_eq!(asciihex_decode(b"48 65 6C 6c 6F>", Cap::strict(99)).unwrap().0, b"Hello");
        assert_eq!(asciihex_decode(b"7>", Cap::strict(99)).unwrap().0, [0x70]);
        assert_eq!(ascii85_decode(b"87cURD]i,\"Ebo80~>", Cap::strict(99)).unwrap().0, b"Hello World!");
        assert_eq!(ascii85_decode(b"<~z~>", Cap::strict(99)).unwrap().0, [0; 4]);
        assert_eq!(ascii85_decode(b"87cUR D]i,\"\nEbo7~>", Cap::strict(99)).unwrap().0, b"Hello World");
        assert!(matches!(ascii85_decode(b"zzzz", Cap::strict(8)), Err(Error::Limit { .. })));
    }

    #[test]
    fn clipping_stops_at_the_bound_without_failing() {
        let plain: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let z = flate_encode(&plain);
        assert_eq!(flate_decode(&z, Cap::clip(100)).unwrap(), (plain[..100].to_vec(), true));
        assert_eq!(runlength_decode(&[129, 7], Cap::clip(100)).unwrap().0, vec![7; 100]);
        assert_eq!(ascii85_decode(b"zzzz", Cap::clip(6)).unwrap().0, vec![0; 6]);
        assert_eq!(asciihex_decode(b"01020304", Cap::clip(2)).unwrap().0, [1, 2]);
        let encoded = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(lzw_decode(&encoded, true, Cap::clip(7)).unwrap().0, [45, 45, 45, 45, 45, 65, 45]);
        // Through a PNG predictor: 3 rows of 3 bytes, clipped to 4 bytes out.
        let rows = [0u8, 1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9];
        let mut parms = Dictionary::new();
        parms.set("Predictor", 12);
        parms.set("Columns", 3);
        let z = flate_encode(&rows);
        assert_eq!(decode(b"FlateDecode", Some(&parms), &z, Cap::clip(4)).unwrap().0, [1, 2, 3, 4]);
        assert_eq!(decode(b"Fl", Some(&parms), &z, Cap::strict(9)).unwrap().0, [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert!(matches!(decode(b"Fl", Some(&parms), &z, Cap::strict(8)), Err(Error::Limit { .. })));
    }

    #[test]
    fn runlength() {
        let enc = [2, b'a', b'b', b'c', 254, b'x', 128, 9, 9];
        assert_eq!(runlength_decode(&enc, Cap::strict(99)).unwrap(), (b"abcxxx".to_vec(), true));
        assert!(matches!(runlength_decode(&[129, 0], Cap::strict(100)), Err(Error::Limit { .. })));
    }

    #[test]
    fn png_predictors() {
        // Two rows of three bytes: Sub then Up.
        let data = [1, 10, 5, 5, 2, 1, 1, 1];
        assert_eq!(unpredict(&data, 12, 1, 8, 3).unwrap(), [10, 15, 20, 11, 16, 21]);
        // Paeth and Average on a second row.
        let data = [0, 10, 20, 30, 4, 1, 1, 1, 3, 2, 2, 2];
        assert_eq!(
            unpredict(&data, 15, 1, 8, 3).unwrap(),
            [10, 20, 30, 11, 21, 31, 7, 16, 25]
        );
        assert!(unpredict(&data, 15, 0, 8, 3).is_err());
        assert!(unpredict(&data, 15, 1, 8, i64::MAX).is_err());
    }

    /// The original per-byte unfilter, kept as the oracle for the per-row one.
    fn png_unpredict_oracle(data: &[u8], row_bytes: usize, bpp: usize) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(data.len());
        let mut prev_start: Option<usize> = None;
        for chunk in data.chunks(row_bytes + 1) {
            let Some((&tag, row)) = chunk.split_first() else { break };
            let start = out.len();
            out.extend_from_slice(row);
            for i in 0..row.len() {
                let left = if i >= bpp { out[start + i - bpp] } else { 0 };
                let up = prev_start.map_or(0, |p| out[p + i]);
                let up_left = match prev_start {
                    Some(p) if i >= bpp => out[p + i - bpp],
                    _ => 0,
                };
                let predicted = match tag {
                    1 => left,
                    2 => up,
                    3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                    4 => paeth(left, up, up_left),
                    _ => 0,
                };
                out[start + i] = out[start + i].wrapping_add(predicted);
            }
            prev_start = Some(start);
        }
        out
    }

    #[test]
    fn png_unpredict_matches_the_per_byte_oracle() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for &(row_bytes, bpp) in &[(1usize, 1usize), (3, 1), (3, 3), (7, 2), (12, 3), (16, 4), (17, 4), (64, 8)] {
            for rows in [1usize, 2, 5] {
                let mut data = Vec::new();
                for _ in 0..rows {
                    data.push((next() % 6) as u8); // tags 0..=5, 5 being unknown
                    data.extend((0..row_bytes).map(|_| next() as u8));
                }
                for cut in [data.len(), data.len().saturating_sub(1), data.len().saturating_sub(row_bytes / 2 + 1)] {
                    let input = &data[..cut];
                    assert_eq!(png_unpredict(input, row_bytes, bpp), png_unpredict_oracle(input, row_bytes, bpp), "{row_bytes}/{bpp}/{rows}/{cut}");
                }
            }
        }
    }

    #[test]
    fn tiff_predictor() {
        assert_eq!(unpredict(&[1, 1, 1, 5, 1, 1], 2, 1, 8, 3).unwrap(), [1, 2, 3, 5, 6, 7]);
        // 1 bit per component: each bit is XORed with the one before.
        assert_eq!(unpredict(&[0b1000_0000], 2, 1, 1, 8).unwrap(), [0b1111_1111]);
    }
}

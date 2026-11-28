//! Decode every CCITT image in a PDF three ways — ours (rusty_tiff::ccitt
//! through rusty_pdf_core), the `fax` crate, and `hayro-ccitt` — and report
//! where they disagree, row by row.
//!
//! ```text
//! cargo run --release -p rusty_pdf_parity --example ccitt_three_way -- file.pdf
//! ```

use rusty_pdf_core::{Document, ImageOptions, Object};

/// Changing elements (white first) to one byte per pixel, 0 black.
fn render(changes: &[u32], width: usize) -> Vec<u8> {
    let mut row = vec![255u8; width];
    let (mut x, mut black) = (0usize, false);
    for &c in changes {
        let c = (c as usize).min(width);
        if black {
            row[x..c].fill(0);
        }
        x = c;
        black = !black;
    }
    if black {
        row[x.min(width)..].fill(0);
    }
    row
}

/// Rows built pixel by pixel, as hayro-ccitt 0.3 delivers them.
struct Rows {
    rows: Vec<Vec<u8>>,
    current: Vec<u8>,
    width: usize,
}

impl hayro_ccitt::Decoder for Rows {
    fn push_pixel(&mut self, white: bool) {
        self.current.push(if white { 255 } else { 0 });
    }
    fn push_pixel_chunk(&mut self, white: bool, chunk_count: u32) {
        let n = chunk_count as usize * 8;
        self.current.extend(std::iter::repeat_n(if white { 255 } else { 0 }, n));
    }
    fn next_line(&mut self) {
        let mut row = std::mem::take(&mut self.current);
        row.resize(self.width, 255);
        self.rows.push(row);
    }
}

fn picture(rows: &[Vec<u8>]) -> Vec<String> {
    rows.iter().map(|r| r.iter().map(|p| if *p == 0 { '#' } else { '.' }).collect()).collect()
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: ccitt_three_way <file.pdf>");
    let bytes = std::fs::read(&path).expect("read");
    let doc = Document::load(&bytes).expect("load");
    for id in doc.object_ids().collect::<Vec<_>>() {
        let Ok(Object::Stream(s)) = doc.get_object(id) else { continue };
        if s.dict.get_name(b"Filter") != Some(b"CCITTFaxDecode") {
            continue;
        }
        let parms = s.dict.get(b"DecodeParms").and_then(|p| p.as_dict().ok()).cloned().unwrap_or_default();
        let int = |k: &[u8], d: i64| parms.get_i64(k).unwrap_or(d);
        let width = usize::try_from(s.dict.get_i64(b"Width").unwrap_or(0)).unwrap_or(0);
        let height = usize::try_from(s.dict.get_i64(b"Height").unwrap_or(0)).unwrap_or(0);
        let columns = int(b"Columns", 1728);
        let k = int(b"K", 0);
        let eob = parms.get_bool(b"EndOfBlock").unwrap_or(true);
        println!("== object {} {}: {width}x{height} K {k} Columns {columns} EndOfBlock {eob} BlackIs1 {:?}", id.0, id.1, parms.get_bool(b"BlackIs1"));

        let ours: Vec<Vec<u8>> = match doc.decode_image(s, &ImageOptions::default()) {
            Ok(img) => img.samples.chunks(width).map(<[u8]>::to_vec).collect(),
            Err(e) => {
                println!("ours: {e}");
                Vec::new()
            }
        };

        let mut fax_rows = Vec::new();
        if k < 0 {
            let w = u32::try_from(columns).unwrap_or(0);
            let h = u32::try_from(height).ok();
            let ok = fax::decoder::decode_g4(s.raw().iter().copied(), w, h, |t: &[u32]| {
                fax_rows.push(render(t, width));
            });
            println!("fax: {} rows, finished {}", fax_rows.len(), ok.is_some());
        }

        let settings = hayro_ccitt::DecodeSettings {
            columns: u32::try_from(columns).unwrap_or(0),
            rows: u32::try_from(height).unwrap_or(0),
            end_of_block: eob,
            end_of_line: parms.get_bool(b"EndOfLine").unwrap_or(false),
            rows_are_byte_aligned: parms.get_bool(b"EncodedByteAlign").unwrap_or(false),
            // Compared as decoded, before any BlackIs1 flip.
            invert_black: false,
            encoding: match k {
                k if k < 0 => hayro_ccitt::EncodingMode::Group4,
                0 => hayro_ccitt::EncodingMode::Group3_1D,
                k => hayro_ccitt::EncodingMode::Group3_2D { k: u32::try_from(k).unwrap_or(1) },
            },
        };
        let mut ctx = hayro_ccitt::DecoderContext::new(settings);
        let mut hayro = Rows { rows: Vec::new(), current: Vec::new(), width };
        let result = hayro_ccitt::decode(s.raw(), &mut hayro, &mut ctx);
        println!("hayro-ccitt: {} rows, {:?}", hayro.rows.len(), result.map(|_| ()));

        let (po, pf, ph) = (picture(&ours), picture(&fax_rows), picture(&hayro.rows));
        let mut disagreements = 0;
        for y in 0..height {
            let get = |p: &Vec<String>| p.get(y).cloned().unwrap_or_else(|| "(missing)".into());
            let (o, f, h) = (get(&po), get(&pf), get(&ph));
            let mark = match (o == h, f == h, o == f) {
                (true, true, _) => "   ",
                (true, false, _) => "F  ",
                (false, true, _) => "O  ",
                (false, false, true) => "H  ",
                _ => "OFH",
            };
            if mark.trim().is_empty() {
                continue;
            }
            disagreements += 1;
            println!("row {y:3} {mark}\n  ours  {o}\n  fax   {f}\n  hayro {h}");
        }
        println!("rows where the three disagree: {disagreements} (O = ours is the odd one out, F = fax, H = hayro)");
    }
}

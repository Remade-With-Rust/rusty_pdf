# Changelog

## 0.2.0 — 2026-11-27

Faster, with byte-identical output: every decode class hashes the same as 0.1.0 over the
pinned pdf.js corpus (989 files), and 986 of them open, as before.

### Breaking

- `Operation::operator` is an `Operator` instead of a `String`. It is a string for every
  practical purpose: `op.operator.as_str()`, `op.operator == "Tj"`, `match
  op.operator.as_str() { … }`, `Deref<Target = str>` and `{}` formatting all work. The 73
  standard operators are static strings, so parsing a content stream no longer allocates
  one per operator.
- Minimum Rust version 1.89 (RustCrypto `aes` 0.9 requires it).

### Faster

Measured over the pdf.js corpus: instruction counts with callgrind (exact), wall time with
paired ABBA runs against a null arm.

| work | instructions | wall time |
|---|---|---|
| 1-bit (CCITT / JBIG2) image samples | −82% | — |
| raw image samples | −38% | 1.29x |
| page content (`operations`) | −24% | 1.41x then 1.23x (two rounds) |
| text layer (`extract_text`) | −22% | 1.43x then 1.13x (two rounds) |
| loading a document | −7% | — |
| Flate streams | — | 1.06x (SIMD inflate) and 1.12x |

- **zlib-rs's AVX2 inflate now runs.** flate2 compiles zlib-rs's CPU detection only through
  its `runtime_detection` feature, which `default-features = false` had dropped; every
  Flate stream inflated on the scalar path. On by default as the `inflate-simd` feature.
- About half the heap allocations are gone (9.0 M → 4.2 M over the corpus): static
  operators, exact-size operand vectors, fonts and CMaps decoded once per document instead
  of once per page, borrowed filter parameters and encoded image data, Flate output sized
  up front, 8-bit image samples handed over without a copy, and more.
- Lexing: numbers in one pass with an exact fast path, operators recognised without a
  failed object parse, a byte-class table, literal strings copied in runs.
- Images: 1-bit samples expanded 8 per byte from a table; the PNG predictor decides its
  filter once per row.

### Fixed

- A JPEG 2000 image in an `/Indexed` space whose data carries its own palette: the samples
  are now palette indexes, as the PDF's palette requires, instead of the expanded colours.

## 0.1.0 — 2026-11-27

First release: the reader core.

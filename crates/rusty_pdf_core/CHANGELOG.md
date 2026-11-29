# Changelog

## 0.2.1 — 2026-11-28

A drop-in update from 0.2.0 with no API breaks: the house codecs at their final versions for this
round, Flate on rusty_zlib with no flate2, and a lenient image decode.

- `rusty_jpeg` 0.5.0: its SIMD IDCT and colour conversion are now bit-exact with its scalar
  path, so DCTDecode images decode to the same bytes on every CPU. On the pdf.js corpus only the
  DCT class's output moved (±1–3 on about 2% of samples); every other class hashes as before.
- `rusty_jpeg` 0.5.2.
  - It recovers more kinds of damage: bad Huffman codes, unknown markers, missing tables, bad scan
    parameters, out-of-range values.
  - It fixes an end-of-band run in a sequential scan skipping blocks.
  - It classes each repair as concealed (pixels filled in), damaged (decoded through bad data) or
    harmless. It tells a file missing only its end marker (harmless) from one cut short.
  - Valid files decode exactly as on 0.5.0.
- **Changed: `decode_image` refuses a JPEG whose pixels were partly filled in.** rusty_jpeg always
  recovered damaged JPEGs, and `decode_image` used to return them, with grey where the data ran
  out, as if they were whole. It now returns an error for those, as it does for damaged data in
  every other codec. Use `decode_image_lenient` to get the recovered image along with a list of
  what was filled.
  - JPEGs damaged in ways that don't fill in pixels decode exactly as before. That covers
    out-of-range values, a missing Huffman table replaced by the standard one, and a skipped
    unknown marker. `decode_image_lenient` lists them in `damaged`.
  - Harmless irregularities raise nothing: stray bytes between segments, invalid sequential scan
    parameters, a missing end-of-image marker.
  - No image in the pdf.js corpus changes.
- `rusty_tiff` 0.1.13 (CCITT fax). It adds a lenient decode, reports every cut-off image, and moves
  its Deflate to rusty_zlib. Output is unchanged over the corpus.
- `rusty_jpx` 0.1.2: a packet-header fix for code-blocks that signal more than 109 coding passes
  at once (layered streams). Output is unchanged over the pdf.js corpus.
- **New: `Document::decode_image_lenient`**, which conceals image damage instead of failing and
  says what it concealed. It returns a `LenientImage` holding the image and two lists:
  - `concealed`: one line per stand-in. `is_complete()` is true when this list is empty.
  - `damaged`: one line per kind of damage that was decoded through rather than filled in.
  - What it conceals:
    - encoded data that ends early;
    - JPEG data cut short or damaged, which rusty_jpeg fills or decodes out of step;
    - damaged or cut-off CCITT fax rows, which rusty_tiff repairs under the PDF filter's own
      `EndOfLine` / `EndOfBlock` / `DamagedRowsBeforeError` rules;
    - JPEG 2000 tiles, tile-parts, packets or code-blocks that are missing or unreadable
      (through `rusty_jpx`'s `allow_truncated`);
    - samples short of the image's size.
  - An image the strict decode accepts comes back identical, with nothing concealed.
  - Damage that leaves nothing to show, such as lost headers, is still an error.
  - This is additive: `decode_image` and `decode_image_with` behave exactly as before.
- **Flate runs on `rusty_zlib`, the house zlib, called directly.** `flate2` is no longer a
  dependency. Inflate and deflate go through `rusty_zlib` 0.1.4's safe streaming API, so every
  user of this crate gets it with nothing to configure.
  - Output is byte-identical over the corpus. That includes the text of Flate errors, which
    keeps flate2's wording.
  - Saved Flate streams are byte-identical to flate2's `ZlibEncoder` at its default level, and
    a parity test holds that.
  - Measured against zlib-rs: Flate streams take 11.2% fewer instructions and run about 2%
    faster (median 0.979, faster in 14 of 16 pairs). Raw image samples take 6.8% fewer
    instructions, with wall time unchanged.
  - The `inflate-simd` feature still exists, so builds that name it keep working, but it does
    nothing now. rusty_zlib's CPU detection needs no feature and no `std`.
  - To move the *other* flate2 users in your graph onto the same rusty_zlib (rusty_png,
    rusty_tiff's Deflate and so on), add the house patch to your workspace. Both lines are
    needed, or you link two copies:

    ```toml
    [patch.crates-io]
    zlib-rs = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "v0.1.4" }
    rusty_zlib = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "v0.1.4" }
    ```

    Check it with `cargo tree -e normal -i rusty_zlib`: there should be one rusty_zlib.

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

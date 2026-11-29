# Big Daddy PDF: one repository for the whole PDF stack

Written 2026-11-27. Source of the scope: [FFAI#59](https://github.com/Remade-With-Rust/FFAI/issues/59), which moves here.

**Where it stands (2026-11-27).** Phase 0 is mostly in place and phase 1 is working but not
gated. `rusty_pdf_core` reads classic and stream cross-references, object streams, incremental
updates and damaged files; decrypts RC4, AES-128 and AES-256 with user and owner passwords;
decodes all stream filters including the four image codecs; and offers pages, content, a text
layer, image decoding, editing, and incremental and full saves. On the pinned pdf.js corpus it
opens 986 of 989 files with no panics and no timeouts (README has the table).

`rusty_pdf_core` 0.2.1 is on crates.io and the repository is public.
- 0.2.0 was the performance release (see the crate's CHANGELOG): SIMD inflate actually
  reachable, half the allocations, and instruction counts down 22-82% per workload, output
  byte-identical.
- 0.2.1 is the house-codec round:
  - rusty_zlib called directly, with no flate2;
  - rusty_jpeg 0.5.2 bit-exact, rusty_jpx 0.1.2 and rusty_tiff 0.1.13;
  - `decode_image_lenient` for damaged images;
  - a strict JPEG decode that refuses filled-in pixels. The
measurement tools it was done with are `bench/` (oracle, allocation census, timed and
callgrind workloads), `scripts/abba.ps1` and `scripts/ir.sh`. FFAI's trial port of
`ffai-media/src/pdf.rs` passed its 12 tests; its diff of composited pages over the corpus found
one bug here (JPEG 2000 palette indexes, fixed before release) and eight differences where the
old lopdf path was wrong. Open phase 1 gate items: FFAI's port merged from crates.io, `qpdf
--check` on every save (qpdf is not installed on the development machine), a CPU-hour of
libFuzzer, and `deputy gate` (needs the vault passphrase).

## 1. What this is

One repository, `rusty_pdf`, that reads, edits, renders and writes PDF in pure Rust, so that no
house product depends on `lopdf`, `hayro`, `krilla`, `pdf-writer`, `subsetter` or `xmp-writer`.

Today those jobs are done by three unrelated upstream stacks with three object models:

| Job | Upstream today | Size (lines of Rust) | Who uses it |
|---|---|---|---|
| Read, edit, save | `lopdf` 0.44 / 0.45 (vendored and patched in Freehold PDF) | 22,000 | FFAI `ffai-media`; Freehold PDF as a fallback inspector only (it has its own `pdfcraft-cos`) |
| Parse for rendering | a **fork** of `hayro-syntax` | 18,300 | Freehold PDF; Design, Vector, Photo, Effect through `craft-pdf` |
| Interpret and rasterise | forks of `hayro-interpret`, `hayro`, `hayro-cmap`, `hayro-postscript`, through `vello_cpu`. About 690 patch markers in all | 37,800 | same |
| Write | the **Craft fork** of `krilla` 0.8.2 (17 patches, vendored in `storytold/craft-libs`) + `pdf-writer` + `subsetter` + `xmp-writer` (+ `hayro-write`, `krilla-svg`) | 48,000 | Docs, CAD, Deck, Fig, Design, Vector, and `craft-prepress`; via `craft-pdf` or directly |

That is about 126,000 lines, not counting the font library (`skrifa` / `read-fonts`, another
100,000) or the image decoders, which the house has already replaced.

**Why one repository.** The reader, the renderer and the writer share most of their hard parts:
the object model, the serialiser, the stream filters, the font programs, the colour spaces. Kept
apart, each stack re-implements them and they disagree (Freehold PDF already carries patches to
both vendored stacks to make them agree on page size and resources). In one workspace:

- one object model is parsed by the reader, mutated by the editor and emitted by the writer;
- the writer's output is checked by our own reader and renderer on every commit;
- a font is parsed once for drawing and for subsetting;
- a fix to a filter or to a hostile-input bound lands in every consumer at once.

**What "own the PDF market" means here.** Parity with the three upstream stacks is phases 1 to
3. Phase 4 is what none of them offers as one library: true redaction, signatures, forms,
linearisation, repair-and-rewrite, PDF/A conversion, positioned text extraction, and a wasm32
build of all of it. Section 10 lists it; it is not committed work until phases 1 to 3 have
shipped.

## 2. The name trap

**`rusty_pdf` on crates.io belongs to someone else** (`github.com/joshpauline/rusty_pdf`, 0.21.0,
"adding text and images to existing pdf files"). `rusty-pdf` is the same name to cargo. So:

- the **repository** is `Remade-With-Rust/rusty_pdf`;
- **no crate we publish is named `rusty_pdf`**. `cargo add rusty_pdf` installs a stranger's crate.
  This is a seventh entry for the name-collision table in the house playbook;
- the layer crates below are all free on crates.io as of 2026-11-27: `rusty_pdf_core`,
  `rusty_pdf_font`, `rusty_pdf_render`, `rusty_pdf_write`, `rusty_pdf_cli`;
- the facade crate needs a name. Open decision D1 (section 12).

## 3. Workspace layout

```
rusty_pdf/
├── Cargo.toml                 workspace; every dependency requirement lives here once
├── crates/
│   ├── rusty_pdf_core/        LIBRARY  objects, parser, xref, repair, security, filters,
│   │                                   page tree, content streams, editing, save, image decode
│   ├── rusty_pdf_font/        LIBRARY  font programs (TrueType, CFF, Type 1), CMaps, outlines,
│   │                                   subsetting. Used by render AND write
│   ├── rusty_pdf_render/      LIBRARY  content interpreter, Device trait, raster backend
│   ├── rusty_pdf_write/       LIBRARY  krilla-level document builder, PDF/A, PDF/X, tagged, XMP
│   ├── <facade>/              LIBRARY  Document::load / page(i).render / writer re-export
│   └── rusty_pdf_cli/         DELIVERABLE  the only crate that declares an allocator
├── parity/                    unpublished: differential harness against the upstream stacks
├── fuzz/                      cargo-fuzz targets (outside the workspace)
├── tests/fixtures/            small hand-made PDFs, committed
└── docs/plans/
```

Dependency direction, strictly downward:

```
            facade ── rusty_pdf_cli
           /   |   \
     render   write
        \     /  \
         font     \
            \      \
             rusty_pdf_core ── rusty_zlib, RustCrypto, rusty_jpeg / jpx / jbig2 / tiff
```

`rusty_pdf_core` never depends on a renderer, a font parser or a rasteriser. A consumer that
only reads objects (FFAI) compiles the core and nothing else.

### What each layer depends on

Every crate is `#![forbid(unsafe_code)]`. Versions are written by `cargo add`, not copied here.

| Need | Crate | Why this one |
|---|---|---|
| Flate | `rusty_zlib` (the house zlib-rs fork), called directly through its safe `Inflate::decompress_vec` / `Deflate::compress_vec`; no flate2 | Pure Rust, and every consumer gets it with nothing to configure. Switched 2026-11-28 (0.1.3): corpus byte-identical, error text included, and the encoder byte-identical to flate2's `ZlibEncoder` default (parity test). Flate takes 11.2% fewer instructions and runs ~2% faster than zlib-rs. The workspace also patches `zlib-rs` (and `rusty_zlib`, to keep one copy) to the same tag, so other flate2 users in the graph (rusty_tiff's Deflate, lopdf in the oracle) run the same inflate |
| LZW, ASCII85, ASCIIHex, RunLength, PNG and TIFF predictors | written here | each is under 150 lines and needs our output cap built in |
| DCTDecode | `rusty_jpeg` | house |
| JPXDecode | `rusty_jpx` (`decode_jpx`, `alpha()` is the SMaskInData mask) | house |
| JBIG2Decode | `rusty_jbig2` (`decode_jbig2(stream, globals)?.into_pdf_samples()`) | house |
| CCITTFaxDecode | `rusty_tiff::ccitt` (`Options` maps K, Columns, Rows, EncodedByteAlign, BlackIs1) | house |
| RC4, AES-CBC, MD5, SHA-2 | RustCrypto `rc4`, `aes`, `cbc`, `md-5`, `sha2` | the standard security handler fixes these algorithms; we implement a file format, not our own secrecy design |
| Rasterising | `rusty_raster` | house (tiny-skia's job) |
| ICC colour | `rusty_icc` | house (lcms2's job) |
| XMP parsing | `rusty_xml` | house |
| Font programs | written here, `skrifa` as the test oracle only | see 5.2 |
| Allocator | `rusty_alloc_default`, in `rusty_pdf_cli` and in bench and example roots only | house law: never in a library |

Not used: `nom`, `indexmap`, `rayon`, `image`, `kurbo`, `moxcms`, `vello_cpu`, `zune-jpeg`,
`weezl`, `encoding_rs`, `chrono`. The image crates are optional features of the core
(`dct`, `jpx`, `jbig2`, `ccitt`, all on by default), so a build that only walks objects carries
Flate and nothing else.

## 4. Public API

The shapes FFAI#59 asked for. Signatures are settled in code, not here.

Reader and editor (`rusty_pdf_core`, re-exported by the facade):

```rust
let mut doc = Document::load(&bytes)?;                     // or load_with(&bytes, &LoadOptions)
doc.page_count();
doc.trailer();  doc.catalog()?;
doc.get_object(id)?;  doc.resolve(&obj)?;                  // lopdf-like access, cycle-safe
let page = doc.page(0)?;
page.media_box();  page.rotate();  page.resources();       // inherited attributes resolved
for op in page.content()?.operations() { /* operator + operands */ }
let stream = doc.get_object(id)?.as_stream()?;
stream.decode(&doc, Limit::bytes(n))?;                     // every decode takes a cap
doc.decode_image(id, &ImageLimits { max_pixels })?;        // samples, colour space, mask
doc.add_object(obj);  doc.set_object(id, obj);  doc.delete_object(id);
doc.save(SaveMode::Incremental)?;  doc.save(SaveMode::Rewrite)?;   // -> Vec<u8>
```

Renderer (`rusty_pdf_render`):

```rust
let pixmap = doc.page(i)?.render(scale, &RenderOptions::default())?;   // RGBA8, premultiplied
page.render_region(rect, scale, &opts)?;                               // tiles for a viewer
page.interpret(&mut my_device, &opts)?;                                // Device trait: text and
                                                                       // geometry extraction
```

Writer (`rusty_pdf_write`). The shape is the one the apps call today, so `craft-pdf` and the
apps that drive krilla directly port call for call (section 5 lists the calls and how often
each is used):

```rust
let mut doc = Document::new_with(settings);                // version, PDF/A, PDF/X, output intent
let mut page = doc.start_page_with(PageSettings::new(size).with_trim_box(t).with_bleed_box(b));
let mut s = page.surface();
s.push_transform(&t);  s.push_clip_path(&path, &rule);  s.push_mask(mask);
s.push_opacity(a);  s.push_blend_mode(mode);  s.push_group(GroupOptions { isolated, knockout });
s.push_overprint(Overprint { fill, stroke, nonzero });
s.set_fill(Some(fill));  s.set_stroke(Some(stroke));  s.draw_path(&path);
s.draw_glyphs(origin, &glyphs, font, text, size, false);   // shaped runs in, from the app
s.draw_image(image, size);  s.draw_pdf_page(&other_pdf, size, page_index);
s.pop();  s.finish();  page.add_annotation(link);  page.finish();
doc.set_outline(outline);  doc.set_metadata(meta);  doc.set_tag_tree(tree);
let bytes: Vec<u8> = doc.finish()?;
```

`fill_path` and `stroke_path`, which FFAI#59 sketched, are kept as conveniences over
`set_fill` / `set_stroke` / `draw_path`.

## 5. What the consumers call today

Surveyed on 2026-11-27 from the Freehold worktrees under `F:\coding\artcraft` (read-only).
Counts are call sites outside tests.

### 5.1 Write side

The apps do not build against upstream krilla. Every one patches `krilla` to the Craft fork in
`storytold/craft-libs` (`vendor/krilla`, ledger in `README.craft.md`). **The replacement has to
cover the fork's 17 patches, not only upstream's API**:

| Patches | What they add |
|---|---|
| 02, 04 | CMYK blending groups (`GroupColorSpace::Cmyk`); knockout groups |
| 03 | overprint (`Surface::push_overprint`) |
| 05 | soft-mask backdrop and transfer function |
| 06, 07, 14 | DeviceN and Separation colours, images and shadings |
| 08, 09, 15 | print output intent, `Trapped`, CMYK profile, the PDF/X version key, XMP rendition class |
| 10 | mesh gradients |
| 12 | optional content groups (layers) |
| 01, 11, 13, 16, 17 | unwind safety, PNG decode cap, annotation bounds, modification date, colour precision |

Who uses what:

| Consumer | Uses |
|---|---|
| CAD | `craft-pdf` write; layers (optional content), page labels, links; one glyph at a time |
| Deck | `craft-pdf` write plus krilla directly; outlines; the only user of `draw_text` (a string, shaped inside krilla by `rustybuzz`) |
| Design | `craft-pdf` with page embedding (`hayro-write`), `craft-prepress`, `krilla-svg`; PDF/A-2b, PDF/X-4, PDF/X-1a through the flattener; tag tree; spot and DeviceN inks; overprint |
| Fig | krilla directly; tiling pattern fill; CMYK images |
| Vector | `craft-pdf` write; mesh gradients; embedded files; PDF/A-2b, PDF/X-3 and X-4; PDF 1.4 to 2.0 |
| Docs (wordcraft) | `craft-pdf` write; tag tree with language; pictures |
| `craft-prepress` | the PDF/X-1a transparency flattener writes through krilla: masks with backdrop and transfer, DeviceN, page embedding |
| Photo, Effect | read and raster only. They are phase 2 consumers, not phase 3 |

`craft-proof` is spelling and hyphenation. It has no PDF dependency and is not part of this.

The calls, by weight: `set_fill` 98, `set_stroke` 78, `push_transform` 60, `draw_path` 56,
`push_clip_path` 31, `start_page_with` 15, `draw_image` 16, `push_blend_mode` 14,
`stream_builder` 14 (masks and patterns), `push_opacity` 13, `start_tagged` 12, `push_mask` 11,
`draw_glyphs` 11, `push_overprint` 10, `XyzDestination` 9, link annotations 9, `push_isolated` 4,
`draw_pdf_page` 3, `draw_text` 3, `set_outline` 3, `set_tag_tree` 2, `push_group` 2,
`embed_file` 1, `draw_svg` 1, mesh gradient 1, tiling pattern 1. No sweep gradients anywhere.

Three facts that shape the writer:

- **Text arrives shaped.** Each run is a list of glyphs (glyph id, advances and offsets, a byte
  range into the source text) from `harfrust`, plus the raw font file and a face index, with
  optional variation coordinates. The writer subsets and embeds. Deck's three `draw_text` calls
  are the exception.
- **Images arrive both ways.** Encoded and passed through (`from_jpeg`, `from_jpeg_with_icc`,
  `from_png`, `from_gif`, `from_webp`), and decoded (`from_rgba8`, and a `CustomImage` trait
  with separate colour and alpha planes in RGB, grey, CMYK or DeviceN with an optional ICC
  profile).
- **The apps patch krilla's output bytes afterwards**: Design for optional-content registration,
  form fields, PDF/X-4 XMP dates and catalog entries; Vector for output intent, `Trapped` and
  CMYK blending. A writer that owns the object model makes each of these an API call. Removing
  that post-processing is part of the phase 3 gate.

Conformance actually requested: **PDF/A-2b** (Design, Vector) and **PDF/X-1a, X-3, X-4** through
the fork's keys and the prepress flattener. Nobody requests PDF/A-1b, PDF/A-3b or PDF/UA-1 today;
they stay in scope because FFAI#59 asks for them, after the levels in use.

### 5.2 Read and render side

Two findings change what FFAI#59 assumed.

**Freehold PDF barely uses lopdf.** It reads, edits, saves, encrypts, signs, redacts and merges
through its own `pdfcraft-cos` crate (lazy tolerant parsing, copy-on-write edits, incremental and
full saves, encryption R2 to R6). lopdf has two jobs left there: a read-only fallback inspector
in `pdfcraft-render` for files the lazy reader has to repair, and `xtask` tooling. The inspector
does speak lopdf's `Object` / `Dictionary` / `Stream` types, because the cos adapter converts
into them. So:

- **FFAI is the real lopdf consumer.** Photo also uses lopdf 0.38, in tests only.
- For Freehold PDF, phase 1 replaces a fallback inspector, which is small. The larger question
  is whether `rusty_pdf_core` should also replace `pdfcraft-cos`, which is upstream (storytold)
  code doing the same job. Decision D7. Either way `pdfcraft-cos` is a third oracle for the
  reader, and the stricter one: it is the code a shipping editor trusts.

**The hayro the apps use is a fork with about 690 patch markers** (`pdfcraft/vendor/README.md`
is the ledger; `craft-libs` carries a snapshot of it plus its own additions). The apps depend on
API upstream hayro does not have. The renderer has to provide all of it:

| Need | Today (patched hayro) | Used by |
|---|---|---|
| Render into a caller's buffer, premultiplied RGBA8 | `render_into`, `render_size` | Freehold PDF, `craft-pdf::raster` |
| Tiles | `RenderSettings { x_offset, y_offset, width, height }`, sides up to 4096 | Freehold PDF viewer |
| Scale, background, size caps (8192 a side, 64 MP) | `RenderSettings`, `Options` | all |
| Reading colours | `ColorReplacement` | Freehold PDF |
| Cancellation | `InterpreterSettings::cancelled: Arc<AtomicBool>` | Freehold PDF, Photo |
| Warnings | `warning_sink` (`ContentTruncated`, `ColorFallback`, `UnsupportedFont`, `ImageDecodeFailure`) | all |
| Layers | `ocg_overrides`, `hide_comments` | Freehold PDF, Design |
| Preview quality | `preview` | Freehold PDF |
| Font fallback | a resolver callback given PostScript name, CID collection, serif, bold, weight; returns font bytes and a face index | Freehold PDF (bundled Japanese, system CJK, then standard 14) |
| One parser shared by a pool of render threads | `Arc<Pdf>`, `Send + Sync` patches | Freehold PDF |
| Separation plates, CMYK output-intent simulation | `InterpreterSettings::plate` | Design prepress |
| Per-document decode limits | `Pdf::new_with_password_and_limits` | `craft-pdf` |

**The `Device` trait is a public API with five production implementations**, not a renderer
internal: Freehold PDF's text extractor, Design's bounds finder, Vector's editable import,
Photo's editable import, and a CID counter in Vector. They implement `draw_path`, `draw_glyph`,
`draw_image`, clip push and pop, transparency group push and pop, `set_soft_mask`,
`set_blend_mode`, and the patched hooks: marked content with MCID, `actual_text`, knockout,
isolated, overprint, isolated CMYK groups. From a glyph they read Unicode (a char or a string),
advance width, outline and bounding box, vertical flag, and the draw mode (including invisible
and clip). Search and redaction in Freehold PDF rest on that Unicode mapping.

Design and Vector also read at the syntax level through `craft-pdf`'s re-export of
`hayro_syntax`: objects, a typed content-stream iterator, page resources, the cross-reference
table. That is the core's API in our stack.

What the ledger says broke upstream, and so what our fixtures must cover from the start:
predictor rows wider than the data (a fuzzed `/Columns 4294967295` allocated 8 GiB), page lists
pre-allocated from a hostile `/Count` (48 GiB), object-stream and page-tree cycles, a trailer
that is a `/Type /XRef` dictionary, unbounded inline-image `EI` searches, JBIG2 and mesh-shading
work without budgets, dash arrays that explode into millions of segments, tiling cells and image
sizes without caps, stack overflows in nested PostScript dictionaries.

**Oracles that already exist** in Freehold PDF and are reused here: `qpdf --check`; poppler
`pdftoppm` with a pixel diff tolerant to a 3 by 3 neighbourhood; poppler `pdftotext` scored by
word F1 (target median 0.97); the pdf.js corpus, pinned and hashed, 983 files. The number to beat
on that corpus is the patched hayro's: 963 open and render, no crashes, 958 edit and save round
trips.

## 6. Phases

Each phase ends when a named consumer has moved onto it and the gate has passed. A phase is not
done because its code exists.

### Phase 0: repository and harness

- Workspace, licences (MIT and Apache-2.0, both files), `deny.toml` in the house shape,
  `portfolio-check.yml` calling the shared workflow, release-plz.
- `parity/`: a runner that takes a directory of PDFs and a tool list, and writes one row per
  file per tool. Tools missing from the machine are reported as skipped, never as passed.
- `fuzz/`: `parse_document`, `content_stream`, `filters`. Plus a deterministic mutation test
  inside `rusty_pdf_core` that runs under plain `cargo test` on every platform, because
  libFuzzer is unreliable on Windows and that is where this is being developed.
- A corpus fetch script with a SHA-256 manifest. Third-party PDFs are not committed.

Done: workspace, licences, `deny.toml`, `portfolio-check.yml`, the lopdf differential tests,
the corpus runner and probe in `parity/`, `scripts/fetch-corpus.sh` (same pin as Freehold PDF,
plus pdf.js's `test_manifest.json` for passwords), two fuzz targets and the mutation test.
Not yet: release-plz, the `filters` fuzz target, the qpdf and veraPDF columns in the runner.

Lessons the harness has already paid for, kept here so they are not relearned:

- **lopdf is not a clean oracle for encrypted files.** When it cannot decrypt, it can still
  return a document, sometimes reporting it as not encrypted, with undecrypted objects. A lopdf
  "open" on an encrypted file is not evidence of anything. An independent check of the password
  algorithm (a short Python script on the `cryptography` package) settled each disagreement.
- **pdf.js's test manifest carries passwords**, some non-ASCII. An R2 to R4 file wants the
  password in PDFDocEncoding, an R5 or R6 file wants it SASLprep-normalised; both are handled.
- **lopdf 0.47 writes cross-reference streams by default**, and its save options cannot turn
  that off. Classic-table fixtures have to set `reference_table.cross_reference_type`.

### Phase 1: reader core. Consumers: FFAI, then Freehold PDF's fallback inspector

| Step | Content |
|---|---|
| 1.1 Objects and lexer | null, bool, integer, real, string (literal and hex), name (`#xx`), array, dictionary, stream, reference. Tolerant lexing of what real files contain. `Limits` for nesting depth and object count |
| 1.2 Cross-reference | classic tables, xref streams, hybrid files (`/XRefStm`), `/Prev` chains with a cycle guard, object streams (`/ObjStm`, `/Extends`), lazy object loading |
| 1.3 Repair | no `startxref`, wrong offsets, truncated file, missing trailer: rebuild by scanning for `N G obj` and trailer dictionaries. The repaired document says it was repaired |
| 1.4 Filters | Flate, LZW (`EarlyChange`), ASCII85, ASCIIHex, RunLength, predictors 2 and 10 to 15, filter chains, `/DecodeParms` arrays. Every decoder takes an output cap and stops at it |
| 1.5 Security | standard handler revisions 2, 3, 4 (RC4 40 to 128, AES-128 `AESV2`), 5 and 6 (AES-256 `AESV3`, the 2.B hash). User and owner passwords, `/EncryptMetadata`, crypt filters, `/Identity`. Strings and streams decrypted on access |
| 1.6 Document model | catalog, page tree with inherited attributes and a cycle guard, resources, content streams (array of streams concatenated), operator tokeniser including inline images, encoder for writing operations back |
| 1.7 Edit and save | add, replace, delete objects. Incremental save (append body, new xref, `/Prev`) that leaves every existing byte untouched, so signatures survive. Full rewrite (renumber, drop unreachable objects, optional object streams and xref stream) |
| 1.8 Images | an image XObject to samples: dimensions checked against `max_pixels` before any allocation, decompression capped at what the declared size justifies, colour space component count resolved, stencil masks, `/Decode` |
| 1.9 Text, content order | `ToUnicode` CMaps, simple-font encodings with `/Differences` and the glyph list. lopdf-level: no positions. Positioned text is phase 2 |

**Gate.**
- FFAI's `ffai-media/src/pdf.rs` is ported by the FFAI session; its test suite passes and the
  OCR output diff against the lopdf build is empty or explained line by line.
- Object-tree parity with lopdf across the corpus: same object ids, same types, same decoded
  stream bytes. Every difference is classified as our bug, their bug, or a deliberate choice.
- Every file we save passes `qpdf --check`, both save modes.
- Fixtures: AES-256 with user and owner passwords, RC4-40, RC4-128, AES-128, a broken xref
  table, a truncated file, a hybrid xref file.
- Hostile fixtures stay bounded: reference cycle, 100,000-deep array nesting, a stream that
  declares 4 GB, a page tree that loops, a Flate bomb, an object stream that names itself.
- One CPU-hour on each fuzz target with no crash and no allocation past the limits.
- `rusty_pdf_core` builds for `wasm32-unknown-unknown`.
- `rusty_pdf_core` 0.1.0 is on crates.io.

### Phase 2: fonts and renderer. Consumers: Freehold PDF, then Design, Vector, Photo, Effect through `craft-pdf`

| Step | Content |
|---|---|
| 2.1 Font programs (`rusty_pdf_font`) | TrueType `glyf` with composites, CFF Type 2 charstrings with subroutines, CID-keyed CFF, Type 1 (`eexec`, charstrings, `seac`), `cmap` subtables, predefined CMaps for CJK, OpenType-wrapped CFF, the many ways embedded subsets are broken |
| 2.2 Standard 14 | metrics, and substitute outlines for unembedded fonts. Needs font data: decision D2 |
| 2.3 Interpreter | graphics state, the full operator set, form XObjects, marked content, Type 3 fonts. A public `Device` trait with the hooks section 5.2 lists, so the rasteriser and the five existing extractors and importers share one walk. Cancellation flag, warning sink, work budgets |
| 2.4 Colour | DeviceGray, RGB, CMYK, CalGray, CalRGB, Lab, ICCBased through `rusty_icc`, Indexed, Separation, DeviceN, functions of types 0, 2, 3 and 4 (the PostScript calculator) |
| 2.5 Raster backend | fills, strokes, dashes, clipping on `rusty_raster`. Images with interpolation, stencil and soft masks, colour-key masks. Renders into a caller's buffer, whole page or tile, with scale, offset, background and colour replacement |
| 2.5b Fonts at render time | a resolver callback for fonts the file does not embed (name, CID collection, serif, bold, weight), with the standard 14 as the last resort |
| 2.5c Threads | one `Document` shared by a pool of render threads, a cache per worker |
| 2.6 Shadings and patterns | shading types 1 to 7 (function, axial, radial, the four mesh kinds), tiling patterns |
| 2.7 Transparency | isolated and knockout groups, soft masks (alpha and luminosity), all 16 blend modes |
| 2.8 Prepress | optional content (layers) with per-group overrides, overprint simulation, separation plates, CMYK output-intent simulation |
| 2.9 Annotations | appearance streams drawn the way a viewer draws them |
| 2.10 Positioned text | characters with boxes, for search, selection and extraction |

**Gate.**
- The pdf.js corpus subset renders with no crash, and per-page PSNR against both hayro and
  pdf.js is recorded. A page counts as passing at PSNR of 35 dB or more against either one, or
  with a written reason. The table is published in the repository.
- Freehold PDF's `pdfcraft-render` regressions pass on our renderer, including the ones that
  exist because of its hayro patches. Every row of the patch ledger is either covered by a test
  here or listed as not applicable with the reason.
- Text extracted through the `Device` trait scores at least what the patched hayro scores
  against `pdftotext` (word F1, median 0.97 or better).
- On the pinned pdf.js corpus: at least 963 of 983 files open and render, no crashes.
- `craft-pdf` builds on the new reader and renderer, and the import paths of Design, Vector and
  Photo pass their tests.
- Render time and peak memory against hayro on the same corpus, measured to the bar in the
  `codec-measurement` skill. No speed claim is made without it.
- Fuzz targets added: `font_truetype`, `font_cff`, `font_type1`, `cmap`, `render_page`.

**Known gap going in.** `rusty_raster` composites in RGBA8. Overprint simulation and CMYK
transparency groups need an N-channel compositing surface (process plus spot planes). That is
built here in 2.8, or added to `rusty_raster` after agreeing it with the `remade_ffmpeg_rs`
session. It does not block 2.1 to 2.7.

### Phase 3: writer. Consumers: CAD, Deck, Design, Fig, Vector, Docs and `craft-prepress`

| Step | Content |
|---|---|
| 3.1 Serialiser | typed object and content-stream writers on the core's object model, the same code path `save` uses. Deterministic output: same input, same bytes |
| 3.2 Document, page, surface | the API in section 4 |
| 3.3 Fonts | TrueType and CFF subsetting, variable-font instancing, CID-keyed Type 0 with Identity-H, `ToUnicode` and ActualText from the glyphs' text ranges, widths, Type 3 for colour glyphs (COLR, bitmap, SVG through `rusty_svgtree`) |
| 3.4 Images | decoded planes (RGB, grey, CMYK, DeviceN, separate alpha) to Flate with a predictor; JPEG pass-through with its ICC profile, CMYK JPEG with inverted `/Decode`; PNG, GIF and WebP decoded by the house crates; soft masks; ICC profiles. **Any JPEG Freehold can decode is accepted** (Freehold ask, 2026-11-28): Huffman baseline, extended and progressive (SOF0/1/2) pass through as DCTDecode; everything DCTDecode does not promise readers (arithmetic-coded SOF9–11, lossless SOF3, hierarchical) is decoded by `rusty_jpeg` and embedded as Flate, lossless, with a re-encode to baseline JPEG as an opt-in. The frame type is read from the marker, never from the file name. Freehold Design re-encodes these itself until this lands |
| 3.5 Paint | linear and radial gradients as shadings, mesh gradients, tiling patterns, masks (alpha and luminosity, backdrop, transfer function), opacity, blend modes, isolated and knockout groups, CMYK blending groups |
| 3.6 Print | Separation and DeviceN colours, overprint, output intent, `Trapped`, trim, bleed and art boxes |
| 3.7 Navigation | link annotations, destinations, outlines, page labels, embedded files, optional content groups |
| 3.8 Metadata | document information and XMP, kept in agreement, with the PDF/A and PDF/X identification |
| 3.9 Tagged PDF | structure tree (`Hn`, `P`, `Div`, `BlockQuote`, `Figure` with alternate text), marked content, artifacts, parent tree, role map, language |
| 3.10 Conformance | validators that refuse to finish a document that breaks the standard and say which rule. First the levels in use: PDF/A-2b, PDF/X-4, PDF/X-3, PDF/X-1a. Then PDF/A-3b and PDF/UA-1 |
| 3.11 Page import | placing a page of an existing PDF into a new one as a form XObject, vectors intact (`draw_pdf_page`, what `hayro-write` does today). Built on the phase 1 reader |
| 3.12 SVG | `draw_svg`, drawing a `rusty_svgtree` tree into a page or form XObject as vectors: replaces `krilla-svg`, so resvg and usvg leave Freehold entirely (Tim's direction, 2026-11-28). Interface: see "The SVG seam" below the table |
| 3.13 Simple text | `draw_text` from a string, for Deck. Needs a shaper inside the writer: decision D6 |
| 3.14 Encryption | AES-256 on write. Decision D4 covers the legacy ciphers |

**The SVG seam (step 3.12).** Agreed with the rusty_svgtree owners (remade-ffmpeg-rs-c6) on
2026-11-28. The writer depends on rusty_svgtree behind an `svg` feature, with
`default-features = false`, and rusty_svgtree never learns about PDF. The writer walks the
resolved, usvg-shaped tree read-only:

  - groups map to transparency groups (`should_isolate`), soft masks (`Mask`) and clips;
  - `Path::data().segments()` gives the path data;
  - gradients become shadings, with `base().transform()` as the `/Matrix`; reflect and repeat spread are emulated with stitching functions;
  - patterns become tiling patterns, with `transform()` and `rect()` as the `/Matrix` and `/BBox`;
  - images arrive as encoded bytes. JPEG passes through as DCTDecode. The house crates decode PNG, GIF and WebP with straight alpha. A nested `ImageKind::Svg` is drawn recursively;
  - text arrives as `Text::glyph_runs()` from their PR (a). Glyph transforms become text matrices, and cluster ranges feed ToUnicode and ActualText. Fonts come from `FontProvider::font_data`, subset once per document. `Text::flattened()` is the fallback;
  - a group with filters is rasterised with `rusty_svgtree::render_node` and placed as an image.

  Everything arrives already in user space: no units fields, and images sit at 0,0 at their intrinsic size. Settled in their PR (a), remade_ffmpeg_rs #256. It ships in rusty_svgtree 0.3.0 together with PRs (b) (image loader, nested SVG) and (c) (font callbacks): release-plz bumps the minor version for any new feature on a 0.x crate.
  - Dependency: `rusty_svgtree = { version = "0.3.0", default-features = false, features = ["text"] }`. That gives `glyph_runs`, `FontProvider::font_data`, `FontData` and `Tree::fonts`, and `render_node` needs no feature. There is no fontdb and no system font scan: the caller's own provider goes in `Options::fonts`.
  - (b) adds an `image_loader` field, so a struct-literal `Options` needs `..Default::default()`.
  - A crate published on crates.io cannot depend on git, so the writer waits for the 0.3.0 release.
  - Font de-duplication is keyed by `FontId`. Within one provider, an id names one face for that provider's lifetime, and it compares equal across every tree parsed with the same provider, nested SVGs included. The bundled `Fonts` caches the bytes per id.
  - Variable fonts: each `GlyphRun` carries the `variations` shaping used, plus `optical_size`. `opsz` is set to the optical size only when the font has that axis and the run's variations don't already set it.
  - Clip paths can contain text: clip with `Text::flattened()`. Clip content can hold groups with their own transform and clip, so recurse. Each clip child `Path` carries its clip rule in `fill().rule()` and is skipped when `is_visible()` is false. Glyph outlines are always nonzero.
  - Decoded image pixels from `Image::decode` stay premultiplied. The writer decodes PNG, GIF and WebP itself, from the encoded bytes.

**Gate.**
- veraPDF accepts a PDF/A-2b and a PDF/A-3b export, and passes the UA-1 profile on a tagged
  export. PAC agrees on the tagged export.
- `qpdf --check` passes on every export in the test suite.
- The same scene exported through krilla and through us renders to the same pixels in our
  renderer and in pdf.js, within a stated tolerance; file size is within 5 % or explained.
- Our reader loads every file our writer produces, and the object tree round-trips.
- `craft-pdf` and `craft-prepress` build on the new writer, and the export tests of CAD, Deck,
  Design, Fig, Vector and Docs pass.
- The byte-level post-processing those apps apply to krilla's output today (section 5.1) is
  gone, replaced by writer calls.
- Every one of the fork's 17 patches has a test here that shows the same behaviour.

### Order inside the session that builds this

Phase 1 is strictly first: everything else reads objects. Inside phase 2, fonts (2.1) are the
long pole and start as soon as 1.6 exists. Phase 3's serialiser (3.1) is phase 1's save path, so
the writer starts from working code.

## 7. Correctness: oracles, corpus, tools

Upstream code is a **differential oracle and a readable reference, never a source to copy**.
The vendored copies under `F:\coding\artcraft\pdfcraft\vendor` are read-only for this work.

| Question | Oracle | How |
|---|---|---|
| Did we parse the same objects? | `lopdf`, `pdfcraft-cos` | `parity` dumps the trees to a canonical text form and diffs |
| Did we render the same page? | the patched `hayro`, pdf.js, poppler `pdftoppm` | per-pixel difference and PSNR per page; a diff tolerant to a 3 by 3 neighbourhood for poppler |
| Did we extract the same text? | poppler `pdftotext` | word F1 per file |
| Is the file we wrote valid? | `qpdf --check` | every save and every export |
| Is it PDF/A, PDF/X, PDF/UA? | veraPDF, PAC | per conformance level |
| Is the written page what the app drew? | `krilla` output of the same scene | render both, compare |
| Do the outlines match? | `skrifa` | glyph by glyph, path-equivalent within a tolerance |

**Corpus.** The pdf.js test corpus (Apache-2.0), qpdf's test suite, the veraPDF and Isartor
conformance corpora, the fixtures in the vendored lopdf and hayro trees, and our own
hand-written hostile set. Fetched by script into a cache directory and verified by hash.

**Tools on the development machine today.** `node` and Java 8 are installed. `qpdf`, veraPDF,
`mutool` and `pdftoppm` are **not**. Until they are, the gates that need them are open, and the
harness reports them as skipped. CI installs qpdf and veraPDF.

## 8. Hostile input

A PDF is attacker-controlled. The rule for every crate here: malformed input returns an error
or a bounded result. It does not panic, loop without progress, or allocate beyond what a limit
allows.

- One `Limits` value travels with the document: nesting depth, object count, xref entries,
  bytes decoded per stream, bytes decoded in total, page tree depth, form XObject depth, pixels
  per image. Defaults are safe; a caller can tighten or loosen them.
- No allocation is sized from a number in the file without a check against a limit first.
- Every recursive walk (object resolution, page tree, `/Prev`, object streams, forms,
  patterns, soft masks) carries a depth counter or a visited set.
- Integer conversions from file data are checked. No `unwrap`, `expect` or unchecked indexing
  on a path file data can reach.
- A page that cannot be walked says so. It never returns a partial picture as if it were
  whole. This is the lesson of FFAI's redaction incident: a reader that silently skips what it
  does not understand reveals what a viewer hides.
- Fuzzing from the first commit, then the `openheimer` campaign once the core is published.

## 9. House gates (library kind)

| Gate | How this repository meets it |
|---|---|
| G1 our name | section 2: no crate named `rusty_pdf`; `repository` points at the org |
| G2 no C | pure Rust graph; Flate on `rusty_zlib` directly; oracles and external checkers are not dependencies of any published crate |
| G3 targets | host and `wasm32-unknown-unknown` for core, font, render and write |
| G4 allocator | only `rusty_pdf_cli`, benches and examples |
| G6 supply chain | `deputy gate .`, `cargo deny check` |
| G7 current | `cargo add` requirements, no pins |
| G8 shared CI | `portfolio-check.yml` |
| G9 publishes | release-plz; `cargo publish --dry-run` per crate |
| G10 truth | every number in the README comes from the parity harness or a measurement that clears the house bar |

## 10. After parity: what makes this more than a replacement

Not committed. Listed so phases 1 to 3 do not design it out.

- **True redaction as an operation**: remove the content under a region (text, image pixels,
  vector paths), not paint over it, and prove it by re-extraction.
- **Digital signatures**: PAdES verify and sign, with incremental saves that keep earlier
  signatures valid. Freehold PDF has a `sign` crate that needs this from the library.
- **Forms**: AcroForm read, fill, flatten.
- **Linearisation** ("fast web view"), read and write.
- **Repair and rewrite as a product**: open what other readers reject, write a clean file.
- **Optimise**: object streams, font and image de-duplication, image recompression.
- **PDF/A conversion** of existing files, not only export.
- **Page operations**: merge, split, reorder, impose.
- **Structured extraction** for retrieval: text with reading order, tables, headings from the
  tag tree. `rusty_RAG` and `rag-converter` are candidate consumers.
- **A browser build**: the whole reader and renderer on wasm32, as a pdf.js replacement.
- **PDF 2.0** additions.

## 11. Risks

| Risk | What we do about it |
|---|---|
| Fonts are the largest single unknown. Embedded subsets are routinely invalid by the font specifications and still expected to draw | own crate, lenient by design, `skrifa` as oracle, fuzzed, started early |
| The long tail of the pdf.js corpus | the gate is a published table with reasons, not 100 % |
| `rusty_raster` is RGBA8 only | 2.8; agreed with its owners before changing it |
| veraPDF and PAC are stricter than krilla's own validators | run them in CI from the first tagged export, not at the end |
| Scope: the upstream stacks are 126,000 lines | one shared object model, filters and font layer instead of three; phases gated by consumers so each one ships something used |
| Text shaping is out of scope, except for Deck's `draw_text` | the writer takes shaped glyph runs, as krilla does; decision D6 for the one string path |
| The targets are moving forks, not upstream krilla and hayro. Each app pins a different `craft-libs` revision | the two patch ledgers are the checklists; each patch gets a test here. Port one app first and let it set the API |
| Freehold PDF already has an object layer of its own | D7. The renderer and writer do not depend on the answer |

## 12. Decisions needed

| # | Decision | Recommendation |
|---|---|---|
| D1 | Name of the facade crate, since `rusty_pdf` is taken | `remade-pdf` with library name `rusty_pdf`, following `remade-ffmpeg` / `rff`. Not needed until phase 2 |
| D2 | Font data for the standard 14 when a PDF does not embed them | bundle metric-compatible fonts behind an optional feature, and let the caller supply a resolver. Which fonts depends on which licences are acceptable inside an MIT/Apache crate |
| D3 | When the GitHub repository is created, and whether it starts public | create it once phase 1.2 parses real files, so FFAI#59 transfers to a repository with code in it |
| D4 | Whether the writer can produce RC4 or AES-128 files | no for new files: AES-256 only. Legacy ciphers stay supported for reading, and for incremental saves of files that already use them |
| D5 | Minimum Rust version | 1.89. RustCrypto's `aes` 0.9 requires it, so the sibling crates' 1.85 is not available to the core |
| D7 | Whether `rusty_pdf_core` replaces Freehold PDF's `pdfcraft-cos`, or only its lopdf fallback inspector | decide after phase 1 ships, with the parity numbers in hand. Until then treat `pdfcraft-cos` as an oracle and do not design against it |
| D6 | Deck's `draw_text(string)`, which krilla shapes with `rustybuzz` | have Deck shape with `harfrust` like the other five apps and call `draw_glyphs`; the writer then needs no shaper. Otherwise an optional feature that takes a shaping callback |

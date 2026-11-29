### In The Wild with 106 Active Installs

FREE RAG Converter Online -- <a href="https://RAGconverter.com">RAGconverter.com</a>

# rusty_pdf

One pure-Rust workspace for the whole PDF stack: read and edit, render, and
write. It replaces `lopdf`, `hayro` and `krilla` (with `pdf-writer`,
`subsetter` and `xmp-writer`) in the Remade-With-Rust and Freehold projects.

The plan, the consumers and the gates are in
[docs/plans/big-daddy-pdf.md](docs/plans/big-daddy-pdf.md).

| Crate | What | State |
|---|---|---|
| [`rusty_pdf_core`](crates/rusty_pdf_core) | objects, xref, repair, encryption, filters, pages, content, text layer, images, edit, save | phase 1, [on crates.io](https://crates.io/crates/rusty_pdf_core) |
| `rusty_pdf_font` | font programs and subsetting, shared by render and write | phase 2 |
| `rusty_pdf_render` | content interpreter, `Device` trait, rasteriser | phase 2 |
| `rusty_pdf_write` | document builder, PDF/A, PDF/X, tagged PDF | phase 3 |
| [`parity`](parity) | differential harness against lopdf (unpublished) | in use |

**No crate here is published as `rusty_pdf`.** That name on crates.io belongs
to an unrelated project.

## Measured

The reader over the pdf.js test corpus, pinned to the same commit Freehold PDF
uses (`scripts/fetch-corpus.sh`, 989 PDFs, manifest sha256-verified), with the
passwords pdf.js's own test manifest supplies:

| | |
|---|---|
| files that open | 986 of 989 |
| panics | 0 |
| timeouts (20 s per file) | 0 |
| pages whose content decodes and parses | 1,829 of 1,843 |
| image XObjects decoded | 1,133 of 1,141 |
| object trees identical to lopdf's, where both open | 957 of 982 |

The three files that do not open: two need passwords that the pdf.js manifest
does not supply either (`pr6531_1`, `print_protection`), and one has no
document catalog anywhere in it (`REDHAT-1531897-0`, which lopdf also
rejects). Where the trees differ from lopdf's, the cases inspected so far are
lopdf's: empty content streams where the file has content, undecrypted data,
objects dropped during repair.

Reproduce:

```sh
bash scripts/fetch-corpus.sh
cargo run --release -p rusty_pdf_parity --bin corpus -- corpus/pdfjs/test/pdfs
```

## Tests

```sh
cargo test --workspace     # unit, hostile-input, and differential tests against lopdf
```

The differential tests build files with lopdf (classic tables, object and
cross-reference streams, every standard encryption scheme), read them with
both readers and compare the object trees; save with our writer and read back
with both; damage the cross-reference data four ways and check the repair.
`fuzz/` holds cargo-fuzz targets; `crates/rusty_pdf_core/tests/hostile.rs`
runs a deterministic mutation pass under plain `cargo test`.

## Licence

MIT OR Apache-2.0.

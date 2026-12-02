# bgosint-rs

Rust version of the bulgaria_osint site: a journalism tool over Bulgarian open data (Commercial Register,
public procurement, EU funds, asset declarations, party donations). It serves the web site and runs the red-flag analysis.

## Layout

- `crates/core`: database, name matching, graph, red-flag analysis (`analysis`, `procurement`, `schemes`, `rings`, `risk`)
- `crates/ingest`: Commercial Register downloads, OCR of PDFs (pdfium + Tesseract), financial statements
- `crates/web`: axum web server (public and journalist pages, charts API)
- `crates/cli`: the `bgosint` command
- `web/templates`, `web/static`: Jinja templates, CSS and JS

## Build

```
cargo build --release
cargo test          # the OCR test needs BGOSINT_PDFIUM set to pdfium.dll
```

## Run

```
bgosint serve --addr 127.0.0.1:8001 [--public] [--web web]
bgosint adduser <name>          # journalist account (password at least 10 characters)
bgosint analyze                 # full analysis: identities, flags, rings
bgosint flags                   # recompute red flags only
```

Environment variables:

| Variable | Meaning |
|---|---|
| `BGOSINT_DB` | SQLite database (same schema as the Python version) |
| `BGOSINT_WEB` | folder with `templates` and `static` (default: `web` in this repo) |
| `BGOSINT_PUBLIC` | `1` = public mode (anonymous visitors see only public pages) |
| `BGOSINT_PDFIUM` | path to `pdfium.dll` (default: next to the executable) |
| `BGOSINT_TESSERACT`, `BGOSINT_TESSDATA` | Tesseract executable and language data |

The database is not in this repository. Data import is still done by the Python tool (bulgaria_osint).

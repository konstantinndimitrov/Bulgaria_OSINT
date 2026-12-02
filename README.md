<div align="center">

# Bulgaria OSINT

**Open-data investigation platform for Bulgarian companies, public money and political influence**

![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)
![axum](https://img.shields.io/badge/web-axum-blue)
![SQLite](https://img.shields.io/badge/db-SQLite-003B57?logo=sqlite)

</div>

bgosint links the Commercial Register, public procurement, EU funds, asset declarations and party donations into one
graph of people and companies. It runs a red-flag analysis on top of that graph and serves the results as a fast web
application for journalists and researchers.

---

## Features

| | |
|---|---|
| **Entity profiles** | Companies and persons with roles, ownership, contracts, EU projects, donations and public posts |
| **Relationship graph** | Interactive network, shortest path between any two entities, detection of company rings |
| **Red flags** | Single-bid contracts, bid rotation, cover bidding, buyer concentration, contract overruns via annexes, conflicts of interest |
| **Procurement** | Contracts, annexes with links to TED and ЦАИС ЕОП notices, concessions, buyer–supplier heatmap |
| **Charts** | Money flows, spending over time, contracts vs. legal thresholds, flags by type |
| **Investigation workspace** | Cases with hypotheses, notes, evidence, uploaded documents (OCR) and right-of-reply tracking |
| **Public and private modes** | Anonymous visitors see public pages only; journalist accounts unlock the workspace |

## Data sources

All data comes from official Bulgarian and EU **open data**:

- **Търговски регистър**: companies, owners, managers and their history
- **ЦАИС ЕОП**: public procurement contracts, annexes and notices
- **TED**: EU procurement notices
- **ИСУН**: EU-funded projects
- **Сметна палата**: party donations and asset declarations
- **ЦИК / Parliament**: elected officials and their posts

> Personal identification numbers (ЕГН) are never derived, stored or displayed. Matches between sources that rely on
> names only are marked as approximate.

## Architecture

```
crates/
├── core     database, name matching, graph, red-flag analysis (analysis, procurement, schemes, rings, risk)
├── ingest   open-data importers, OCR of PDFs (pdfium + Tesseract), financial statements
├── web      axum server: public and journalist pages, JSON charts API
└── cli      the `bgosint` command
web/
├── templates   Jinja templates (minijinja)
└── static      CSS and JavaScript
```

## Getting started

**Requirements:** Rust (stable), an existing `bgosint` SQLite database, and optionally `pdfium.dll` and Tesseract for OCR.

```bash
cargo build --release
cargo test                      # the OCR test needs BGOSINT_PDFIUM
```

```bash
bgosint serve --addr 127.0.0.1:8001 [--public] [--web web]
bgosint adduser <name>          # journalist account (password ≥ 10 characters)
bgosint analyze                 # full analysis: identities, flags, rings
bgosint flags                   # recompute red flags only
bgosint --help                  # all commands, including data imports
```

On Windows, `start_public.cmd` starts the server in public mode with the bundled `web` folder.

### Configuration

| Variable | Purpose |
|---|---|
| `BGOSINT_DB` | Path to the SQLite database |
| `BGOSINT_WEB` | Folder with `templates` and `static` (default: `web`) |
| `BGOSINT_PUBLIC` | `1` = public mode |
| `BGOSINT_PDFIUM` | Path to `pdfium.dll` (default: next to the executable) |
| `BGOSINT_TESSERACT`, `BGOSINT_TESSDATA` | Tesseract executable and language data |

The database is not part of this repository.

## Responsible use

Red flags are **leads, not proof**. Every finding should be checked against the primary source, and the people or
companies concerned should be given the right to reply before publication.

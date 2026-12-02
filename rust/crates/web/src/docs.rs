//! Документи (качване, OCR, разпознати имена) и годишен отчет при поискване.
use axum::extract::{DefaultBodyLimit, Multipart, Path, State as S};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use bgosint_core::nlp;
use bgosint_core::rows;
use bgosint_ingest::{financials, ocr};
use minijinja::context;
use rusqlite::params;

use crate::req::detail;
use crate::{db, now, render, AppError, Page, State};

type Out = Result<Response, AppError>;
const MAX_UPLOAD: usize = 20 * 1024 * 1024;
const TEXT_EXT: [&str; 6] = [".pdf", ".txt", ".csv", ".html", ".htm", ".md"];

pub fn routes() -> Router<State> {
    Router::new().route("/docs/{did}", get(doc_page))
}

/// POST /docs: файлът се чете (OCR при нужда), имената в него се търсят в базата и се свързват с казуса.
pub async fn upload(S(st): S<State>, mut form: Multipart) -> Out {
    let (mut file, mut case_id) = (None, String::new());
    while let Some(field) = form.next_field().await.map_err(|e| anyhow::anyhow!("{e}"))? {
        match field.name() {
            Some("file") => {
                let name = field.file_name().unwrap_or("").to_string();
                let data = field.bytes().await.map_err(|e| anyhow::anyhow!("{e}"))?;
                file = Some((name, data));
            }
            Some("case_id") => case_id = field.text().await.map_err(|e| anyhow::anyhow!("{e}"))?,
            _ => {}
        }
    }
    let Some((name, data)) = file else { return Ok(detail(StatusCode::UNPROCESSABLE_ENTITY, "file: задължително")) };
    if data.len() > MAX_UPLOAD {
        return Ok(detail(StatusCode::PAYLOAD_TOO_LARGE, "Файлът е над 20 MB"));
    }
    let low = name.to_lowercase();
    if !TEXT_EXT.iter().chain(ocr::IMAGE_EXT.iter()).any(|e| low.ends_with(e)) {
        return Ok(detail(StatusCode::BAD_REQUEST, "Поддържат се PDF, снимки (PNG, JPG, TIFF) и текстови файлове"));
    }
    // OCR е бавен: извън async нишките
    let n = name.clone();
    let (text, note) = match tokio::task::spawn_blocking(move || ocr::extract(&n, &data, ocr::MAX_OCR_PAGES, None)).await? {
        Ok(r) => r,
        Err(e) => return Ok(detail(StatusCode::BAD_REQUEST, format!("Файлът не може да се прочете. {e}"))),
    };
    let cid: Option<i64> = case_id.parse().ok().filter(|_| !case_id.is_empty() && case_id.bytes().all(|b| b.is_ascii_digit()));
    let did = db(&st, move |c| {
        c.execute("INSERT INTO docs(case_id, filename, uploaded, text, note) VALUES(?, ?, ?, ?, ?)", params![cid, name, now(), text, note])?;
        let did = c.last_insert_rowid();
        let hits = nlp::find_entities(c, &text)?;
        for (e, m) in &hits {
            c.execute("INSERT INTO doc_hits VALUES(?, ?, ?)", params![did, e, m])?;
        }
        if let Some(cid) = cid {
            for (e, _) in &hits {
                c.execute("INSERT OR IGNORE INTO case_items VALUES(?, ?, ?, ?)", params![cid, e, format!("от документ {name}"), now()])?;
            }
        }
        Ok(did)
    })
    .await?;
    Ok(Redirect::to(&format!("/docs/{did}")).into_response())
}

pub fn upload_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(MAX_UPLOAD + 1024 * 1024)
}

async fn doc_page(S(st): S<State>, Path(did): Path<String>, p: Page) -> Out {
    let Ok(did) = did.parse::<i64>() else { return Ok(detail(StatusCode::UNPROCESSABLE_ENTITY, "did: трябва да е цяло число")) };
    let found = db(&st, move |c| {
        let Some(doc) = rows(c, "SELECT * FROM docs WHERE id=?", [did])?.into_iter().next() else { return Ok(None) };
        let hits = rows(
            c,
            "SELECT h.*, e.name, e.kind, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=e.id) score
             FROM doc_hits h JOIN entities e ON e.id = h.entity_id WHERE doc_id=? ORDER BY score DESC",
            [did],
        )?;
        let (_, unknown) = nlp::analyse(c, bgosint_core::util::s(&doc, "text"))?;
        Ok(Some((doc, hits, unknown)))
    })
    .await?;
    let Some((doc, hits, unknown)) = found else { return Ok(detail(StatusCode::NOT_FOUND, "Няма такъв документ")) };
    render(&st, &p, "doc.html", context! { doc, hits, unknown })
}

/// POST /e/{id}/financials: последният годишен отчет от портала на АВ – само при поискване, за една фирма.
pub async fn fetch_financials(st: &State, eid: &str) -> Out {
    let uic = eid.strip_prefix("c:").unwrap_or("").to_string();
    if !(uic.len() == 9 || uic.len() == 13) || !uic.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(detail(StatusCode::BAD_REQUEST, "Годишен отчет има само фирма с ЕИК"));
    }
    let pool = st.pool.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
        let c = pool.get()?;
        let r = financials::fetch(&c, &uic)?;
        if r.is_some() {
            // флагът зависи само от отчетите: не преизчисляваме всички флагове
            bgosint_core::schemes::refresh_small_staff(&c)?;
        }
        Ok(r.is_some())
    })
    .await?;
    match res {
        Ok(found) => Ok(Redirect::to(&format!("/e/{eid}?fin={}#fin", if found { "ok" } else { "none" })).into_response()),
        // мрежа, повреден PDF, OCR: показваме грешката, не я крием
        Err(e) => Ok(detail(StatusCode::BAD_GATEWAY, format!("Отчетът не можа да се свали или прочете. {e}"))),
    }
}

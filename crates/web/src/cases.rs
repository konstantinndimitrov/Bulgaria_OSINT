//! Действията на журналиста: казуси, следи, наблюдение, решения за съвпадения, обновяване от ТР.
use std::collections::HashMap;

use axum::extract::{Path, State as S};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use bgosint_core::casework::{self, today};
use bgosint_core::matching::{self, EVIDENCE};
use bgosint_core::util::{f, s};
use bgosint_core::{draft, graph, leads, report, rows, users, Row};
use minijinja::{context, Value};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value as J};

use crate::entity::parse_date;
use crate::journalist::{graphml, graphml_response, markdown_response};
use crate::pages::param;
use crate::req::detail;
use crate::{db, now, render, AppError, Page, State};

type Out = Result<Response, AppError>;

pub fn routes() -> Router<State> {
    Router::new()
        .route("/leads/dismiss", post(lead_dismiss))
        .route("/leads/restore", post(lead_restore))
        .route("/leads/start", post(lead_start))
        .route("/watch/{*eid}", post(watch_toggle))
        .route("/match/decide", post(match_decide))
        .route("/cases/{cid}", get(case_page))
        .route("/cases/{cid}/add", post(case_add))
        .route("/cases/{cid}/remove", post(case_remove))
        .route("/cases/{cid}/note", post(case_note))
        .route("/cases/{cid}/hypothesis", post(case_hypothesis))
        .route("/cases/{cid}/status", post(case_status))
        .route("/cases/{cid}/claims", post(claim_add))
        .route("/cases/{cid}/claims/{claim_id}", post(claim_check))
        .route("/cases/{cid}/replies", post(reply_add))
        .route("/cases/{cid}/replies/{reply_id}", post(reply_answer))
        .route("/cases/{cid}/sources", post(source_add))
        .route("/cases/{cid}/export.json", get(case_export))
        .route("/cases/{cid}/export.graphml", get(case_graphml))
        .route("/cases/{cid}/report", get(case_report))
        .route("/cases/{cid}/draft", get(case_draft))
}

/// Полетата на формата (при повтарящо се поле – последното), с правилата на Form(...) в FastAPI.
pub struct Fields(HashMap<String, String>);

impl Fields {
    pub fn from(form: Vec<(String, String)>) -> Self {
        Fields(form.into_iter().collect())
    }

    /// Задължително поле с дължина (в знаци) от min до max.
    pub fn req(&self, k: &str, min: usize, max: usize) -> Result<String, Response> {
        let v = self.0.get(k).ok_or_else(|| detail(StatusCode::UNPROCESSABLE_ENTITY, format!("{k}: задължително")))?;
        self.check(k, v, min, max)
    }

    pub fn opt(&self, k: &str, default: &str, max: usize) -> Result<String, Response> {
        self.check(k, self.0.get(k).map_or(default, String::as_str), 0, max)
    }

    fn check(&self, k: &str, v: &str, min: usize, max: usize) -> Result<String, Response> {
        let n = v.chars().count();
        if n < min || n > max {
            return Err(detail(StatusCode::UNPROCESSABLE_ENTITY, format!("{k}: дължината трябва да е от {min} до {max} знака")));
        }
        Ok(v.to_string())
    }

    pub fn bool(&self, k: &str) -> Result<bool, Response> {
        match self.0.get(k).map(|v| v.to_lowercase()).as_deref() {
            None => Ok(false),
            Some("1" | "true" | "on" | "yes" | "t" | "y") => Ok(true),
            Some("0" | "false" | "off" | "no" | "f" | "n") => Ok(false),
            Some(_) => Err(detail(StatusCode::UNPROCESSABLE_ENTITY, format!("{k}: трябва да е да/не"))),
        }
    }
}

fn to(url: &str) -> Response {
    Redirect::to(url).into_response()
}

/// Обратно към страницата, от която е дошъл журналистът (само в рамките на сайта).
fn back(p: &Page, fallback: &str) -> Response {
    let base = format!("{}/", p.url.base);
    match &p.referer {
        Some(r) if r.starts_with(&base) => to(r),
        _ => to(fallback),
    }
}

fn int(v: &str, name: &str) -> Result<i64, Response> {
    v.parse().map_err(|_| detail(StatusCode::UNPROCESSABLE_ENTITY, format!("{name}: трябва да е цяло число")))
}

// ---------- следи и наблюдение ----------

async fn lead_dismiss(S(st): S<State>, p: Page, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let key = param!(x.req("key", 0, usize::MAX));
    let reason = param!(x.opt("reason", "", usize::MAX));
    let user = p.viewer.user.clone();
    let res = db(&st, move |c| {
        if let Err(e) = leads::dismiss(c, &key, &reason, &user) {
            return Ok(Some(e.to_string()));
        }
        users::audit(c, &user, "отхвърлена следа", &key, &reason)?;
        Ok(None)
    })
    .await?;
    if let Some(e) = res {
        return Ok(detail(StatusCode::BAD_REQUEST, e));
    }
    Ok(to(p.referer.as_deref().unwrap_or("/leads")))
}

async fn lead_restore(S(st): S<State>, p: Page, Form(form): Form<Vec<(String, String)>>) -> Out {
    let key = param!(Fields::from(form).req("key", 0, usize::MAX));
    let user = p.viewer.user.clone();
    db(&st, move |c| {
        leads::restore(c, &key)?;
        users::audit(c, &user, "върната следа", &key, "")
    })
    .await?;
    Ok(to("/leads?dismissed=1"))
}

async fn lead_start(S(st): S<State>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let key = param!(Fields::from(form).req("key", 0, usize::MAX));
    let cid = db(&st, move |c| match leads::get(c, &key)? {
        Some(lead) => Ok(Some(casework::start_from_lead(c, &lead)?)),
        None => Ok(None),
    })
    .await?;
    match cid {
        Some(cid) => Ok(to(&format!("/cases/{cid}"))),
        None => Ok(detail(StatusCode::NOT_FOUND, "Следата вече не съществува (флаговете са преизчислени)")),
    }
}

async fn watch_toggle(S(st): S<State>, Path(eid): Path<String>, p: Page) -> Out {
    let id = eid.clone();
    db(&st, move |c| {
        if c.execute("DELETE FROM watch WHERE entity_id=?", [&id])? == 0 {
            c.execute("INSERT INTO watch VALUES(?, ?, ?)", params![id, now(), now()])?;
        }
        Ok(())
    })
    .await?;
    Ok(back(&p, &format!("/e/{eid}")))
}

// ---------- съвпадения ----------

async fn match_decide(S(st): S<State>, p: Page, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let ext = param!(x.req("ext_id", 0, usize::MAX));
    let tr = param!(x.req("tr_id", 0, usize::MAX));
    let status = param!(x.req("status", 0, usize::MAX));
    let evidence = param!(x.opt("evidence", "", usize::MAX));
    let how = param!(x.opt("how", "", 300));
    if !["confirmed", "rejected", "reset"].contains(&status.as_str()) {
        return Ok(detail(StatusCode::BAD_REQUEST, "Невалидно решение"));
    }
    if status == "confirmed" && !EVIDENCE.contains(&evidence.as_str()) {
        return Ok(detail(StatusCode::BAD_REQUEST, "Изберете с какво е потвърдено (декларация, документ, ЗДОИ, лицето)"));
    }
    if status == "confirmed" && evidence.starts_with("друго") && how.trim().is_empty() {
        return Ok(detail(StatusCode::BAD_REQUEST, "Опишете доказателството"));
    }
    let note = if status == "confirmed" { format!("{evidence}: {}", how.trim()).trim_end_matches([':', ' ']).to_string() } else { String::new() };
    let fallback = format!("/e/{tr}");
    db(&st, move |c| matching::decide(c, &ext, &tr, &status, &note)).await?;
    crate::recompute_flags(&st); // флаговете зависят от съвпаденията
    Ok(back(&p, &fallback))
}

/// POST /e/{id}/refresh (и /financials): актуалното състояние на фирмата от портала на ТР (само за фирма с ЕИК).
pub async fn entity_post(S(st): S<State>, Path(rest): Path<String>) -> Out {
    if let Some(eid) = rest.strip_suffix("/financials") {
        return crate::docs::fetch_financials(&st, eid).await;
    }
    let Some(eid) = rest.strip_suffix("/refresh") else { return Ok(detail(StatusCode::NOT_FOUND, "Not Found")) };
    let uic = eid.strip_prefix("c:").unwrap_or("");
    if !(uic.len() == 9 || uic.len() == 13) || !uic.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(detail(StatusCode::BAD_REQUEST, "Актуализация от ТР е възможна само за фирма с ЕИК"));
    }
    let u = uic.to_string();
    let data = match tokio::task::spawn_blocking(move || bgosint_ingest::tr_portal::fetch(&u)).await? {
        Ok(d) => d,
        // мрежова грешка или непознат ЕИК: показваме я, не я крием
        Err(e) => return Ok(detail(StatusCode::BAD_GATEWAY, format!("Порталът на Агенцията по вписванията не отговори. {e}"))),
    };
    let Some(data) = data else { return Ok(to(&format!("/e/{eid}?refreshed=none"))) };
    let u = uic.to_string();
    let added = db(&st, move |c| bgosint_ingest::tr_portal::apply(c, &u, &data)).await?;
    Ok(to(&format!("/e/{eid}?refreshed={added}")))
}

// ---------- казуси ----------

pub async fn case_create(S(st): S<State>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let title = param!(x.req("title", 1, 200));
    let description = param!(x.opt("description", "", 5000));
    let entity = param!(x.opt("entity_id", "", usize::MAX));
    let cid = db(&st, move |c| {
        c.execute("INSERT INTO cases(title, description, created) VALUES(?, ?, ?)", params![title, description, now()])?;
        let cid = c.last_insert_rowid();
        if !entity.is_empty() {
            c.execute("INSERT OR IGNORE INTO case_items VALUES(?, ?, '', ?)", params![cid, entity, now()])?;
        }
        Ok(cid)
    })
    .await?;
    Ok(to(&format!("/cases/{cid}")))
}

struct Case {
    case: Row,
    items: Vec<Row>,
    notes: Vec<Row>,
    docs: Vec<Row>,
}

fn load_case(c: &Connection, cid: i64) -> anyhow::Result<Option<Case>> {
    let Some(case) = rows(c, "SELECT * FROM cases WHERE id=?", [cid])?.into_iter().next() else { return Ok(None) };
    Ok(Some(Case {
        case,
        items: rows(
            c,
            "SELECT i.*, e.name, e.kind, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=e.id) score
             FROM case_items i JOIN entities e ON e.id = i.entity_id WHERE case_id=? ORDER BY i.added",
            [cid],
        )?,
        notes: rows(c, "SELECT * FROM case_notes WHERE case_id=? ORDER BY id DESC", [cid])?,
        docs: rows(c, "SELECT id, filename, uploaded FROM docs WHERE case_id=? ORDER BY id DESC", [cid])?,
    }))
}

fn no_case() -> Response {
    detail(StatusCode::NOT_FOUND, "Няма такъв казус")
}

fn ids(case: &Case) -> Vec<String> {
    case.items.iter().map(|i| s(i, "entity_id").to_string()).collect()
}

/// Обектите на казуса и връзките между тях (при един обект – без търсене на пътища).
fn connected(c: &Connection, ids: &[String], date: Option<&str>) -> anyhow::Result<graph::Connected> {
    if ids.len() > 1 {
        graph::connect_all(c, ids, date)
    } else {
        Ok((graph::entities(c, ids)?, vec![], vec![]))
    }
}

async fn case_page(S(st): S<State>, Path(cid): Path<String>, p: Page) -> Out {
    let cid = param!(int(&cid, "cid"));
    let date = p.str("date");
    let d = param!(parse_date(&date));
    let found = db(&st, move |c| {
        let Some(case) = load_case(c, cid)? else { return Ok(None) };
        let ids = ids(&case);
        let (ents, links, missing) = connected(c, &ids, d.as_deref())?;
        let name = |i: &String| ents.get(i).map_or(i.clone(), |e| s(e, "name").to_string());
        let missing: Vec<(String, String)> = missing.iter().map(|(a, b)| (name(a), name(b))).collect();
        let hl: Vec<&str> = ids.iter().map(String::as_str).collect();
        let today = today();
        let mut blockers = serde_json::Map::new();
        for st in casework::ORDER {
            blockers.insert(st.to_string(), casework::blockers(c, cid, st, &today)?.into());
        }
        Ok(Some(json!({
            "case": case.case, "items": case.items, "notes": case.notes, "docs": case.docs,
            "claims": casework::claims(c, cid)?, "replies": casework::replies(c, cid, &today)?, "sources": casework::sources(c, cid)?,
            "blockers": blockers, "elements": graph::to_cy(&ents, &links, &hl), "missing": missing,
        })))
    })
    .await?;
    let Some(x) = found else { return Ok(no_case()) };
    render(&st, &p, "case.html", context! { date, ..Value::from_serialize(&x) })
}

/// Обща част на действията по казус: проверява, че казусът съществува, изпълнява f и пренасочва.
async fn on_case<F>(st: &State, cid: &str, to_url: &str, f: F) -> Out
where
    F: FnOnce(&Connection, i64) -> anyhow::Result<Option<Response>> + Send + 'static,
{
    let cid = param!(int(cid, "cid"));
    let r = db(st, move |c| {
        if load_case(c, cid)?.is_none() {
            return Ok(Some(no_case()));
        }
        f(c, cid)
    })
    .await?;
    Ok(r.unwrap_or_else(|| to(&to_url.replace("{cid}", &cid.to_string()))))
}

async fn case_add(S(st): S<State>, Path(cid): Path<String>, p: Page, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let entity = param!(x.req("entity_id", 0, usize::MAX));
    let note = param!(x.opt("note", "", 2000));
    let cidn = param!(int(&cid, "cid"));
    let r = db(&st, move |c| {
        if load_case(c, cidn)?.is_none() {
            return Ok(Some(no_case()));
        }
        let eid = crate::journalist::resolve(c, &entity)?;
        if c.query_row("SELECT 1 FROM entities WHERE id=?", [&eid], |_| Ok(())).optional()?.is_none() {
            return Ok(Some(detail(StatusCode::NOT_FOUND, "Няма такъв обект")));
        }
        c.execute("INSERT OR REPLACE INTO case_items VALUES(?, ?, ?, ?)", params![cidn, eid, note, now()])?;
        Ok(None)
    })
    .await?;
    Ok(r.unwrap_or_else(|| back(&p, &format!("/cases/{cidn}"))))
}

async fn case_remove(S(st): S<State>, Path(cid): Path<String>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let entity = param!(Fields::from(form).req("entity_id", 0, usize::MAX));
    let cid = param!(int(&cid, "cid"));
    db(&st, move |c| Ok(c.execute("DELETE FROM case_items WHERE case_id=? AND entity_id=?", params![cid, entity])?)).await?;
    Ok(to(&format!("/cases/{cid}")))
}

async fn case_note(S(st): S<State>, Path(cid): Path<String>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let text = param!(Fields::from(form).req("text", 1, 20000));
    on_case(&st, &cid, "/cases/{cid}", move |c, cid| {
        c.execute("INSERT INTO case_notes(case_id, created, text) VALUES(?, ?, ?)", params![cid, now(), text])?;
        Ok(None)
    })
    .await
}

async fn case_hypothesis(S(st): S<State>, Path(cid): Path<String>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let h = param!(Fields::from(form).opt("hypothesis", "", 5000));
    on_case(&st, &cid, "/cases/{cid}#work", move |c, cid| {
        c.execute("UPDATE cases SET hypothesis=? WHERE id=?", params![h, cid])?;
        Ok(None)
    })
    .await
}

async fn case_status(S(st): S<State>, Path(cid): Path<String>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let status = param!(Fields::from(form).req("status", 0, usize::MAX));
    on_case(&st, &cid, "/cases/{cid}#work", move |c, cid| {
        let problems = casework::set_status(c, cid, &status)?;
        Ok((!problems.is_empty()).then(|| detail(StatusCode::CONFLICT, format!("Статусът още не може да се смени. Остава {}.", problems.join(", ")))))
    })
    .await
}

async fn claim_add(S(st): S<State>, Path(cid): Path<String>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let text = param!(x.req("text", 1, 2000));
    let evidence = param!(x.opt("evidence", "", 2000));
    let url = param!(x.opt("url", "", 2000));
    on_case(&st, &cid, "/cases/{cid}#claims", move |c, cid| {
        casework::add_claim(c, cid, &text, &evidence, &url, None)?;
        Ok(None)
    })
    .await
}

async fn claim_check(S(st): S<State>, Path((cid, claim)): Path<(String, String)>, p: Page, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let status = param!(x.req("status", 0, usize::MAX));
    let how = param!(x.opt("how", "", 2000));
    let claim = param!(int(&claim, "claim_id"));
    let user = p.viewer.user.clone();
    let identity = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = identity.clone();
    let out = on_case(&st, &cid, "/cases/{cid}#claims", move |c, cid| match casework::check_claim(c, cid, claim, &status, &how, &user) {
        Ok(is_match) => {
            flag.store(is_match, std::sync::atomic::Ordering::Relaxed);
            Ok(None)
        }
        Err(e) => Ok(Some(detail(StatusCode::BAD_REQUEST, e.to_string()))),
    })
    .await;
    if identity.load(std::sync::atomic::Ordering::Relaxed) {
        crate::recompute_flags(&st); // решение за самоличност: флаговете зависят от него
    }
    out
}

async fn reply_add(S(st): S<State>, Path(cid): Path<String>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let party = param!(x.req("party", 1, 300));
    let channel = param!(x.opt("channel", "", 300));
    let asked = param!(parse_date(&param!(x.opt("asked", "", usize::MAX)))).unwrap_or_default();
    let deadline = param!(parse_date(&param!(x.opt("deadline", "", usize::MAX)))).unwrap_or_default();
    on_case(&st, &cid, "/cases/{cid}#replies", move |c, cid| {
        casework::add_reply(c, cid, &party, &channel, &asked, &deadline)?;
        Ok(None)
    })
    .await
}

async fn reply_answer(S(st): S<State>, Path((cid, reply)): Path<(String, String)>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let response = param!(x.req("response", 1, 20000));
    let answered = param!(parse_date(&param!(x.opt("answered", "", usize::MAX)))).unwrap_or_default();
    let reply = param!(int(&reply, "reply_id"));
    on_case(&st, &cid, "/cases/{cid}#replies", move |c, cid| {
        casework::answer_reply(c, cid, reply, &response, &answered)?;
        Ok(None)
    })
    .await
}

async fn source_add(S(st): S<State>, Path(cid): Path<String>, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let title = param!(x.req("title", 1, 500));
    let kind = param!(x.opt("kind", "документ", usize::MAX));
    let kind = if casework::SOURCE_KINDS.contains(&kind.as_str()) { kind } else { "друго".into() };
    let url = param!(x.opt("url", "", 2000));
    let accessed = param!(parse_date(&param!(x.opt("accessed", "", usize::MAX)))).unwrap_or_default();
    let note = param!(x.opt("note", "", 5000));
    let confidential = param!(x.bool("confidential"));
    on_case(&st, &cid, "/cases/{cid}#sources", move |c, cid| {
        casework::add_source(c, cid, &kind, &title, &url, &accessed, &note, confidential)?;
        Ok(None)
    })
    .await
}

async fn case_export(S(st): S<State>, Path(cid): Path<String>) -> Out {
    let cid = param!(int(&cid, "cid"));
    let out = db(&st, move |c| {
        let Some(case) = load_case(c, cid)? else { return Ok(None) };
        let (ents, links, _) = graph::connect_all(c, &ids(&case), None)?;
        let sources: Vec<J> = casework::sources(c, cid)?
            .into_iter()
            .map(|x| {
                if f(&x, "confidential") != 0.0 {
                    json!({"id": x["id"], "kind": x["kind"], "confidential": 1, "title": "поверителен източник", "accessed": x["accessed"]})
                } else {
                    J::Object(x)
                }
            })
            .collect();
        Ok(Some(json!({
            "case": case.case, "entities": ents.values().collect::<Vec<_>>(), "items": case.items, "links": links, "notes": case.notes,
            "claims": casework::claims(c, cid)?, "replies": casework::replies(c, cid, &today())?, "sources": sources,
            "exported": now(), "disclaimer": "Съвпаденията по име (≈) не са доказана самоличност.",
        })))
    })
    .await?;
    let Some(out) = out else { return Ok(no_case()) };
    Ok(([(header::CONTENT_DISPOSITION, format!("attachment; filename=\"case-{cid}.json\""))], Json(out)).into_response())
}

async fn case_graphml(S(st): S<State>, Path(cid): Path<String>) -> Out {
    let cid = param!(int(&cid, "cid"));
    let body = db(&st, move |c| {
        let Some(case) = load_case(c, cid)? else { return Ok(None) };
        let (ents, links, _) = graph::connect_all(c, &ids(&case), None)?;
        Ok(Some(graphml(&ents, &links)))
    })
    .await?;
    let Some(body) = body else { return Ok(no_case()) };
    Ok(graphml_response(body, &format!("case-{cid}.graphml")))
}

async fn case_report(S(st): S<State>, Path(cid): Path<String>, p: Page) -> Out {
    let cid = param!(int(&cid, "cid"));
    let found = db(&st, move |c| {
        let Some(case) = load_case(c, cid)? else { return Ok(None) };
        let ids = ids(&case);
        let (ents, links, _) = connected(c, &ids, None)?;
        let mut all = ids.clone();
        all.extend(ents.keys().filter(|i| !ids.contains(i)).cloned());
        Ok(Some((format!("Казус: {}", s(&case.case, "title")), report::build(c, &all, &links)?)))
    })
    .await?;
    let Some((title, rep)) = found else { return Ok(no_case()) };
    if p.str("format") == "md" {
        return Ok(markdown_response(&title, &rep, "report.md"));
    }
    render(&st, &p, "report.html", context! { title, rep => Value::from_serialize(&rep), back_url => format!("/cases/{cid}") })
}

/// Чернова на материал: текст само от документални факти и потвърдени твърдения, с бележки за източниците.
async fn case_draft(S(st): S<State>, Path(cid): Path<String>, p: Page) -> Out {
    let cid = param!(int(&cid, "cid"));
    let d = db(&st, move |c| draft::build(c, cid, &today())).await?;
    let Some(d) = d else { return Ok(no_case()) };
    if p.str("format") == "md" {
        return Ok((
            [
                (header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_string()),
                (header::CONTENT_DISPOSITION, format!("attachment; filename=\"draft-{cid}.md\"")),
            ],
            draft::markdown(&d),
        )
            .into_response());
    }
    let sections: serde_json::Map<String, J> = draft::SECTIONS.iter().map(|(k, t)| (k.to_string(), J::from(*t))).collect();
    render(&st, &p, "draft.html", context! { d => Value::from_serialize(&d), sections })
}

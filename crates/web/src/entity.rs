//! Профил на обект и свързаното с него: /e, /life, /api/entity, /api/graph, /tr.
use std::time::{Duration, Instant};

use axum::extract::{Path, State as S};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::get;
use axum::Router;
use bgosint_core::declarations::{self, Filter};
use bgosint_core::graph::{self, DEFAULT_GROUPS, GROUPS};
use bgosint_core::util::{f, s};
use bgosint_core::{financials, report, rows, Row};
use minijinja::{context, Value};
use rusqlite::OptionalExtension;
use serde_json::{json, Map, Value as J};

use crate::pages::param;
use crate::req::detail;
use crate::sources;
use crate::{db, render, AppError, Page, State};

type Out = Result<Response, AppError>;

/// Без вход се виждат само точните връзки и ≈ с висока сигурност (labels::link_cert).
fn strong(r: &Row) -> bool {
    !s(r, "role").starts_with('≈') || r.get("confidence").and_then(J::as_f64).unwrap_or(0.0) >= bgosint_core::labels::STRONG
}

pub fn routes() -> Router<State> {
    Router::new()
        .route("/e/{*eid}", get(entity).post(crate::cases::entity_post))
        .route("/life/{*eid}", get(life))
        .route("/api/entity/{*eid}", get(api_entity))
        .route("/api/graph/{*eid}", get(api_graph))
        .route("/tr/{uic}", get(tr_lookup))
}

fn not_found() -> Response {
    detail(StatusCode::NOT_FOUND, "Няма такъв обект")
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn q(c: &rusqlite::Connection, sql: &str, p: impl rusqlite::Params) -> anyhow::Result<J> {
    Ok(J::from(rows(c, sql, p)?.into_iter().map(J::Object).collect::<Vec<_>>()))
}

/// Договорите с анекси на обекта; всеки получава `notices` — всичките му анекси (една заявка за показаните редове).
fn annexes(c: &rusqlite::Connection, id: &str) -> anyhow::Result<J> {
    let mut list = rows(c, "SELECT a.*, CAST(round(100.0 * (a.final / a.original - 1)) AS INTEGER) pct,
            (SELECT title FROM contracts WHERE notice = a.unp AND title IS NOT NULL LIMIT 1) title,
            'https://app.eop.bg/today/' || (SELECT tender_id FROM cais_tenders t WHERE t.unp = a.unp) url
          FROM contract_annexes a WHERE (a.winner_id = ?1 OR a.buyer_id = ?1) AND a.original > 0
          ORDER BY a.final - a.original DESC LIMIT 100", [id])?;
    let unps = J::from(list.iter().map(|r| r.get("unp").cloned().unwrap_or(J::Null)).collect::<Vec<_>>()).to_string();
    let mut by: std::collections::HashMap<(String, String), Vec<J>> = Default::default();
    for mut n in rows(c, "SELECT n.*, n.after - n.before diff, 'https://app.eop.bg/today/' || n.tender_id eop FROM annex_notices n
                  WHERE n.unp IN (SELECT value FROM json_each(?1)) ORDER BY n.published, n.notice_id", [unps])? {
        let ted = s(&n, "ted");
        if let Some(num) = ted.split("TED:NOTICE:").nth(1).and_then(|r| r.split(':').next()) {
            n.insert("pdf".into(), format!("https://ted.europa.eu/bg/notice/{num}/pdf").into());
        }
        by.entry((s(&n, "unp").into(), s(&n, "contract_no").into())).or_default().push(J::Object(n));
    }
    for r in &mut list {
        let n = by.remove(&(s(r, "unp").into(), s(r, "contract_no").into())).unwrap_or_default();
        r.insert("notices".into(), n.into());
    }
    Ok(J::from(list.into_iter().map(J::Object).collect::<Vec<_>>()))
}

/// Към датата на всеки спечелен договор: кои лица са собственици/управа (начало '' = неизвестно) и длъжността им тогава.
fn at_date(c: &rusqlite::Connection, id: &str) -> anyhow::Result<J> {
    use bgosint_core::procurement::{post_on, posts, HELD_ROLE};
    let mut by = Map::new();
    for r in rows(
        c,
        &format!(
            "SELECT c.id k, l.src id, e.name, l.role, min(l.since) since,
               (SELECT group_concat(DISTINCT p.post) FROM {} WHERE m.dst = l.src AND {}) post
             FROM contracts c JOIN links l ON l.dst = c.winner_id AND {HELD_ROLE} AND l.since <= c.date AND (l.until IS NULL OR l.until > c.date)
             JOIN entities e ON e.id = l.src
             WHERE c.winner_id = ? AND c.date != '' GROUP BY c.id, l.src, l.role ORDER BY min(l.since) = '', e.name",
            posts("JOIN"),
            post_on("c.date")
        ),
        [id],
    )? {
        let k = s(&r, "k").to_string();
        by.entry(k).or_insert_with(|| J::Array(vec![])).as_array_mut().map(|a| a.push(J::Object(r)));
    }
    Ok(J::Object(by))
}

fn one(c: &rusqlite::Connection, sql: &str, p: impl rusqlite::Params) -> anyhow::Result<J> {
    Ok(rows(c, sql, p)?.into_iter().next().map_or(J::Null, J::Object))
}

fn sum(v: &J, k: &str) -> f64 {
    v.as_array().map_or(0.0, |a| a.iter().filter_map(J::as_object).map(|r| f(r, k)).sum())
}

async fn entity(S(st): S<State>, Path(eid): Path<String>, p: Page) -> Out {
    let anon = p.anon();
    let (refreshed, fin) = (p.opt("refreshed"), p.opt("fin"));
    let id = eid.clone();
    let found = db(&st, move |c| {
        let Some(e) = graph::entities(c, std::slice::from_ref(&id))?.shift_remove(&id) else { return Ok(None) };
        let mut x = Map::new();
        let id = id.as_str();
        x.insert("e".into(), J::Object(e));
        x.insert(
            "rows".into(),
            q(c, "SELECT l.*, s.name src_name, s.kind src_kind, t.name dst_name, t.kind dst_kind FROM links l
                  JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst
                  WHERE l.src = ?1 OR l.dst = ?1 ORDER BY l.until IS NOT NULL, l.since DESC", [id])?,
        );
        x.insert("flags".into(), q(c, "SELECT * FROM flags WHERE entity_id=? ORDER BY weight DESC", [id])?);
        x.insert("rates".into(), q(c, "SELECT * FROM flag_rates WHERE entity_id=?", [id])?);
        x.insert("tags".into(), q(c, "SELECT * FROM tags WHERE entity_id=?", [id])?);
        x.insert("events".into(), q(c, "SELECT * FROM events WHERE entity_id=? ORDER BY date DESC, rowid DESC LIMIT 300", [id])?);
        x.insert("won".into(), q(c, "SELECT * FROM contracts WHERE winner_id=? ORDER BY date DESC", [id])?);
        x.insert("at_date".into(), at_date(c, id)?);
        x.insert("bought".into(), q(c, "SELECT * FROM contracts WHERE buyer_id=? ORDER BY date DESC LIMIT 300", [id])?);
        x.insert("annexes".into(), annexes(c, id)?);
        x.insert("concessions".into(), q(c, "SELECT * FROM concessions WHERE company_id=? ORDER BY opened DESC", [id])?);
        x.insert("eu".into(),q(c, "SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY start DESC", [id])?);
        x.insert(
            "donated".into(),
            q(c, "SELECT d.* FROM donations d WHERE d.donor_id=?1 OR d.party_id=?1 OR d.donor_id IN
                  (SELECT src FROM links WHERE dst=?1 AND role LIKE '≈%') ORDER BY date DESC LIMIT 500", [id])?,
        );
        x.insert("ring".into(), one(c, "SELECT ri.* FROM rings r JOIN ring_info ri USING(ring_id) WHERE r.entity_id=?", [id])?);
        x.insert("broker".into(), one(c, "SELECT * FROM brokers WHERE entity_id=? ORDER BY score DESC LIMIT 1", [id])?);
        x.insert(
            "suppliers".into(),
            q(c, "SELECT winner_id, winner_name, count(*) n, sum(value) v, coalesce(sum(bids = 1), 0) single
                  FROM contracts WHERE buyer_id=? GROUP BY winner_id ORDER BY v DESC LIMIT 15", [id])?,
        );
        x.insert(
            "bids".into(),
            q(c, "SELECT t.notice, t.won, c.date, c.buyer_name, c.title, c.url, c.winner_name,
                    (SELECT count(*) FROM tenders x WHERE x.notice = t.notice) n
                  FROM tenders t LEFT JOIN contracts c ON c.notice = t.notice AND c.id LIKE '%#0'
                  WHERE t.bidder_id=? ORDER BY c.date DESC LIMIT 300", [id])?,
        );
        let watched = c.query_row("SELECT 1 FROM watch WHERE entity_id=?", [id], |_| Ok(())).optional()?.is_some();
        x.insert("watched".into(), watched.into());
        x.insert("cases".into(), q(c, "SELECT * FROM cases ORDER BY id DESC", [])?);
        x.insert("in_cases".into(), q(c, "SELECT c.* FROM case_items i JOIN cases c ON c.id=i.case_id WHERE i.entity_id=?", [id])?);
        // плъзгачът започва от най-ранната връзка на самия обект (по индекс, не по всички връзки)
        let years: Option<String> = c.query_row(
            "SELECT min(y) FROM (SELECT min(substr(since,1,4)) y FROM links WHERE src=?1 AND since != ''
               UNION ALL SELECT min(substr(since,1,4)) FROM links WHERE dst=?1 AND since != '')",
            [id],
            |r| r.get(0),
        )?;
        x.insert("years".into(), years.filter(|y| !y.is_empty()).unwrap_or_else(|| "2021".into()).into());
        // ключовите числа: като изпълнител и като възложител
        let facts = one(
            c,
            "SELECT w.n won_n, w.v won_v, w.buyers won_buyers, w.single won_single, w.known won_known,
                    b.n bought_n, b.v bought_v, b.suppliers bought_suppliers, b.top bought_top
             FROM (SELECT count(*) n, coalesce(sum(value), 0) v, count(DISTINCT buyer_id) buyers,
                          coalesce(sum(bids = 1), 0) single, count(bids) known FROM contracts WHERE winner_id = ?1 AND buyer_id IS NOT winner_id) w,
                  (SELECT count(*) n, coalesce(sum(value), 0) v, count(DISTINCT winner_id) suppliers,
                          (SELECT coalesce(max(s), 0) FROM (SELECT sum(value) s FROM contracts WHERE buyer_id = ?1 GROUP BY winner_id)) top
                   FROM contracts WHERE buyer_id = ?1 AND winner_id IS NOT buyer_id) b",
            [id],
        )?;
        x.insert("facts".into(), facts);
        if id.starts_with("kpk:") {
            x.insert("kpk_changes".into(), declarations::changes(c, Filter::Official(id))?.into());
            x.insert("kpk_years".into(), declarations::timeline(c, id)?);
        } else if id.starts_with("c:") || id.starts_with("decl:") {
            x.insert("kpk_changes".into(), declarations::changes(c, Filter::Company(id))?.into());
            let (years, changes) = graph::timeline(c, id, &today())?;
            x.insert("tr_years".into(), years);
            x.insert("tr_changes".into(), changes);
        }
        let fin = if id.starts_with("c:") { financials::rows_for(c, id)? } else { vec![] };
        x.insert("financials".into(), fin.into());
        x.insert(
            "positions".into(),
            q(c, "SELECT p.*, e.name FROM positions p JOIN entities e ON e.id = p.entity_id
                  WHERE p.entity_id = ?1 OR p.entity_id IN (SELECT src FROM links WHERE dst = ?1
                  AND role LIKE '≈%' AND confidence >= 60) ORDER BY p.start", [id])?,
        );
        // други лица със същото име (по нормализираното име): връзките по име може да са на различни хора
        let same = "FROM entities WHERE kind = 'person' AND id != ?1 AND name_norm = (SELECT name_norm FROM entities WHERE id = ?1) AND name_norm != ''";
        x.insert("namesakes".into(), q(c, &format!("SELECT id, name, source {same} LIMIT 5"), [id])?);
        x.insert("namesake_n".into(), c.query_row(&format!("SELECT count(*) {same}"), [id], |r| r.get::<_, i64>(0))?.into());
        x.insert("src_meta".into(), J::Object(bgosint_core::db::get_meta(c)?));
        // решенията за ≈ съвпаденията: само за журналисти (анонимните не виждат ≈ редове)
        let decisions = if anon { vec![] } else { rows(c, "SELECT ext_id, tr_id, status FROM match_decisions", [])? };
        Ok(Some((x, decisions)))
    })
    .await?;
    let Some((mut x, decisions)) = found else { return Ok(not_found()) };
    let meta = x.remove("src_meta").and_then(|m| if let J::Object(m) = m { Some(m) } else { None }).unwrap_or_default();
    for k in ["tags", "events", "positions"] {
        sources::annotate(&mut x[k], &meta, |r| sources::eik_of(s(r, "entity_id")));
    }
    sources::annotate(&mut x["rows"], &meta, |r| sources::eik_of(if s(r, "dst").starts_with("c:") { s(r, "dst") } else { s(r, "src") }));
    x["e"]["si"] = sources::info(&s(x["e"].as_object().unwrap(), "source"), &sources::eik_of(&eid), &meta);
    if anon {
        let keep = |k: &str, pred: &dyn Fn(&Row) -> bool| -> J {
            x[k].as_array().map_or(J::Array(vec![]), |a| a.iter().filter(|r| r.as_object().is_some_and(pred)).cloned().collect())
        };
        let links = keep("rows", &|r| strong(r));
        let positions = keep("positions", &|r| s(r, "entity_id") == eid);
        let donated = keep("donated", &|r| s(r, "donor_id") == eid || s(r, "party_id") == eid);
        let kpk: Vec<J> = x
            .get("kpk_changes")
            .and_then(J::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|mut k| {
                if let Some(owners) = k["owners"].as_array_mut() {
                    owners.iter_mut().for_each(|o| o["relative"] = false.into());
                }
                k["relative"] = json!([]);
                k
            })
            .collect();
        for (k, v) in [
            ("cases", json!([])), ("in_cases", json!([])),
            ("rows", links), ("positions", positions), ("donated", donated), ("kpk_changes", kpk.into()),
        ] {
            x.insert(k.into(), v);
        }
    }
    let won_total = sum(&x["won"], "value");
    let eu_total = sum(&x["eu"], "eu_budget");
    let bought_total = sum(&x["suppliers"], "v");
    x.insert("avg".into(), averages(&st).await?);
    x.insert("won_total".into(), won_total.into());
    x.insert("eu_total".into(), eu_total.into());
    x.insert("bought_total".into(), bought_total.into());
    x.insert("refreshed".into(), refreshed.into());
    x.insert("fin".into(), fin.into());
    let decisions: Value = decisions
        .iter()
        .map(|r| (Value::from(vec![Value::from(s(r, "ext_id")), Value::from(s(r, "tr_id"))]), Value::from(s(r, "status"))))
        .collect();
    render(&st, &p, "entity.html", context! { decisions, ..Value::from_serialize(&x) })
}

/// Средните за сравнение: дял поръчки с една оферта и дял на най-големия доставчик при възложител (от 3 поръчки).
pub fn averages_data(c: &rusqlite::Connection) -> anyhow::Result<J> {
    let single: f64 = c.query_row("SELECT coalesce(avg(bids = 1), 0) FROM contracts WHERE bids IS NOT NULL", [], |r| r.get(0))?;
    let top: f64 = c.query_row(
        "SELECT coalesce(avg(top / v), 0) FROM (SELECT buyer_id, sum(value) v, count(*) n FROM contracts WHERE buyer_id IS NOT NULL GROUP BY buyer_id) b
         JOIN (SELECT buyer_id, max(s) top FROM (SELECT buyer_id, sum(value) s FROM contracts WHERE buyer_id IS NOT NULL GROUP BY buyer_id, winner_id)
               GROUP BY buyer_id) t USING (buyer_id) WHERE n >= 3 AND v > 0",
        [],
        |r| r.get(0),
    )?;
    Ok(json!({"single": single, "top": top}))
}

async fn averages(st: &State) -> Result<J, AppError> {
    if let Some(v) = st.cached("averages") {
        return Ok(v);
    }
    let v = db(st, averages_data).await?;
    st.store("averages".into(), v.clone());
    Ok(v)
}

/// „Живот на фирмата“: зарежда се чак при отваряне на таба, по 50 събития на страница.
async fn life(S(st): S<State>, Path(eid): Path<String>, p: Page) -> Out {
    let page = param!(p.page());
    let anon = p.anon();
    let key = format!("life|{eid}|{anon}");
    let facts = match st.cached(&key) {
        Some(v) => v,
        None => {
            let v = db(&st, move |c| {
                let mut links = rows(
                    c,
                    "SELECT l.*, s.name src_name, t.name dst_name FROM links l
                     JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst WHERE l.src = ?1 OR l.dst = ?1",
                    [&eid],
                )?;
                if anon {
                    links.retain(strong);
                }
                let mut others: Vec<String> =
                    links.iter().flat_map(|r| [s(r, "src"), s(r, "dst")]).filter(|x| *x != eid).map(String::from).collect();
                others.sort();
                others.dedup();
                let ids: Vec<String> = std::iter::once(eid.clone()).chain(others).collect();
                let rep = report::build(c, &ids, &links)?;
                let facts: Vec<J> = rep["facts"].as_array().into_iter().flatten().filter(|f| f["kind"] == "fact").cloned().collect();
                Ok(J::from(facts))
            })
            .await?;
            st.store(key, v.clone());
            v
        }
    };
    let all = facts.as_array().cloned().unwrap_or_default();
    let size = 50usize;
    let start = ((page - 1) as usize).saturating_mul(size).min(all.len());
    let end = (start + size).min(all.len());
    let shown = all[start..end].to_vec();
    let more = all.len() > page as usize * size;
    render(&st, &p, "life.html", context! { facts => Value::from_serialize(&shown), page, total => all.len(), more })
}

async fn api_entity(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let found = db(&st, move |c| {
        let Some(mut e) = graph::entities(c, std::slice::from_ref(&eid))?.shift_remove(&eid) else { return Ok(None) };
        let flags = q(c, "SELECT code, detail, weight FROM flags WHERE entity_id=?", [&eid])?;
        let n: i64 = c.query_row("SELECT count(*) FROM links WHERE src=?1 OR dst=?1", [&eid], |r| r.get(0))?;
        e.insert("flags".into(), flags);
        e.insert("links".into(), n.into());
        Ok(Some(e))
    })
    .await?;
    let Some(e) = found else { return Ok(not_found()) };
    Ok(Json(e).into_response())
}

pub fn parse_date(s: &str) -> Result<Option<String>, Response> {
    if s.is_empty() {
        return Ok(None);
    }
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map(|d| Some(d.format("%Y-%m-%d").to_string()))
        .map_err(|_| detail(StatusCode::BAD_REQUEST, "Датата трябва да е във формат ГГГГ-ММ-ДД"))
}

pub fn parse_groups(s: &str) -> Vec<&'static str> {
    let gs: Vec<&'static str> = s.split(',').filter_map(|g| GROUPS.iter().find(|x| **x == g).copied()).collect();
    if gs.is_empty() { DEFAULT_GROUPS.to_vec() } else { gs }
}

async fn api_graph(S(st): S<State>, Path(eid): Path<String>, p: Page) -> Out {
    let depth = param!(p.int("depth", 1, 1, 3)) as usize;
    let date = param!(parse_date(&p.str("date")));
    let gs = parse_groups(&p.str("groups"));
    let eid_root = eid.clone();
    let anon = p.anon();
    let (mut elements, truncated) = db(&st, move |c| {
        let g = graph::subgraph(c, std::slice::from_ref(&eid), depth, date.as_deref(), &gs, 350)?;
        Ok((graph::to_cy(&g.entities, &g.edges, &[eid.as_str()]), g.truncated))
    })
    .await?;
    if anon {
        // без вход: само ≈ връзки с висока сигурност; възлите, останали без връзка, също се махат
        elements.retain(|el| !el["data"]["source"].is_string() || matches!(el["data"]["cert"].as_str(), None | Some("exact" | "confirmed" | "high")));
        let linked: std::collections::HashSet<String> = elements
            .iter()
            .filter(|el| el["data"]["source"].is_string())
            .flat_map(|el| [el["data"]["source"].as_str().unwrap_or("").to_string(), el["data"]["target"].as_str().unwrap_or("").to_string()])
            .collect();
        elements.retain(|el| el["data"]["source"].is_string() || linked.contains(el["data"]["id"].as_str().unwrap_or("")) || el["data"]["id"] == eid_root);
    }
    Ok(Json(json!({"elements": elements, "truncated": truncated})).into_response())
}

/// зареждания от портала на ТР на адрес за час (пази портала от злоупотреба)
const TR_PER_HOUR: usize = 30;

/// Фирма, която я няма в изтеглените данни (там са само фирмите с промени от 2021 г.): зарежда се от портала на ТР.
async fn tr_lookup(S(st): S<State>, Path(uic): Path<String>, p: Page) -> Out {
    if !(uic.len() == 9 || uic.len() == 13) || !uic.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(detail(StatusCode::BAD_REQUEST, "ЕИК е 9 или 13 цифри"));
    }
    let cid = format!("c:{uic}");
    let known = {
        let cid = cid.clone();
        db(&st, move |c| Ok(c.query_row("SELECT 1 FROM entities WHERE id=?", [&cid], |_| Ok(())).optional()?.is_some())).await?
    };
    if known {
        return Ok(Redirect::to(&format!("/e/{cid}")).into_response());
    }
    {
        let mut l = st.tr_lookups.lock().unwrap_or_else(|e| e.into_inner());
        let list = l.entry(p.ip).or_default();
        list.retain(|t| t.elapsed() < Duration::from_secs(3600));
        list.push(Instant::now());
        if list.len() > TR_PER_HOUR {
            return Ok(detail(StatusCode::TOO_MANY_REQUESTS, "Твърде много заявки към Търговския регистър. Опитайте след час."));
        }
    }
    let u = uic.clone();
    let data = match tokio::task::spawn_blocking(move || bgosint_ingest::tr_portal::fetch(&u)).await? {
        Ok(d) => d,
        // мрежова грешка: показваме я, не я крием
        Err(e) => return Ok(detail(StatusCode::BAD_GATEWAY, format!("Порталът на Агенцията по вписванията не отговори: {e}"))),
    };
    let Some(data) = data else {
        return Ok(detail(
            StatusCode::NOT_FOUND,
            format!("ЕИК {uic} не е вписан в Търговския регистър (общини, болници и училища са само в БУЛСТАТ)"),
        ));
    };
    let u = uic.clone();
    db(&st, move |c| bgosint_ingest::tr_portal::apply(c, &u, &data)).await?;
    Ok(Redirect::to(&format!("/e/c:{uic}?refreshed=new")).into_response())
}

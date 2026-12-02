//! Списъчни страници: търсене, поръчки, възложители, еврофондове, източници.
use axum::extract::State as S;
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::get;
use axum::Router;
use bgosint_core::db::{get_meta, search};
use bgosint_core::rows;
use bgosint_core::util::s;
use minijinja::{context, Value};
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlV;
use serde_json::json;

use crate::{db, render, AppError, Page, State};

pub fn routes() -> Router<State> {
    Router::new()
        .route("/login", get(login))
        .route("/search", get(search_page))
        .route("/api/search", get(api_search))
        .route("/contracts", get(contracts))
        .route("/buyers", get(buyers))
        .route("/eufunds", get(eufunds))
        .route("/sources", get(sources))
}

/// Резултатът на страница: готов отговор или грешка в параметрите (422).
type Out = Result<Response, AppError>;

macro_rules! param {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return Ok(r),
        }
    };
}

/// До тук се стига само след успешен вход.
async fn login() -> Redirect {
    Redirect::to("/")
}

async fn search_page(S(st): S<State>, p: Page) -> Out {
    let (q, kind) = (p.str("q"), p.str("kind"));
    let results = if q.trim().is_empty() {
        vec![]
    } else {
        let (q, kind) = (q.clone(), kind.clone());
        db(&st, move |c| match kind.as_str() {
            "address" => by_address(c, &q),
            "roles" => people_companies(c, &q),
            k => search(c, &q, 200, Some(k).filter(|k| !k.is_empty())),
        })
        .await?
    };
    render(&st, &p, "search.html", context! { q, kind, results })
}

/// Фирмите на адрес: всяка дума от заявката трябва да е в нормализирания адрес (населено място, улица, номер).
fn by_address(c: &rusqlite::Connection, q: &str) -> anyhow::Result<Vec<bgosint_core::Row>> {
    let words: Vec<String> = bgosint_core::norm(q).split_whitespace().map(|w| format!("%{w}%")).collect();
    if words.is_empty() {
        return Ok(vec![]);
    }
    let cond = vec!["address_key LIKE ?"; words.len()].join(" AND ");
    rows(
        c,
        &format!(
            "SELECT e.*, (SELECT coalesce(sum(weight), 0) FROM flags f WHERE f.entity_id = e.id) score FROM entities e
             WHERE kind = 'company' AND {cond} ORDER BY score DESC, e.name LIMIT 200"
        ),
        params_from_iter(words),
    )
}

/// Лицата с това име и фирмите, в които са (или са били) собственици или в управата.
fn people_companies(c: &rusqlite::Connection, q: &str) -> anyhow::Result<Vec<bgosint_core::Row>> {
    let mut people = search(c, q, 40, Some("person"))?;
    for p in &mut people {
        let firms = rows(
            c,
            "SELECT l.dst id, e.name, l.role, l.since, l.until,
               (SELECT coalesce(sum(weight), 0) FROM flags f WHERE f.entity_id = l.dst) score
             FROM links l JOIN entities e ON e.id = l.dst
             WHERE l.src = ? AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%' AND l.role != 'изпълнител по поръчка'
             ORDER BY l.until IS NOT NULL, l.since DESC LIMIT 30",
            [s(p, "id")],
        )?;
        p.insert("companies".into(), serde_json::Value::from(firms.into_iter().map(serde_json::Value::Object).collect::<Vec<_>>()));
    }
    people.retain(|p| p["companies"].as_array().is_some_and(|a| !a.is_empty()));
    Ok(people)
}

async fn api_search(S(st): S<State>, p: Page) -> Out {
    let q = p.str("q");
    let found = db(&st, move |c| search(c, &q, 15, None)).await?;
    let out: Vec<_> = found
        .iter()
        .map(|r| {
            let score = r.get("score").cloned().unwrap_or(json!(0));
            json!({"id": r["id"], "name": r["name"], "kind": r["kind"], "score": score})
        })
        .collect();
    Ok(Json(out).into_response())
}

/// Филтър „съдържа“ по няколко колони или точно по ЕИК (както в app.py).
fn text_filter(sql: &mut String, args: &mut Vec<SqlV>, q: &str, cols: &[&str], id_col: &str) {
    if q.is_empty() {
        return;
    }
    let likes: Vec<String> = cols.iter().map(|c| format!("{c} LIKE ?")).collect();
    *sql += &format!(" AND ({} OR {id_col} = ?)", likes.join(" OR "));
    args.extend(cols.iter().map(|_| SqlV::Text(format!("%{q}%"))));
    args.push(SqlV::Text(format!("c:{}", q.trim())));
}

async fn contracts(S(st): S<State>, p: Page) -> Out {
    let q = p.str("q");
    let single = param!(p.bool("single"));
    let flagged = param!(p.bool("flagged"));
    let min_value = param!(p.float("min_value"));
    let page = param!(p.page());
    let mut sql = String::from(
        "SELECT c.*, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=c.winner_id) score FROM contracts c WHERE 1",
    );
    let mut args: Vec<SqlV> = vec![];
    text_filter(&mut sql, &mut args, &q, &["c.buyer_name", "c.winner_name", "c.title"], "c.winner_id");
    if single {
        sql += " AND c.bids = 1";
    }
    if flagged {
        sql += " AND c.winner_id IN (SELECT entity_id FROM flags)";
    }
    if min_value != 0.0 {
        sql += " AND c.value >= ?";
        args.push(SqlV::Real(min_value));
    }
    let (total, found) = db(&st, move |c| {
        let total: (i64, f64) = c.query_row(
            &format!("SELECT count(*), coalesce(sum(value),0) FROM ({sql})"),
            params_from_iter(&args),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        args.push(SqlV::Integer((page - 1) * 100));
        Ok((total, rows(c, &format!("{sql} ORDER BY c.value DESC LIMIT 100 OFFSET ?"), params_from_iter(&args))?))
    })
    .await?;
    let total = vec![Value::from(total.0), Value::from(total.1)];
    render(&st, &p, "contracts.html", context! { rows => found, total, q, single, flagged, min_value, page })
}

async fn buyers(S(st): S<State>, p: Page) -> Out {
    let q = p.str("q");
    let (filter, args) = if q.is_empty() { ("", vec![]) } else { (" AND buyer_name LIKE ?", vec![format!("%{q}%")]) };
    let sql = BUYERS_SQL.replace(" GROUP BY", &format!("{filter} GROUP BY"));
    let found = crate::journalist::cached(&st, format!("buyers|{q}"), move |c| Ok(serde_json::Value::from(rows(c, &sql, params_from_iter(&args))?))).await?;
    render(&st, &p, "buyers.html", context! { rows => Value::from_serialize(&found), q })
}

async fn eufunds(S(st): S<State>, p: Page) -> Out {
    let (q, period) = (p.str("q"), p.str("period"));
    let flagged = param!(p.bool("flagged"));
    let page = param!(p.page());
    let mut sql = String::from(
        "SELECT p.*, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=p.beneficiary_id) score FROM eu_projects p WHERE 1",
    );
    let mut args: Vec<SqlV> = vec![];
    text_filter(&mut sql, &mut args, &q, &["p.beneficiary_name", "p.name", "p.programme"], "p.beneficiary_id");
    if flagged {
        sql += " AND p.beneficiary_id IN (SELECT entity_id FROM flags)";
    }
    if !period.is_empty() {
        sql += " AND p.period = ?";
        args.push(SqlV::Text(period.clone()));
    }
    let (total, found, top) = db(&st, move |c| {
        let total: (i64, f64) = c.query_row(
            &format!("SELECT count(*), coalesce(sum(eu_budget), 0) FROM ({sql})"),
            params_from_iter(&args),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        args.push(SqlV::Integer((page - 1) * 100));
        let found = rows(c, &format!("{sql} ORDER BY p.eu_budget DESC LIMIT 100 OFFSET ?"), params_from_iter(&args))?;
        let top = rows(
            c,
            "SELECT beneficiary_id, beneficiary_name, count(*) n, sum(eu_budget) total,
               (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=beneficiary_id) score
             FROM eu_projects WHERE beneficiary_id LIKE 'c:%' GROUP BY beneficiary_id ORDER BY total DESC LIMIT 15",
            [],
        )?;
        Ok((total, found, top))
    })
    .await?;
    let total = vec![Value::from(total.0), Value::from(total.1)];
    render(&st, &p, "eufunds.html", context! { rows => found, total, q, flagged, period, page, top })
}

async fn sources(S(st): S<State>, p: Page) -> Out {
    let meta = db(&st, get_meta).await?;
    let counts = crate::journalist::cached(&st, "source_counts".into(), source_counts).await?;
    let counts = counts.as_object().cloned().unwrap_or_default();
    let tr_files = meta.get("tr_imported").and_then(|v| v.as_str()).unwrap_or("").split(',').filter(|x| !x.is_empty()).count();
    let fresh = crate::sources::freshness(&meta, chrono::Local::now().date_naive());
    let mut bars: Vec<(String, i64)> = Vec::new();
    for (k, n) in &counts {
        let k = k.trim_end_matches([',', ':']).to_string();
        let n = n.as_i64().unwrap_or(0);
        match bars.iter_mut().find(|b| b.0 == k) {
            Some(b) => b.1 += n,
            None => bars.push((k, n)),
        }
    }
    bars.sort_by_key(|b| std::cmp::Reverse(b.1));
    let max = bars.first().map_or(1, |b| b.1.max(1));
    let bars: Vec<_> = bars.into_iter().map(|(k, n)| json!({"name": k, "n": n, "pct": (n * 100 / max).max(1)})).collect();
    render(&st, &p, "sources.html", context! { meta, counts, tr_files, fresh, bars })
}

pub(crate) use param;

/// Брой връзки по източник: обхожда всички връзки (милиони), затова е в кеша и се смята на заден фон.
pub fn source_counts(c: &rusqlite::Connection) -> anyhow::Result<serde_json::Value> {
    Ok(rows(c, "SELECT substr(source, 1, instr(source || ' ', ' ') - 1) s, count(*) n FROM links GROUP BY s", [])?
        .into_iter()
        .map(|r| (s(&r, "s").to_string(), r["n"].clone()))
        .collect::<serde_json::Map<_, _>>()
        .into())
}

/// Възложителите по обща стойност (без филтър: смята се и на заден фон в journalist::precompute).
pub const BUYERS_SQL: &str = "SELECT buyer_id, buyer_name, count(*) n, sum(value) v, coalesce(avg(bids = 1), 0) single_rate,
       count(DISTINCT winner_id) suppliers,
       (SELECT max(s) FROM (SELECT sum(value) s FROM contracts c2 WHERE c2.buyer_id = c.buyer_id GROUP BY winner_id)) top
     FROM contracts c WHERE buyer_id IS NOT NULL GROUP BY buyer_id HAVING n >= 3 ORDER BY v DESC LIMIT 300";

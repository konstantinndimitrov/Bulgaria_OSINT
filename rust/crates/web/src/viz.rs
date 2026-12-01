//! Данни за графиките на профила (static/charts.js): потоците на парите, поръчките под прага, кой печели кога.
use std::collections::{BTreeMap, HashMap};

use axum::extract::{Path, State as S};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use bgosint_core::rows;
use bgosint_core::schemes::thresholds_eur;
use bgosint_core::util::{f, s};
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value as J};

use crate::{db, AppError, State};

type Out = Result<Response, AppError>;
const TOP: usize = 7; // контрагенти поотделно; останалите са един поток „още N“
const RIVALS: i64 = 5; // най-честите съперници в таймлайна
const MAX_NOTICES: i64 = 120;

pub fn routes() -> Router<State> {
    Router::new()
        .route("/api/flows/{*eid}", get(flows))
        .route("/api/split/{*eid}", get(split))
        .route("/api/rotation/{*eid}", get(rotation))
}

/// Контрагентите по сума: първите TOP поотделно и „още N“.
fn side(c: &Connection, sql: &str, eid: &str) -> anyhow::Result<J> {
    let all = rows(c, sql, [eid])?;
    let top: Vec<J> = all
        .iter()
        .take(TOP)
        .map(|r| json!({"id": r["id"], "name": r["name"], "v": f(r, "v"), "n": r["n"], "single": r["single"]}))
        .collect();
    let rest = &all[all.len().min(TOP)..];
    let other = (!rest.is_empty()).then(|| {
        json!({"k": rest.len(), "v": rest.iter().map(|r| f(r, "v")).sum::<f64>(), "n": rest.iter().map(|r| f(r, "n")).sum::<f64>()})
    });
    Ok(json!({"top": top, "other": other}))
}

/// Кой плаща на обекта (възложители) и на кого плаща той (изпълнители) – публични данни за поръчките.
async fn flows(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let out = db(&st, move |c| {
        let name: Option<String> = c.query_row("SELECT name FROM entities WHERE id=?", [&eid], |r| r.get(0)).ok();
        let q = |by: &str, other: &str| {
            format!(
                "SELECT {other}_id id, {other}_name name, count(*) n, sum(value) v, coalesce(sum(bids = 1), 0) single
                 FROM contracts WHERE {by}_id = ? GROUP BY {other}_id ORDER BY v DESC"
            )
        };
        Ok(json!({"id": eid, "name": name, "in": side(c, &q("winner", "buyer"), &eid)?, "out": side(c, &q("buyer", "winner"), &eid)?}))
    })
    .await?;
    Ok(Json(out).into_response())
}

/// Поръчките на изпълнителя спрямо праговете по ЗОП (само за журналисти: това е сигнал, не факт).
async fn split(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let out = db(&st, move |c| {
        let found = rows(
            c,
            "SELECT date, value v, buyer_id, buyer_name, title, notice FROM public_contracts
             WHERE winner_id = ? AND value > 0 AND date != '' AND id NOT LIKE 'isun:%' ORDER BY date",
            [&eid],
        )?;
        let max = found.iter().map(|r| f(r, "v")).fold(0.0, f64::max);
        let all = thresholds_eur();
        // праговете до първия над най-голямата поръчка (по-горните само разтеглят скалата)
        let cut = all.iter().position(|t| *t >= max).map_or(all.len(), |i| i + 1);
        let limits = &all[..cut.max(1)];
        let contracts: Vec<J> = found
            .iter()
            .filter(|r| f(r, "v") <= limits[limits.len() - 1] * 1.15)
            .map(|r| {
                let v = f(r, "v");
                let near = limits.iter().find(|t| 0.85 * **t <= v && v <= **t * 1.001);
                json!({"date": r["date"], "v": v, "buyer_id": r["buyer_id"], "buyer": r["buyer_name"], "title": r["title"], "near": near})
            })
            .collect();
        Ok(json!({"thresholds": limits, "contracts": contracts}))
    })
    .await?;
    Ok(Json(out).into_response())
}

/// Общите процедури с най-честите съперници: кой участва и кой печели (само за журналисти).
async fn rotation(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let out = db(&st, move |c| {
        let rivals = rows(
            c,
            "SELECT b.bidder_id id, max(b.bidder_name) name, count(*) n FROM tenders a JOIN tenders b
               ON a.notice = b.notice AND b.bidder_id != a.bidder_id
             WHERE a.bidder_id = ? GROUP BY b.bidder_id HAVING n >= 2 ORDER BY n DESC LIMIT ?",
            rusqlite::params![eid, RIVALS],
        )?;
        let me: Option<String> = c.query_row("SELECT name FROM entities WHERE id=?", [&eid], |r| r.get(0)).ok();
        let mut ids = vec![eid.clone()];
        ids.extend(rivals.iter().map(|r| s(r, "id").to_string()));
        let qm = vec!["?"; ids.len()].join(",");
        let mut args = vec![eid.clone()];
        args.extend(ids.iter().cloned());
        let found = rows(
            c,
            &format!(
                "SELECT t.notice, t.bidder_id, t.won,
                   (SELECT min(date) FROM contracts k WHERE k.notice = t.notice) date,
                   (SELECT title FROM contracts k WHERE k.notice = t.notice LIMIT 1) title,
                   (SELECT buyer_name FROM contracts k WHERE k.notice = t.notice LIMIT 1) buyer
                 FROM tenders t WHERE t.notice IN (SELECT notice FROM tenders WHERE bidder_id = ?) AND t.bidder_id IN ({qm})"
            ),
            params_from_iter(&args),
        )?;
        // процедура -> участниците от редовете (поне двама, иначе не показва съперничество)
        let mut by: BTreeMap<String, (J, J, J, Vec<J>)> = BTreeMap::new();
        for r in &found {
            let e = by.entry(s(r, "notice").to_string()).or_insert_with(|| (r["date"].clone(), r["title"].clone(), r["buyer"].clone(), vec![]));
            e.3.push(json!({"id": r["bidder_id"], "won": f(r, "won") != 0.0}));
        }
        let mut notices: Vec<J> = by
            .into_iter()
            .filter(|(_, x)| x.3.len() >= 2)
            .map(|(n, (date, title, buyer, bids))| json!({"notice": n, "date": date, "title": title, "buyer": buyer, "bids": bids}))
            .collect();
        notices.sort_by(|a, b| a["date"].as_str().unwrap_or("9999").cmp(b["date"].as_str().unwrap_or("9999")));
        let skip = notices.len().saturating_sub(MAX_NOTICES as usize); // най-новите
        let notices: Vec<J> = notices.into_iter().skip(skip).collect();
        let wins: HashMap<String, usize> = notices
            .iter()
            .flat_map(|n| n["bids"].as_array().cloned().unwrap_or_default())
            .filter(|b| b["won"] == true)
            .fold(HashMap::new(), |mut m, b| {
                *m.entry(b["id"].as_str().unwrap_or("").to_string()).or_default() += 1;
                m
            });
        let mut lanes = vec![json!({"id": eid, "name": me, "shared": notices.len(), "wins": wins.get(&eid).copied().unwrap_or(0)})];
        lanes.extend(rivals.iter().map(|r| json!({"id": r["id"], "name": r["name"], "shared": r["n"], "wins": wins.get(s(r, "id")).copied().unwrap_or(0)})));
        Ok(json!({"lanes": lanes, "notices": notices, "skipped": skip}))
    })
    .await?;
    Ok(Json(out).into_response())
}

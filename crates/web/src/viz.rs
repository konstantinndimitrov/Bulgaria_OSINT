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
const HEAT: usize = 15; // доставчици в топлинната карта
const RIVALS: i64 = 5; // най-честите съперници в таймлайна
const MAX_NOTICES: i64 = 120;

pub fn routes() -> Router<State> {
    Router::new()
        .route("/api/flows/{*eid}", get(flows))
        .route("/api/heatmap/{*eid}", get(heatmap))
        .route("/api/split/{*eid}", get(split))
        .route("/api/rotation/{*eid}", get(rotation))
        .route("/api/months", get(months))
        .route("/api/timeline/{*eid}", get(timeline))
        .route("/api/history/{*eid}", get(history))
}

/// Всички роли на обекта във времето (без ≈ хипотезите и поръчките): с кого, от кога до кога; длъжностите му;
/// датите на спечелените поръчки (за фирма).
async fn history(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let out = db(&st, move |c| {
        let cond = "l.role NOT LIKE '≈%' AND l.role != 'изпълнител по поръчка'";
        let mut roles = rows(
            c,
            &format!(
                "SELECT * FROM (SELECT l.dst id, e.name, l.role, l.since, l.until FROM links l JOIN entities e ON e.id = l.dst WHERE l.src = ?1 AND {cond}
                 UNION ALL SELECT l.src, e.name, l.role, l.since, l.until FROM links l JOIN entities e ON e.id = l.src WHERE l.dst = ?1 AND {cond}
                 UNION ALL SELECT NULL, '', post, start, end FROM positions WHERE entity_id = ?1)
                 ORDER BY since = '', since, role LIMIT 3000"
            ),
            [&eid],
        )?;
        for r in &mut roles {
            let g = if r["id"].is_null() { "post" } else { bgosint_core::graph::group(s(r, "role")) };
            r.insert("group".into(), g.into());
        }
        let contracts = rows(
            c,
            "SELECT date, value v, buyer_name buyer FROM contracts WHERE winner_id = ? AND date != '' ORDER BY value DESC LIMIT 2000",
            [&eid],
        )?;
        Ok(json!({"roles": roles, "contracts": contracts}))
    })
    .await?;
    Ok(Json(out).into_response())
}

/// Обществените поръчки по месеци: сума, брой и дял с една оферта (от тези, за които броят оферти е известен).
pub fn months_data(c: &Connection) -> anyhow::Result<J> {
    let today = chrono::Local::now().format("%Y-%m").to_string();
    let found = rows(
        c,
        "SELECT substr(date, 1, 7) m, count(*) n, sum(value) v, avg(CASE WHEN bids IS NOT NULL THEN bids = 1 END) single
         FROM public_contracts WHERE date >= '2019-01' AND substr(date, 1, 7) <= ? GROUP BY m ORDER BY m",
        [today],
    )?;
    Ok(J::from(found.into_iter().map(J::Object).collect::<Vec<_>>()))
}

async fn months(S(st): S<State>) -> Out {
    let v = match st.cached("months") {
        Some(v) => v,
        None => {
            let v = db(&st, months_data).await?;
            st.store("months".into(), v.clone());
            v
        }
    };
    Ok(Json(v).into_response())
}

/// Животът на фирмата с парите: учредяване, собственици и управа (периоди), поръчки и еврофондове.
async fn timeline(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let out = db(&st, move |c| {
        let e = rows(c, "SELECT name, registered FROM entities WHERE id=?", [&eid])?.into_iter().next();
        let people: Vec<J> = rows(
            c,
            "SELECT l.src id, e.name, l.role, l.since, l.until FROM links l JOIN entities e ON e.id = l.src
             WHERE l.dst = ? AND l.role NOT LIKE '≈%' AND l.role NOT IN ('изпълнител по поръчка', 'дарител')
             ORDER BY l.since DESC LIMIT 12",
            [&eid],
        )?
        .into_iter()
        .map(|mut r| {
            let g = bgosint_core::graph::group(s(&r, "role"));
            r.insert("group".into(), g.into());
            J::Object(r)
        })
        .collect();
        let contracts = rows(
            c,
            "SELECT date, value v, buyer_id, buyer_name buyer, title, bids FROM contracts
             WHERE winner_id = ? AND date != '' AND value > 0 ORDER BY value DESC LIMIT 400",
            [&eid],
        )?;
        let eu = rows(
            c,
            "SELECT start date, eu_budget v, name title, programme FROM eu_projects
             WHERE beneficiary_id = ? AND start != '' AND eu_budget > 0 ORDER BY eu_budget DESC LIMIT 200",
            [&eid],
        )?;
        Ok(json!({
            "name": e.as_ref().map(|e| e["name"].clone()), "registered": e.as_ref().map(|e| e["registered"].clone()),
            "people": people, "contracts": contracts, "eu": eu,
        }))
    })
    .await?;
    Ok(Json(out).into_response())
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
// Записите, в които възложителят е изпълнител на собствения си проект (ИСУН: собствени разходи), не са плащания.
async fn flows(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let out = db(&st, move |c| {
        let name: Option<String> = c.query_row("SELECT name FROM entities WHERE id=?", [&eid], |r| r.get(0)).ok();
        let q = |by: &str, other: &str| {
            format!(
                "SELECT {other}_id id, {other}_name name, count(*) n, sum(value) v, coalesce(sum(bids = 1), 0) single
                 FROM contracts WHERE {by}_id = ? AND buyer_id IS NOT winner_id GROUP BY {other}_id ORDER BY v DESC"
            )
        };
        Ok(json!({"id": eid, "name": name, "in": side(c, &q("winner", "buyer"), &eid)?, "out": side(c, &q("buyer", "winner"), &eid)?}))
    })
    .await?;
    Ok(Json(out).into_response())
}

/// Възложител × изпълнители по години: първите HEAT доставчика по сума, клетка = сума и брой за годината.
async fn heatmap(S(st): S<State>, Path(eid): Path<String>) -> Out {
    let out = db(&st, move |c| {
        let found = rows(
            c,
            "SELECT winner_id id, winner_name name, substr(date, 1, 4) y, count(*) n, sum(value) v FROM contracts
             WHERE buyer_id = ? AND buyer_id IS NOT winner_id AND winner_id IS NOT NULL AND value > 0 AND date != ''
             GROUP BY winner_id, y",
            [&eid],
        )?;
        let mut tot: HashMap<String, f64> = HashMap::new();
        for r in &found {
            *tot.entry(s(r, "id").to_string()).or_default() += f(r, "v");
        }
        let mut top: Vec<(String, f64)> = tot.into_iter().collect();
        top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top.truncate(HEAT);
        let years: std::collections::BTreeSet<&str> = found.iter().map(|r| s(r, "y")).collect();
        let suppliers: Vec<J> = top
            .iter()
            .map(|(id, v)| {
                let mine = || found.iter().filter(|r| s(r, "id") == id);
                let cells: Vec<J> = mine().map(|r| json!({"y": r["y"], "v": f(r, "v"), "n": r["n"]})).collect();
                json!({"id": id, "name": mine().next().map(|r| r["name"].clone()), "v": v, "cells": cells})
            })
            .collect();
        Ok(json!({"years": years, "suppliers": suppliers}))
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
                   (SELECT buyer_name FROM contracts k WHERE k.notice = t.notice LIMIT 1) buyer,
                   (SELECT count(*) FROM tenders x WHERE x.notice = t.notice) nb,
                   (SELECT coalesce(sum(won), 0) FROM tenders x WHERE x.notice = t.notice) nw
                 FROM tenders t WHERE t.notice IN (SELECT notice FROM tenders WHERE bidder_id = ?) AND t.bidder_id IN ({qm})"
            ),
            params_from_iter(&args),
        )?;
        // процедура -> участниците от редовете (поне двама, иначе не показва съперничество)
        // процедура -> данните ѝ (вкл. всички участници и победители) и участниците от пистите
        let mut by: BTreeMap<String, (J, Vec<J>)> = BTreeMap::new();
        for r in &found {
            let e = by.entry(s(r, "notice").to_string()).or_insert_with(|| {
                (json!({"date": r["date"], "title": r["title"], "buyer": r["buyer"], "bidders": r["nb"], "winners": r["nw"]}), vec![])
            });
            e.1.push(json!({"id": r["bidder_id"], "won": f(r, "won") != 0.0}));
        }
        let mut notices: Vec<J> = by
            .into_iter()
            .filter(|(_, x)| x.1.len() >= 2)
            .map(|(n, (mut info, bids))| {
                info["notice"] = json!(n);
                info["bids"] = json!(bids);
                info
            })
            .collect();
        notices.sort_by(|a, b| a["date"].as_str().unwrap_or("9999").cmp(b["date"].as_str().unwrap_or("9999")));
        let skip = notices.len().saturating_sub(MAX_NOTICES as usize); // най-новите
        let notices: Vec<J> = notices.into_iter().skip(skip).collect();
        // за всяка писта: печели сам / дели процедурата (обособени позиции: няколко победители) / губи
        let mut tally: HashMap<String, [usize; 3]> = HashMap::new();
        for n in &notices {
            let shared = n["winners"].as_f64().unwrap_or(0.0) > 1.0;
            for b in n["bids"].as_array().into_iter().flatten() {
                let t = tally.entry(b["id"].as_str().unwrap_or("").to_string()).or_default();
                t[if b["won"] != true { 2 } else if shared { 1 } else { 0 }] += 1;
            }
        }
        let lane = |id: &J, name: &J| {
            let t = tally.get(id.as_str().unwrap_or("")).copied().unwrap_or_default();
            json!({"id": id, "name": name, "alone": t[0], "shared": t[1], "lost": t[2]})
        };
        let mut lanes = vec![lane(&json!(eid), &json!(me))];
        lanes.extend(rivals.iter().map(|r| lane(&r["id"], &r["name"])));
        Ok(json!({"lanes": lanes, "notices": notices, "skipped": skip}))
    })
    .await?;
    Ok(Json(out).into_response())
}

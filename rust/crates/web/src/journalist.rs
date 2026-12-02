//! Страниците за журналисти, които само показват: табло, следи, флагове, обръчи, път, карта, списъци, дневник.
use indexmap::IndexMap;

use axum::extract::{Path, State as S};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use bgosint_core::graph::{self, GROUPS};
use bgosint_core::labels::{KPK_ROLES, MATCH_ROLE, OFFSHORE_COUNTRIES, STRONG};
use bgosint_core::util::s;
use bgosint_core::{db::get_meta, leads, norm, report, rows, Row};
use minijinja::{context, Value};
use rusqlite::types::Value as SqlV;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value as J};

use crate::entity::{parse_date, parse_groups};
use crate::pages::param;
use crate::req::detail;
use crate::{db, render, AppError, AppState, Page, State};

type Out = Result<Response, AppError>;
const PAGE: i64 = 100;

pub fn routes() -> Router<State> {
    Router::new()
        .route("/", get(dashboard))
        .route("/leads", get(leads_page))
        .route("/flags", get(flags))
        .route("/rings", get(rings))
        .route("/rings/connect", get(rings_connect))
        .route("/rings/{rid}", get(ring))
        .route("/path", get(path))
        .route("/path/report", get(path_report))
        .route("/map", get(map))
        .route("/api/map", get(api_map))
        .route("/api/map/place", get(api_map_place))
        .route("/media", get(media))
        .route("/sanctions", get(sanctions))
        .route("/declarations", get(declarations))
        .route("/peps", get(peps))
        .route("/offshore", get(offshore))
        .route("/donations", get(donations))
        .route("/watch", get(watch))
        .route("/cases", get(cases).post(crate::cases::case_create))
        .route("/docs", get(docs).post(crate::docs::upload).layer(crate::docs::upload_limit()))
        .route("/audit", get(audit))
        .route("/matches", get(matches))
        .route("/export/{*eid}", get(export_entity))
}

fn all(c: &Connection, sql: &str, p: impl rusqlite::Params) -> anyhow::Result<J> {
    Ok(J::from(rows(c, sql, p)?.into_iter().map(J::Object).collect::<Vec<_>>()))
}

/// Една страница от заявката и дали има следваща (взима се един ред повече).
fn paged(c: &Connection, sql: &str, mut args: Vec<SqlV>, page: i64) -> anyhow::Result<(Vec<Row>, bool)> {
    args.push(SqlV::Integer(PAGE + 1));
    args.push(SqlV::Integer((page - 1) * PAGE));
    let mut found = rows(c, &format!("{sql} LIMIT ? OFFSET ?"), params_from_iter(args))?;
    let more = found.len() as i64 > PAGE;
    found.truncate(PAGE as usize);
    Ok((found, more))
}

/// Кешира резултата за 10 минути (изтрива се при всяко записване).
/// Остаряла стойност се връща веднага и се обновява на заден фон: тежките страници не карат посетителя да чака.
pub(crate) async fn cached<F>(st: &State, key: String, f: F) -> Result<J, AppError>
where
    F: FnOnce(&Connection) -> anyhow::Result<J> + Send + 'static,
{
    if let Some((fresh, v)) = st.peek(&key) {
        if !fresh {
            st.store(key.clone(), v.clone()); // докато се обновява, следващите заявки не пускат второ обновяване
            let st = st.clone();
            tokio::spawn(async move {
                if let Ok(v) = db(&st, f).await {
                    st.store(key, v);
                }
            });
        }
        return Ok(v);
    }
    let v = db(st, f).await?;
    st.store(key, v.clone());
    Ok(v)
}

pub fn dashboard_data(c: &Connection) -> anyhow::Result<J> {
    let stats = rows(
        c,
        "SELECT
          (SELECT count(*) FROM entities WHERE kind='company') companies,
          (SELECT count(*) FROM entities WHERE kind='person') persons,
          (SELECT count(*) FROM entities WHERE kind='offshore') offshore,
          (SELECT count(*) FROM links) links,
          (SELECT count(*) FROM contracts) contracts,
          (SELECT coalesce(sum(value), 0) FROM contracts) contracts_value,
          (SELECT count(DISTINCT entity_id) FROM tags WHERE tag='ПЕП') peps,
          (SELECT count(*) FROM donations) donations,
          (SELECT coalesce(sum(amount + value), 0) FROM donations) donations_value,
          (SELECT count(*) FROM eu_projects) eu,
          (SELECT coalesce(sum(eu_budget), 0) FROM eu_projects) eu_value,
          (SELECT count(DISTINCT entity_id) FROM flags) flagged,
          (SELECT count(*) FROM ring_info) rings",
        [],
    )?;
    Ok(json!({
        "stats": stats[0], "meta": get_meta(c)?, "leads": leads::generate(c, "", 6, true)?,
        "risky": all(c, "SELECT e.id, e.name, e.kind, f.score, f.codes FROM (SELECT entity_id, sum(weight) score,
                           group_concat(DISTINCT code) codes FROM flags GROUP BY entity_id) f
                         JOIN entities e ON e.id = f.entity_id ORDER BY f.score DESC, e.id LIMIT 15", [])?,
        "events": all(c, "SELECT ev.*, e.name FROM events ev JOIN entities e ON e.id = ev.entity_id
                          ORDER BY ev.date DESC, ev.rowid DESC LIMIT 25", [])?,
        "rings": all(c, "SELECT * FROM ring_info ORDER BY ring_id LIMIT 8", [])?,
        "single": all(c, "SELECT * FROM contracts WHERE bids = 1 ORDER BY value DESC LIMIT 10", [])?,
    }))
}

/// Таблото и следите се смятат предварително и се опресняват, преди кешът да изтече.
pub fn precompute(st: &AppState) {
    let run = || -> anyhow::Result<()> {
        let c = st.pool.get()?;
        st.store("dashboard".into(), dashboard_data(&c)?);
        st.store("leads|".into(), J::from(leads::generate(&c, "", 60, false)?));
        st.store("flags||1".into(), flags_page(&c, "", 1)?);
        st.store("peps|||false|1".into(), peps_page(&c, "", "", false, 1)?);
        st.store("pep_groups".into(), pep_counts(&c)?);
        st.store("months".into(), crate::viz::months_data(&c)?);
        st.store("averages".into(), crate::entity::averages_data(&c)?);
        // тежките публични страници (без филтър): готови преди първия посетител
        st.store("source_counts".into(), crate::pages::source_counts(&c)?);
        st.store("offshore|false".into(), offshore_data(&c, false)?);
        st.store("declarations||1".into(), declarations_page(&c, "", 1)?);
        st.store("buyers|".into(), J::from(rows(&c, crate::pages::BUYERS_SQL, [])?));
        bgosint_core::matching::warm(&c)?;
        Ok(())
    };
    if let Err(e) = run() {
        tracing::warn!("предварително смятане на таблото: {e:#}"); // празна или заключена база: следващият опит след 9 минути
    }
}

async fn dashboard(S(st): S<State>, p: Page) -> Out {
    let data = cached(&st, "dashboard".into(), dashboard_data).await?;
    let alerts: i64 = db(&st, |c| {
        Ok(c.query_row(
            "SELECT count(*) n FROM watch w CROSS JOIN events ev ON ev.entity_id = w.entity_id
             WHERE ev.date > substr(coalesce(w.seen, ''), 1, 10)",
            [],
            |r| r.get(0),
        )?)
    })
    .await?;
    render(&st, &p, "dashboard.html", context! { alerts, ..Value::from_serialize(&data) })
}

async fn leads_page(S(st): S<State>, p: Page) -> Out {
    let mut story = p.str("story");
    if !leads::stories().iter().any(|s| s.key == story) {
        story.clear();
    }
    let dismissed = param!(p.int("dismissed", 0, i64::MIN, i64::MAX));
    let page = param!(p.page());
    let items = if dismissed != 0 {
        let story = story.clone();
        db(&st, move |c| Ok(J::from(leads::dismissed(c, &story)?))).await?
    } else {
        let story2 = story.clone();
        cached(&st, format!("leads|{story}"), move |c| Ok(J::from(leads::generate(c, &story2, 60, false)?))).await?
    };
    let items = items.as_array().cloned().unwrap_or_default();
    let size = 20usize;
    let start = ((page - 1) as usize).saturating_mul(size).min(items.len());
    let shown = items[start..(start + size).min(items.len())].to_vec();
    let more = items.len() > page as usize * size;
    render(&st, &p, "leads.html", context! { leads => Value::from_serialize(&shown), story, dismissed, page, more })
}

async fn flags(S(st): S<State>, p: Page) -> Out {
    let code = p.str("code");
    let page = param!(p.page());
    let counts = db(&st, |c| all(c, "SELECT code, count(*) n FROM flags GROUP BY code ORDER BY n DESC", [])).await?;
    let code2 = code.clone();
    let found = cached(&st, format!("flags|{code}|{page}"), move |c| flags_page(c, &code2, page)).await?;
    render(&st, &p, "flags.html", context! { counts, rows => Value::from_serialize(&found[0]), more => found[1].as_bool(), code, page })
}

/// Обектите с флагове, най-рисковите първи: [редове, има ли следваща страница].
/// Заявката тръгва от флаговете (~100 хил.), не от всички обекти (милиони): 6 пъти по-бързо, същият резултат.
pub fn flags_page(c: &Connection, code: &str, page: i64) -> anyhow::Result<J> {
    let (filter, args) = if code.is_empty() {
        ("", vec![])
    } else {
        (" WHERE entity_id IN (SELECT entity_id FROM flags WHERE code=?)", vec![SqlV::Text(code.to_string())])
    };
    let sql = format!(
        "SELECT e.id, e.name, e.kind, f.score, f.codes, f.details FROM (SELECT entity_id, sum(weight) score,
           group_concat(code, ',') codes, group_concat(detail, ' · ') details FROM flags{filter} GROUP BY entity_id) f
         JOIN entities e ON e.id = f.entity_id ORDER BY f.score DESC, e.id"
    );
    let (mut r, more) = paged(c, &sql, args, page)?;
    for x in r.iter_mut() {
        let rates = all(c, "SELECT * FROM flag_rates WHERE entity_id=?", [x["id"].as_str().unwrap_or("")])?;
        x.insert("rates".into(), rates);
    }
    Ok(json!([r, more]))
}

async fn rings(S(st): S<State>, p: Page) -> Out {
    let rings = db(&st, |c| all(c, "SELECT * FROM ring_info ORDER BY ring_id LIMIT 300", [])).await?;
    render(&st, &p, "rings.html", context! { rings })
}

/// Стъпките на пътя: [(обект, връзката към следващия или None)] и елементите за графа.
fn steps(c: &Connection, nodes: &[String], links: &[Row]) -> anyhow::Result<(J, Vec<J>)> {
    let ents = graph::entities(c, nodes)?;
    let steps: Vec<J> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| json!([ents.get(n), links.get(i)]))
        .collect();
    let hl = [nodes[0].as_str(), nodes[nodes.len() - 1].as_str()];
    Ok((J::from(steps), graph::to_cy(&ents, links, &hl)))
}

/// Кой свързва два обръча: най-кратък път между който и да е член на единия и на другия.
async fn rings_connect(S(st): S<State>, p: Page) -> Out {
    let a = param!(p.int("a", 0, i64::MIN, i64::MAX));
    let b = param!(p.int("b", 0, i64::MIN, i64::MAX));
    let (rings, steps_, elements) = db(&st, move |c| {
        let rings = all(c, "SELECT * FROM ring_info ORDER BY ring_id LIMIT 300", [])?;
        let (mut st, mut el) = (J::Null, vec![]);
        if a != 0 && b != 0 {
            let members = |r: i64| -> anyhow::Result<Vec<String>> {
                Ok(rows(c, "SELECT entity_id FROM rings WHERE ring_id=?", [r])?.iter().map(|x| s(x, "entity_id").to_string()).collect())
            };
            let (aa, bb) = (members(a)?, members(b)?);
            // обръчите са изчислени без хъбовете, затова търсим през всички видове връзки
            if !aa.is_empty() && !bb.is_empty() {
                if let Some((nodes, links)) = graph::shortest_path(c, &aa, &bb, None, GROUPS, 8)? {
                    (st, el) = steps(c, &nodes, &links)?;
                }
            }
        }
        Ok((rings, st, el))
    })
    .await?;
    let searched = a != 0 && b != 0;
    render(&st, &p, "rings_connect.html", context! { rings, a, b, steps => steps_, elements, searched })
}

async fn ring(S(st): S<State>, Path(rid): Path<String>, p: Page) -> Out {
    let Ok(rid) = rid.parse::<i64>() else { return Ok(detail(StatusCode::UNPROCESSABLE_ENTITY, "rid: трябва да е цяло число")) };
    let found = db(&st, move |c| {
        let Some(info) = rows(c, "SELECT * FROM ring_info WHERE ring_id=?", [rid])?.into_iter().next() else { return Ok(None) };
        let ids: Vec<String> = rows(c, "SELECT entity_id FROM rings WHERE ring_id=?", [rid])?.iter().map(|x| s(x, "entity_id").to_string()).collect();
        let ents = graph::entities(c, &ids)?;
        let edges: Vec<Row> = graph::links_of(c, &ids, None, &["mgmt", "own", "contract", "family"])?
            .into_iter()
            .filter(|r| ents.contains_key(s(r, "src")) && ents.contains_key(s(r, "dst")) && bgosint_core::util::is_null(r, "until"))
            .collect();
        let mut members: Vec<&Row> = ents.values().collect();
        let score = |e: &Row| bgosint_core::util::f(e, "score");
        members.sort_by(|x, y| score(y).total_cmp(&score(x)).then(s(x, "kind").cmp(s(y, "kind"))).then(s(x, "name").cmp(s(y, "name"))));
        let members = J::from(members.into_iter().cloned().map(J::Object).collect::<Vec<_>>());
        let brokers = all(c, "SELECT b.*, e.name FROM brokers b JOIN entities e ON e.id = b.entity_id WHERE b.ring_id=? ORDER BY b.score DESC LIMIT 15", [rid])?;
        Ok(Some((info, members, brokers, graph::to_cy(&ents, &edges, &[]))))
    })
    .await?;
    let Some((info, members, brokers, elements)) = found else { return Ok(detail(StatusCode::NOT_FOUND, "Няма такъв обръч")) };
    render(&st, &p, "ring.html", context! { info, members, brokers, elements })
}

/// ЕИК, точен идентификатор или първият резултат от търсенето.
pub fn resolve(c: &Connection, q: &str) -> anyhow::Result<String> {
    let q = q.trim();
    if !q.is_empty() && q.chars().all(char::is_numeric) {
        return Ok(format!("c:{q}"));
    }
    if c.query_row("SELECT 1 FROM entities WHERE id=?", [q], |_| Ok(())).is_ok() {
        return Ok(q.to_string());
    }
    Ok(bgosint_core::db::search(c, q, 1, None)?.first().map_or(q.to_string(), |r| s(r, "id").to_string()))
}

async fn path(S(st): S<State>, p: Page) -> Out {
    let (a, b) = (p.str("a"), p.str("b"));
    let d = param!(parse_date(&p.str("date")));
    let gs = public_groups(parse_groups(&p.str("groups")), p.anon());
    let searched = !a.is_empty() && !b.is_empty();
    let (steps_, elements) = if searched {
        let (a, b, d, gs) = (a.clone(), b.clone(), d.clone(), gs.clone());
        db(&st, move |c| {
            let (x, y) = (resolve(c, &a)?, resolve(c, &b)?);
            match graph::shortest_path(c, &[x], &[y], d.as_deref(), &gs, 6)? {
                Some((nodes, links)) => steps(c, &nodes, &links),
                None => Ok((J::Null, vec![])),
            }
        })
        .await?
    } else {
        (J::Null, vec![])
    };
    let via_match = steps_.as_array().into_iter().flatten().any(|x| x[1]["role"].as_str().is_some_and(|r| r.starts_with('≈')));
    // сигурността на пътя е тази на най-слабото ≈ звено
    let weakest = elements
        .iter()
        .filter(|e| e["data"]["cert"].as_str().is_some_and(|c| c != "exact"))
        .filter_map(|e| e["data"]["confidence"].as_f64())
        .fold(None, |m: Option<f64>, c| Some(m.map_or(c, |m| m.min(c))));
    render(&st, &p, "path.html", context! { a, b, date => d.unwrap_or_default(), groups => gs, steps => steps_, elements, searched, via_match, weakest })
}

pub fn markdown_response(title: &str, rep: &J, filename: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\""))],
        report::markdown(title, rep),
    )
        .into_response()
}

async fn path_report(S(st): S<State>, p: Page) -> Out {
    let (Some(a), Some(b)) = (p.opt("a"), p.opt("b")) else {
        return Ok(detail(StatusCode::UNPROCESSABLE_ENTITY, "a, b: задължителни"));
    };
    let d = param!(parse_date(&p.str("date")));
    let gs = public_groups(parse_groups(&p.str("groups")), p.anon());
    let found = db(&st, move |c| {
        let (x, y) = (resolve(c, &a)?, resolve(c, &b)?);
        let Some((nodes, links)) = graph::shortest_path(c, &[x], &[y], d.as_deref(), &gs, 6)? else { return Ok(None) };
        let rep = report::build(c, &nodes, &links)?;
        let names = graph::entities(c, &[nodes[0].clone(), nodes[nodes.len() - 1].clone()])?;
        let name = |i: &String| names.get(i).map_or(String::new(), |e| s(e, "name").to_string());
        Ok(Some((format!("Връзка: {} → {}", name(&nodes[0]), name(&nodes[nodes.len() - 1])), rep)))
    })
    .await?;
    let Some((title, rep)) = found else { return Ok(detail(StatusCode::NOT_FOUND, "Няма намерен път")) };
    if p.str("format") == "md" {
        return Ok(markdown_response(&title, &rep, "report.md"));
    }
    let back_url = p.url.to_string().replace("/path/report", "/path");
    render(&st, &p, "report.html", context! { title, rep => Value::from_serialize(&rep), back_url })
}

async fn map(S(st): S<State>, p: Page) -> Out {
    render(&st, &p, "map.html", context! {})
}

/// По населено място: брой фирми, фирми с флагове, стойност на поръчките и еврофондовете.
async fn api_map(S(st): S<State>) -> Out {
    let v = db(&st, |c| {
        all(
            c,
            "SELECT p.name, p.lat, p.lon, count(*) companies,
               sum(cp.entity_id IN (SELECT entity_id FROM flags)) flagged,
               coalesce(sum((SELECT sum(value) FROM contracts WHERE winner_id = cp.entity_id)), 0) contracts,
               coalesce(sum((SELECT sum(eu_budget) FROM eu_projects WHERE beneficiary_id = cp.entity_id)), 0) eu
             FROM company_place cp JOIN places p ON p.name_norm = cp.place GROUP BY cp.place",
            [],
        )
    })
    .await?;
    Ok(Json(v).into_response())
}

async fn api_map_place(S(st): S<State>, p: Page) -> Out {
    let Some(name) = p.opt("name") else { return Ok(detail(StatusCode::UNPROCESSABLE_ENTITY, "name: задължително")) };
    let v = db(&st, move |c| {
        all(
            c,
            "SELECT e.id, e.name, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id = e.id) score
             FROM company_place cp JOIN places p ON p.name_norm = cp.place JOIN entities e ON e.id = cp.entity_id
             WHERE p.name = ? ORDER BY score DESC LIMIT 50",
            [name],
        )
    })
    .await?;
    Ok(Json(v).into_response())
}

async fn media(S(st): S<State>, p: Page) -> Out {
    let found = db(&st, |c| {
        all(
            c,
            "SELECT e.id, e.name, t.detail, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id = e.id) score,
               (SELECT group_concat(code) FROM flags f WHERE f.entity_id = e.id) codes
             FROM tags t JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'медия (СЕМ)' ORDER BY score DESC, e.name",
            [],
        )
    })
    .await?;
    render(&st, &p, "media.html", context! { rows => found })
}

async fn sanctions(S(st): S<State>, p: Page) -> Out {
    let found = db(&st, |c| {
        all(
            c,
            "SELECT e.id, e.name, e.kind, e.country, t.detail,
               (SELECT group_concat(m.dst || '|' || coalesce(m.confidence, '')) FROM links m WHERE m.src = e.id AND m.role LIKE '≈%') matches
             FROM tags t JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'санкции'
             AND (e.country LIKE '%bg%' OR EXISTS (SELECT 1 FROM match_decisions d WHERE d.ext_id = e.id AND d.status = 'confirmed'))
             ORDER BY matches IS NULL, e.name LIMIT 2000",
            [],
        )
    })
    .await?;
    render(&st, &p, "sanctions.html", context! { rows => found })
}

async fn declarations(S(st): S<State>, p: Page) -> Out {
    let q = p.str("q");
    let page = param!(p.page());
    let q2 = q.clone();
    let d = cached(&st, format!("declarations|{q}|{page}"), move |c| declarations_page(c, &q2, page)).await?;
    render(&st, &p, "declarations.html", context! { rows => Value::from_serialize(&d[0]), q, page, more => d[1].as_bool() })
}

pub fn declarations_page(c: &Connection, q: &str, page: i64) -> anyhow::Result<J> {
    let pat = format!("%{}%", norm(q));
    let (found, more) = {
        let roles = KPK_ROLES.iter().map(|r| format!("'{r}'")).collect::<Vec<_>>().join(", ");
        paged(
            c,
            &format!(
                "SELECT l.src, h.name holder, l.dst, co.name company, co.kind, l.role, l.note, l.source,
                   (SELECT group_concat(DISTINCT detail) FROM tags t WHERE t.entity_id = l.src AND t.tag = 'ПЕП') pos,
                   (SELECT name FROM entities WHERE id = (SELECT dst FROM links r WHERE r.src = l.src AND r.role = 'декларира участие на' LIMIT 1)) official,
                   (SELECT count(*) FROM contracts WHERE winner_id = l.dst) contracts
                 FROM links l JOIN entities h ON h.id = l.src JOIN entities co ON co.id = l.dst
                 WHERE l.role IN ({roles}) AND (h.name_norm LIKE ? OR co.name_norm LIKE ?) ORDER BY contracts DESC, h.name"
            ),
            vec![SqlV::Text(pat.clone()), SqlV::Text(pat)],
            page,
        )
    }?;
    Ok(json!([found, more]))
}

/// Видове длъжности: части от текста на длъжността (малки букви); едно лице може да е в няколко вида.
const PEP_GROUPS: &[(&str, &str, &[&str])] = &[
    ("mp", "Депутати", &["народен представител"]),
    ("gov", "Министри и политически кабинети", &["министър", "политически кабинет", "министерски съвет"]),
    ("judge", "Магистрати", &["магистрат", "съдия", "прокурор", "следовател"]),
    ("local", "Кметове и общински съветници", &["кмет", "общински съветник"]),
    ("soe", "Държавни и общински предприятия", &["предприят", "съвета на директорите", "управителен съвет", "надзорен съвет"]),
    ("admin", "Агенции и администрация", &["агенция", "дирекция", "главен секретар", "началник", "областен управител"]),
    ("zop", "Обществени поръчки и еврофондове", &["зоп", "от ес"]),
    ("health", "Болници и здравеопазване", &["дкц", "болниц", "здрав"]),
    ("edu", "Училища, градини, култура и социални", &["училищ", "детски градини", "култур", "музе", "социални"]),
    ("diplo", "Посланици и консули", &["посланик", "консул"]),
];

fn pep_group_sql(pats: &[&str]) -> (String, Vec<SqlV>) {
    let sql = format!("({})", vec!["lower_bg(t.detail) LIKE ?"; pats.len()].join(" OR "));
    (sql, pats.iter().map(|p| SqlV::Text(format!("%{p}%"))).collect())
}

async fn peps(S(st): S<State>, p: Page) -> Out {
    let q = p.str("q");
    let mut group = p.str("group");
    if !PEP_GROUPS.iter().any(|g| g.0 == group) {
        group.clear();
    }
    let firms = param!(p.bool("firms"));
    let page = param!(p.page());
    let (q2, g2) = (q.clone(), group.clone());
    let found = cached(&st, format!("peps|{q}|{group}|{firms}|{page}"), move |c| peps_page(c, &q2, &g2, firms, page)).await?;
    let counts = cached(&st, "pep_groups".into(), pep_counts).await?;
    let groups: serde_json::Map<String, J> = PEP_GROUPS.iter().map(|(k, label, pats)| (k.to_string(), json!([label, pats]))).collect();
    render(
        &st,
        &p,
        "peps.html",
        context! { rows => Value::from_serialize(&found[0]), more => found[1].as_bool(), q, group, firms, page, groups, counts },
    )
}

/// Една страница политически лица: [редове, има ли следваща].
pub fn peps_page(c: &Connection, q: &str, group: &str, firms: bool, page: i64) -> anyhow::Result<J> {
    let mut cond = String::from("t.tag IN ('ПЕП', 'списък за финансиране на тероризма')");
    let mut args: Vec<SqlV> = vec![];
    if !q.is_empty() {
        cond += " AND (e.name_norm LIKE ? OR lower_bg(t.detail) LIKE ?)";
        args.push(SqlV::Text(format!("%{}%", norm(q))));
        args.push(SqlV::Text(format!("%{}%", q.trim().to_lowercase())));
    }
    if let Some(g) = PEP_GROUPS.iter().find(|g| g.0 == group) {
        let (sql, a) = pep_group_sql(g.2);
        cond += &format!(" AND {sql}");
        args.extend(a);
    }
    // един ред на лице: всичките му категории заедно; фирмите се броят само през силни съвпадения
    // +m.role: търсене по лицето (src), не по индекса на ролята – иначе всяко лице обхожда всички ≈ връзки
    let sql = format!(
        "SELECT * FROM (SELECT e.id, e.name,
           (SELECT group_concat(t2.tag || ': ' || t2.detail, char(10)) FROM tags t2
            WHERE t2.entity_id = e.id AND t2.tag IN ('ПЕП', 'списък за финансиране на тероризма')) cats,
           (SELECT group_concat(m.dst || char(9) || coalesce(m.confidence, 0), char(10)) FROM links m
            WHERE m.src = e.id AND +m.role = '{MATCH_ROLE}') matches,
           (SELECT count(DISTINCT l.dst) FROM links m JOIN links l ON l.src = m.dst AND l.until IS NULL
            WHERE m.src = e.id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}) companies
         FROM entities e WHERE e.id IN (SELECT t.entity_id FROM tags t JOIN entities e ON e.id = t.entity_id WHERE {cond}))
         {} ORDER BY companies DESC, name",
        if firms { "WHERE companies > 0" } else { "" }
    );
    let (r, more) = paged(c, &sql, args, page)?;
    Ok(json!([r, more]))
}

/// Брой лица по вид длъжност: едно четене на ПЕП етикетите вместо по едно търсене (LIKE) на вид.
pub fn pep_counts(c: &Connection) -> anyhow::Result<J> {
    let mut sets: Vec<std::collections::HashSet<String>> = vec![Default::default(); PEP_GROUPS.len()];
    for r in rows(c, "SELECT entity_id, detail FROM tags WHERE tag = 'ПЕП'", [])? {
        let d = s(&r, "detail").to_lowercase(); // като lower_bg(t.detail) LIKE '%…%'
        for (i, (_, _, pats)) in PEP_GROUPS.iter().enumerate() {
            if pats.iter().any(|p| d.contains(p)) {
                sets[i].insert(s(&r, "entity_id").to_string());
            }
        }
    }
    Ok(J::Object(PEP_GROUPS.iter().zip(sets).map(|((k, _, _), set)| (k.to_string(), set.len().into())).collect()))
}

/// Три отделни неща: (1) фирми, вписали в ТР офшорна фирма с контрол; (2) собственици и управители от офшорни
/// държави; (3) обекти с адрес в България в изтеклите офшорни досиета (ICIJ). Първо тези с обществени пари.
async fn offshore(S(st): S<State>, p: Page) -> Out {
    let money = param!(p.bool("money"));
    let data = cached(&st, format!("offshore|{money}"), move |c| offshore_data(c, money)).await?;
    render(&st, &p, "offshore.html", context! { money, ..Value::from_serialize(&data) })
}

pub fn offshore_data(c: &Connection, money: bool) -> anyhow::Result<J> {
    {
        let public = |col: &str| {
            format!(
                "(SELECT coalesce(sum(value), 0) FROM contracts WHERE winner_id = {col})
                 + (SELECT coalesce(sum(eu_budget), 0) FROM eu_projects WHERE beneficiary_id = {col})"
            )
        };
        let only = if money { "WHERE public > 0" } else { "" };
        let qm = vec!["?"; OFFSHORE_COUNTRIES.len()].join(",");
        let control = all(
            c,
            &format!(
                "SELECT * FROM (SELECT l.dst cid, co.name company, o.name offshore, min(l.since) since,
                   max(l.until IS NULL) active, {} public
                 FROM links l JOIN entities o ON o.id = l.src JOIN entities co ON co.id = l.dst
                 WHERE l.role = 'офшорна фирма с контрол' GROUP BY l.dst, l.src) {only} ORDER BY public DESC, since DESC LIMIT 500",
                public("l.dst")
            ),
            [],
        )?;
        let owners = all(
            c,
            &format!(
                "SELECT * FROM (SELECT l.dst cid, co.name company, e.id pid, e.name person, e.kind pkind,
                   e.country, l.role, l.since, l.until, {} public
                 FROM links l JOIN entities e ON e.id = l.src JOIN entities co ON co.id = l.dst
                 WHERE e.country IN ({qm}) AND l.dst LIKE 'c:%') {only} ORDER BY public DESC, until IS NOT NULL, since DESC LIMIT 500",
                public("l.dst")
            ),
            params_from_iter(OFFSHORE_COUNTRIES),
        )?;
        let leaks = all(
            c,
            "SELECT e.id, e.name, e.kind, e.country, t.detail,
               (SELECT group_concat(m.dst) FROM links m WHERE m.src = e.id AND m.role LIKE '≈%') matches
             FROM entities e JOIN tags t ON t.entity_id = e.id AND t.tag = 'Offshore Leaks'
             WHERE e.country LIKE '%Bulgaria%' ORDER BY matches IS NULL, e.kind, e.name LIMIT 1000",
            [],
        )?;
        Ok(json!({"control": control, "owners": owners, "leaks": leaks}))
    }
}

async fn donations(S(st): S<State>, p: Page) -> Out {
    let q = p.str("q");
    let election = param!(p.int("election", 0, i64::MIN, i64::MAX));
    let linked = param!(p.bool("linked"));
    let page = param!(p.page());
    let mut sql = String::from(
        "SELECT d.*, (SELECT group_concat(m.dst) FROM links m WHERE m.src = d.donor_id AND m.role LIKE '≈%') matches FROM donations d WHERE 1",
    );
    let mut args: Vec<SqlV> = vec![];
    if !q.is_empty() {
        sql += " AND (d.donor_name LIKE ? OR d.party LIKE ?)";
        args.extend([SqlV::Text(format!("%{q}%")), SqlV::Text(format!("%{q}%"))]);
    }
    if election != 0 {
        sql += " AND d.election_id = ?";
        args.push(SqlV::Integer(election));
    }
    if linked {
        sql += " AND d.donor_id IN (SELECT src FROM links WHERE role LIKE '≈%')";
    }
    let (total, found, elections, parties) = db(&st, move |c| {
        let total: (i64, f64) = c.query_row(
            &format!("SELECT count(*), coalesce(sum(amount + value), 0) FROM ({sql})"),
            params_from_iter(&args),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        args.push(SqlV::Integer((page - 1) * 100));
        let found = all(c, &format!("{sql} ORDER BY d.amount + d.value DESC LIMIT 100 OFFSET ?"), params_from_iter(&args))?;
        let elections = all(c, "SELECT election_id, election, count(*) n FROM donations GROUP BY election_id ORDER BY election_id DESC", [])?;
        let parties = all(
            c,
            "SELECT party_id, party, count(*) n, sum(amount + value) total FROM donations GROUP BY party_id ORDER BY total DESC LIMIT 15",
            [],
        )?;
        Ok((total, found, elections, parties))
    })
    .await?;
    let total = vec![Value::from(total.0), Value::from(total.1)];
    render(&st, &p, "donations.html", context! { rows => found, total, q, election, linked, elections, parties, page })
}

/// Наблюдавани обекти и промените при тях; отварянето на страницата ги отбелязва като видени.
async fn watch(S(st): S<State>, p: Page) -> Out {
    let (items, events) = db(&st, |c| {
        let items = all(
            c,
            "SELECT w.*, e.name, e.kind, (SELECT count(*) FROM events ev WHERE ev.entity_id = w.entity_id
               AND ev.date > substr(coalesce(w.seen,''),1,10)) new FROM watch w JOIN entities e ON e.id = w.entity_id
             ORDER BY new DESC, e.name",
            [],
        )?;
        let events = all(
            c,
            "SELECT ev.*, e.name, ev.date > substr(coalesce(w.seen,''),1,10) is_new FROM watch w
             CROSS JOIN events ev ON ev.entity_id = w.entity_id JOIN entities e ON e.id = ev.entity_id
             ORDER BY ev.date DESC LIMIT 300",
            [],
        )?;
        c.execute("UPDATE watch SET seen=?", [crate::now()])?;
        Ok((items, events))
    })
    .await?;
    render(&st, &p, "watch.html", context! { items, events })
}

async fn cases(S(st): S<State>, p: Page) -> Out {
    let cases = db(&st, |c| {
        all(
            c,
            "SELECT c.*, (SELECT count(*) FROM case_items i WHERE i.case_id=c.id) n,
               (SELECT count(*) FROM case_claims k WHERE k.case_id=c.id) claims FROM cases c ORDER BY id DESC",
            [],
        )
    })
    .await?;
    render(&st, &p, "cases.html", context! { cases })
}

async fn docs(S(st): S<State>, p: Page) -> Out {
    let (docs, cases) = db(&st, |c| {
        Ok((
            all(
                c,
                "SELECT d.id, d.filename, d.uploaded, d.case_id, (SELECT count(*) FROM doc_hits h WHERE h.doc_id=d.id) n FROM docs d ORDER BY id DESC",
                [],
            )?,
            all(c, "SELECT * FROM cases ORDER BY id DESC", [])?,
        ))
    })
    .await?;
    render(&st, &p, "docs.html", context! { docs, cases })
}

/// ≈ съвпадения за потвърждаване: признаците „за“ и „против“ и решението на журналиста.
async fn matches(S(st): S<State>, p: Page) -> Out {
    let (status, q, level) = (p.str("status"), p.str("q"), p.str("level"));
    let page = param!(p.page());
    let mut sql = String::from(
        "SELECT l.src, l.dst, l.role, l.confidence, l.source, l.note, s.name sname, s.kind skind, t.name tname, t.kind tkind,
           d.status, (SELECT group_concat(DISTINCT tag) FROM tags g WHERE g.entity_id = l.src) tags,
           (SELECT count(*) FROM links x WHERE x.src = l.dst AND x.role NOT LIKE '≈%') roles
         FROM links l JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst
         LEFT JOIN match_decisions d ON d.ext_id = l.src AND d.tr_id = l.dst WHERE l.role = ?",
    );
    let mut args = vec![SqlV::Text(MATCH_ROLE.into())];
    if !level.is_empty() && level.chars().all(char::is_numeric) {
        sql += " AND l.confidence = ?";
        args.push(SqlV::Integer(level.parse().unwrap_or(0)));
    }
    if status == "open" {
        sql += " AND d.status IS NULL";
    } else if !status.is_empty() {
        sql += " AND d.status = ?";
        args.push(SqlV::Text(status.clone()));
    }
    if !q.is_empty() {
        sql += " AND (s.name_norm LIKE ? OR t.name_norm LIKE ?)";
        let pat = format!("%{}%", norm(&q));
        args.extend([SqlV::Text(pat.clone()), SqlV::Text(pat)]);
    }
    let (found, more, rejected, proof) = db(&st, move |c| {
        let (found, more) = paged(c, &(sql + " ORDER BY l.confidence DESC, tags IS NULL, roles DESC"), args, page)?;
        let rejected = all(
            c,
            "SELECT d.*, s.name sname, t.name tname FROM match_decisions d
             LEFT JOIN entities s ON s.id = d.ext_id LEFT JOIN entities t ON t.id = d.tr_id
             WHERE d.status = 'rejected' ORDER BY d.decided DESC LIMIT 100",
            [],
        )?;
        let mut proof = vec![];
        for r in &found {
            proof.push((s(r, "src").to_string(), s(r, "dst").to_string(), bgosint_core::matching::evidence_json(c, s(r, "src"), s(r, "dst"))?));
        }
        Ok((found, more, rejected, proof))
    })
    .await?;
    let proof: Value = proof
        .into_iter()
        .map(|(a, b, e)| (Value::from(vec![Value::from(a), Value::from(b)]), Value::from_serialize(&e)))
        .collect();
    render(&st, &p, "matches.html", context! { rows => found, rejected, status, q, level, proof, page, more })
}

async fn audit(S(st): S<State>, p: Page) -> Out {
    let (found, decisions) = db(&st, |c| {
        Ok((
            all(c, "SELECT * FROM audit ORDER BY at DESC LIMIT 500", [])?,
            all(
                c,
                "SELECT d.*, s.name sname, t.name tname FROM match_decisions d
                 LEFT JOIN entities s ON s.id = d.ext_id LEFT JOIN entities t ON t.id = d.tr_id ORDER BY d.decided DESC LIMIT 200",
                [],
            )?,
        ))
    })
    .await?;
    render(&st, &p, "audit.html", context! { rows => found, decisions })
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// GraphML за Gephi, Neo4j (APOC), yEd – във формата на networkx.write_graphml.
pub fn graphml(ents: &IndexMap<String, Row>, edges: &[Row]) -> String {
    let edges: Vec<&Row> = edges.iter().filter(|r| ents.contains_key(s(r, "src")) && ents.contains_key(s(r, "dst"))).collect();
    let mut keys = vec![("d0", "node", "label", "string"), ("d1", "node", "kind", "string"), ("d2", "node", "score", "long")];
    if !edges.is_empty() {
        keys.extend([("d3", "edge", "label", "string"), ("d4", "edge", "since", "string"), ("d5", "edge", "until", "string"), ("d6", "edge", "source", "string")]);
    }
    let data = |k: &str, v: &str| if v.is_empty() { format!("      <data key=\"{k}\" />
") } else { format!("      <data key=\"{k}\">{}</data>
", xml(v)) };
    let mut o = String::from(
        "<?xml version='1.0' encoding='utf-8'?>
<graphml xmlns=\"http://graphml.graphdrawing.org/xmlns\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"http://graphml.graphdrawing.org/xmlns http://graphml.graphdrawing.org/xmlns/1.0/graphml.xsd\">
",
    );
    for (id, f, name, t) in keys.iter().rev() {
        o += &format!("  <key id=\"{id}\" for=\"{f}\" attr.name=\"{name}\" attr.type=\"{t}\" />
");
    }
    o += "  <graph edgedefault=\"directed\">
";
    for (i, e) in ents {
        o += &format!("    <node id=\"{}\">
", xml(i));
        o += &data("d0", s(e, "name"));
        o += &data("d1", s(e, "kind"));
        o += &data("d2", &(bgosint_core::util::f(e, "score") as i64).to_string());
        o += "    </node>
";
    }
    let mut n: std::collections::HashMap<(&str, &str), usize> = std::collections::HashMap::new();
    for r in edges {
        let k = n.entry((s(r, "src"), s(r, "dst"))).or_default();
        o += &format!("    <edge source=\"{}\" target=\"{}\" id=\"{k}\">
", xml(s(r, "src")), xml(s(r, "dst")));
        *k += 1;
        for (key, col) in [("d3", "role"), ("d4", "since"), ("d5", "until"), ("d6", "source")] {
            o += &data(key, s(r, col));
        }
        o += "    </edge>
";
    }
    o + "  </graph>
</graphml>
"
}

pub fn graphml_response(body: String, filename: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "application/xml".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\""))],
        body,
    )
        .into_response()
}

/// Граф за Gephi, Neo4j (APOC), yEd: околността на обекта.
async fn export_entity(S(st): S<State>, Path(rest): Path<String>, p: Page) -> Out {
    let Some(eid) = rest.strip_suffix(".graphml").map(String::from) else { return Ok(detail(StatusCode::NOT_FOUND, "Not Found")) };
    let depth = param!(p.int("depth", 2, 1, 3)) as usize;
    let d = param!(parse_date(&p.str("date")));
    let gs = parse_groups(&p.str("groups"));
    let body = db(&st, move |c| {
        let g = graph::subgraph(c, &[eid], depth, d.as_deref(), &gs, 2000)?;
        Ok(graphml(&g.entities, &g.edges))
    })
    .await?;
    Ok(graphml_response(body, "graph.graphml"))
}

/// Без вход пътят не минава през ≈ съвпадения и роднини: те са хипотези за проверка.
fn public_groups(mut gs: Vec<&'static str>, anon: bool) -> Vec<&'static str> {
    if anon {
        gs.retain(|g| !["match", "family"].contains(g));
        if gs.is_empty() {
            gs = vec!["mgmt", "own"];
        }
    }
    gs
}

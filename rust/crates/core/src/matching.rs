//! ≈ съвпадения (bgosint/match.py): решенията на журналиста и признаците за самоличност.
//! Нито един признак не е 100%: ЕГН не е публично и не се ползва – нито за сравнение, нито за рождена дата.
use std::collections::{BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex};

use anyhow::Result;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::declarations::surname;
use crate::labels::{CONTRACT_ROLE, MATCH_ROLE};
use crate::names::{core_name, norm, translit};
use crate::util::s;
use crate::{rows, Row};

/// Потвърждение само с доказателство: в черновата на материал влиза само потвърдено с такова.
pub const EVIDENCE: [&str; 5] = ["декларация пред КПК", "документ от регистър", "отговор по ЗДОИ", "потвърждение от лицето", "друго (описано)"];
/// тегло на признак: слаб, силен, решаващ
pub const WEAK: i64 = 1;
pub const HARD: i64 = 2;

/// Решение на журналиста (confirmed / rejected / reset); важи веднага и при всички следващи импорти.
pub fn decide(conn: &Connection, ext_id: &str, tr_id: &str, status: &str, note: &str) -> Result<()> {
    if status == "reset" {
        conn.execute("DELETE FROM match_decisions WHERE ext_id=? AND tr_id=?", [ext_id, tr_id])?;
        conn.execute(
            "UPDATE links SET note='решението е отменено; ще се преизчисли при следващ импорт' WHERE src=? AND dst=? AND role LIKE '≈%'",
            [ext_id, tr_id],
        )?;
        return Ok(());
    }
    let at = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    conn.execute("INSERT OR REPLACE INTO match_decisions VALUES(?, ?, ?, ?, ?)", params![ext_id, tr_id, status, at, note])?;
    if status == "rejected" {
        conn.execute("DELETE FROM links WHERE src=? AND dst=? AND role LIKE '≈%'", [ext_id, tr_id])?;
    } else {
        let n = if note.is_empty() { "потвърдено от журналист".to_string() } else { format!("потвърдено от журналист: {note}") };
        conn.execute(
            "INSERT INTO links(src, dst, role, since, until, source, field, note, confidence) VALUES(?, ?, ?, '', NULL, 'журналист', NULL, ?, 100)
             ON CONFLICT(src, dst, role, since) DO UPDATE SET confidence=100, note=excluded.note",
            params![ext_id, tr_id, MATCH_ROLE, n],
        )?;
    }
    Ok(())
}

fn companies(conn: &Connection, eid: &str) -> Result<BTreeSet<String>> {
    Ok(rows(
        conn,
        "SELECT dst FROM links WHERE src = ? AND dst LIKE 'c:%' AND role NOT LIKE '≈%' AND role != ?",
        params![eid, CONTRACT_ROLE],
    )?
    .iter()
    .map(|r| s(r, "dst").to_string())
    .collect())
}

static BORN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"роден\(а\) (\d{4}-\d\d-\d\d)").unwrap());

/// Публикувана рождена дата на външния обект (OpenSanctions, parliament.bg). От ЕГН – никога.
fn birth(conn: &Connection, eid: &str) -> Result<Option<String>> {
    for r in rows(conn, "SELECT detail FROM tags WHERE entity_id = ? AND detail LIKE '%роден(а)%'", [eid])? {
        if let Some(m) = BORN.captures(s(&r, "detail")) {
            return Ok(Some(m[1].to_string()));
        }
    }
    Ok(None)
}

static POST_PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:съветник|кмет)[^,]*, ([^,(]+)").unwrap());
static OBSHTINA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)община").unwrap());

/// Община от кандидатурата (ЦИК) или от длъжността (КПК).
fn place(conn: &Connection, e: &Row) -> Result<String> {
    let id = s(e, "id");
    if id.starts_with("cik:") {
        return Ok(s(e, "address").replace("община ", "").trim().to_string());
    }
    if id.starts_with("kpk:") {
        let d: Option<String> = conn
            .query_row("SELECT detail FROM tags WHERE entity_id = ? AND tag = 'ПЕП' AND source = 'КПК'", [id], |r| r.get(0))
            .optional()?
            .flatten();
        return Ok(d
            .and_then(|d| POST_PLACE.captures(&d).map(|m| OBSHTINA.replace_all(&m[1], "").trim().to_string()))
            .unwrap_or_default());
    }
    Ok(String::new())
}

fn coords(conn: &Connection, name: &str) -> Result<Option<(f64, f64)>> {
    let n = norm(name);
    let n = if ["столична", "софия град", "софия столица"].contains(&n.as_str()) { "софия".to_string() } else { n };
    Ok(conn.query_row("SELECT lat, lon FROM places WHERE name_norm = ?", [n], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
}

fn km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, lo1, la2, lo2) = (a.0.to_radians(), a.1.to_radians(), b.0.to_radians(), b.1.to_radians());
    let h = ((la2 - la1) / 2.0).sin().powi(2) + la1.cos() * la2.cos() * ((lo2 - lo1) / 2.0).sin().powi(2);
    6371.0 * 2.0 * h.sqrt().asin()
}

static CANDIDATE_PARTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"община [^,]+, (.+)$").unwrap());
static MP_PARTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^народен представител, (.+)").unwrap());
const PARTY_STOP: [&str; 20] = [
    "пп", "кп", "мк", "коалиция", "партия", "политическа", "за", "на", "и", "в", "от", "българия", "български", "българска", "движение",
    "местна", "инициативен", "комитет", "издигане", "сдружение",
];

/// Партии на външния обект: кандидатура (ЦИК), коалиция (НС), дарение (ЕРИК).
fn parties(conn: &Connection, eid: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = rows(conn, "SELECT party FROM donations WHERE donor_id = ?", [eid])?.iter().map(|r| s(r, "party").to_string()).collect();
    for r in rows(conn, "SELECT tag, detail FROM tags WHERE entity_id = ?", [eid])? {
        let rx = match s(&r, "tag") {
            "кандидат (местни избори)" => &*CANDIDATE_PARTY,
            "ПЕП" => &*MP_PARTY,
            _ => continue,
        };
        if let Some(m) = rx.captures(s(&r, "detail")) {
            out.push(m[1].to_string());
        }
    }
    Ok(out.into_iter().filter(|p| !p.is_empty()).collect())
}

/// schemes.party_key: значимите думи от името на партията.
pub fn party_key(name: &str) -> BTreeSet<String> {
    norm(name).split(' ').filter(|w| w.chars().count() >= 3 && !PARTY_STOP.contains(w)).map(String::from).collect()
}

// Оценка за „често име в голям град“ (измерено на 2026-12-01 срещу потвърдените с декларация пред КПК):
const IN_TR: f64 = 0.31; // дял на кандидатите (ЦИК), които изобщо имат запис в ТР
const NAME_CORR: f64 = 3.0; // реалните съименници в ТР са ~3× повече от модела с независими име/презиме/фамилия
const MUN_SAME: f64 = 0.68; // при същото лице: фирма в общината на кандидатурата/длъжността
const MIN_LIKELY: f64 = 0.9; // „много вероятно“ само при оценка поне толкова

/// Честоти на име, презиме и фамилия по пол сред лицата с три имена в ТР (само имената; ЕГН не участва).
struct NameModel {
    n: HashMap<char, f64>,
    f: HashMap<(char, usize, String), f64>,
}

// shortcut: моделът се смята веднъж за процеса (сменя се само при внос в ТР); след внос – рестарт на сайта
static NAMES: LazyLock<Mutex<HashMap<String, std::sync::Arc<NameModel>>>> = LazyLock::new(Mutex::default);

fn name_model(conn: &Connection) -> Result<std::sync::Arc<NameModel>> {
    let key: String = conn.query_row("PRAGMA database_list", [], |r| r.get(2))?;
    if let Some(m) = NAMES.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(m.clone());
    }
    let mut m = NameModel { n: HashMap::new(), f: HashMap::new() };
    let mut stmt = conn.prepare("SELECT name_norm FROM entities WHERE id LIKE 'p:%'")?;
    let mut q = stmt.query([])?;
    while let Some(r) = q.next()? {
        let nm: Option<String> = r.get(0)?;
        let p: Vec<&str> = nm.as_deref().unwrap_or("").split_whitespace().collect();
        if p.len() == 3 {
            let g = if p[2].ends_with('а') { 'f' } else { 'm' };
            *m.n.entry(g).or_default() += 1.0;
            for (i, w) in p.iter().enumerate() {
                *m.f.entry((g, i, w.to_string())).or_default() += 1.0;
            }
        }
    }
    let m = std::sync::Arc::new(m);
    NAMES.lock().unwrap_or_else(|e| e.into_inner()).insert(key, m.clone());
    Ok(m)
}

/// Строи модела на имената предварително (иначе първото отваряне на „Съвпадения“ чака ~50 s).
pub fn warm(conn: &Connection) -> Result<()> {
    name_model(conn).map(|_| ())
}

/// Очакван брой хора с това име в ТР (от честотите), без самото лице. None при име, различно от три думи.
fn expected_namesakes(conn: &Connection, name: &str) -> Result<Option<f64>> {
    let n = norm(name);
    let p: Vec<&str> = n.split_whitespace().collect();
    if p.len() != 3 {
        return Ok(None);
    }
    let m = name_model(conn)?;
    let g = if p[2].ends_with('а') { 'f' } else { 'm' };
    let total = m.n.get(&g).copied().unwrap_or(0.0);
    if total == 0.0 {
        return Ok(None);
    }
    let fr = |i: usize| m.f.get(&(g, i, p[i].to_string())).copied().unwrap_or(0.0) / total;
    Ok(Some(NAME_CORR * total * fr(0) * fr(1) * fr(2)))
}

/// Оценена вероятност, че единственият съименник в ТР с фирма в общината е същото лице.
fn likelihood(conn: &Connection, name: &str, place_norm: &str, companies: usize) -> Result<Option<f64>> {
    let Some(lam) = expected_namesakes(conn, name)? else { return Ok(None) };
    let mut odds = IN_TR / ((1.0 - IN_TR) * lam.max(1e-4));
    let total: i64 = conn.query_row("SELECT count(*) FROM company_place", [], |r| r.get(0))?;
    let here: i64 = conn.query_row("SELECT count(*) FROM company_place WHERE place = ?", [place_norm], |r| r.get(0))?;
    if total > 0 && here > 0 {
        odds *= MUN_SAME / (1.0 - (1.0 - here as f64 / total as f64).powi(companies.max(1) as i32));
    }
    Ok(Some(odds / (1.0 + odds)))
}

/// Признак: (текст, за/против/няма с какво да се сравни, тегло).
pub type Signal = (String, Option<bool>, i64);

struct Seat {
    place: String,
    at: Option<(f64, f64)>,
}

/// Общината от ЦИК/КПК срещу седалищата на фирмите на лицето в ТР.
fn mun_signal(conn: &Connection, mun: &str, seats: &[Seat]) -> Result<Signal> {
    let here = coords(conn, mun)?;
    let near: Vec<&str> = seats
        .iter()
        .filter(|s| s.place == norm(mun) || matches!((here, s.at), (Some(h), Some(a)) if km(h, a) <= 20.0))
        .map(|s| s.place.as_str())
        .collect();
    if let Some(first) = near.first() {
        if *first == "софия" {
            return Ok((format!("фирма в София ({mun}); там са много фирми – слабо"), Some(true), WEAK));
        }
        return Ok((format!("фирма в {first} (общината е {mun})"), Some(true), HARD));
    }
    if let Some(h) = here {
        if seats.iter().all(|s| s.at.is_some_and(|a| km(h, a) > 100.0)) {
            let places: BTreeSet<&str> = seats.iter().map(|s| s.place.as_str()).collect();
            let far: Vec<&str> = places.into_iter().take(3).collect();
            return Ok((format!("фирмите са далеч от {mun}: {}", far.join(", ")), Some(false), WEAK));
        }
    }
    Ok((format!("няма фирма в {mun}"), Some(false), WEAK))
}

fn entity(conn: &Connection, id: &str) -> Result<Option<Row>> {
    Ok(rows(conn, "SELECT * FROM entities WHERE id = ?", [id])?.into_iter().next())
}

/// Независими признаци за самоличност; тегло: 1 слаб, 2 силен, 3 решаващ.
pub fn evidence(conn: &Connection, ext_id: &str, tr_id: &str) -> Result<Vec<Signal>> {
    let (Some(e), Some(t)) = (entity(conn, ext_id)?, entity(conn, tr_id)?) else { return Ok(vec![]) };
    let mut out: Vec<Signal> = vec![];
    let (en, tn) = (norm(s(&e, "name")), norm(s(&t, "name")));
    let country = s(&e, "country").to_lowercase();
    let foreign = !country.is_empty() && !["bg", "bulgaria", "българия"].iter().any(|k| country.contains(k));
    let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [s(&t, "name_norm")], |r| r.get(0))?) };
    if s(&t, "kind") == "company" {
        let same = [core_name(&tn), translit(&core_name(&tn))].contains(&core_name(&en));
        out.push((if same { "същото име на фирма".into() } else { format!("различно име: {}", s(&e, "name")) }, Some(same), WEAK));
        let n = count("SELECT count(*) FROM entities WHERE name_norm = ? AND id LIKE 'c:%'")?;
        if n > 1 {
            out.push((format!("фирми със същото име в ТР: {n}"), Some(false), WEAK));
        }
        if foreign {
            out.push((format!("регистрирана в чужбина ({country}), а в ТР е българска фирма"), Some(false), HARD));
        }
    } else {
        let same = en == tn || en == translit(&tn);
        let three = en.split_whitespace().count() >= 3;
        out.push(match (same, three) {
            (false, _) => ("името не е напълно същото".into(), Some(false), WEAK),
            (true, true) => ("три имена, напълно еднакви".into(), Some(true), WEAK),
            (true, false) => ("само две имена: слабо".into(), None, WEAK),
        });
        let n = count("SELECT count(*) FROM entities WHERE name_norm = ? AND id LIKE 'p:%'")?;
        if n <= 1 {
            out.push(("единствен с това име в ТР".into(), Some(true), if three && same { HARD } else { WEAK }));
        } else {
            out.push((format!("съименници в ТР: {}", n - 1), Some(false), if n >= 4 { HARD } else { WEAK }));
        }
        if foreign && s(&t, "country").is_empty() {
            out.push((format!("чуждо гражданство ({country}), в ТР без такова"), Some(false), WEAK));
        }
    }
    let (ext_c, tr_c) = (companies(conn, ext_id)?, companies(conn, tr_id)?);
    // shortcut: при няколко общи фирми Python показва произволна (ред на set); тук – първата по ЕИК
    if let Some(common) = ext_c.intersection(&tr_c).next() {
        let name: Option<String> = conn.query_row("SELECT name FROM entities WHERE id = ?", [common], |r| r.get(0)).optional()?;
        let doc = if ext_id.starts_with("kpk:") { " (декларирана пред КПК)" } else { "" };
        out.push((format!("обща фирма: {}{doc}", name.unwrap_or_else(|| common.clone())), Some(true), HARD));
    } else if !ext_c.is_empty() {
        out.push(("няма обща фирма".into(), Some(false), WEAK));
    }
    let seats: Vec<Seat> = if tr_c.is_empty() {
        vec![]
    } else {
        let qm = vec!["?"; tr_c.len()].join(",");
        rows(
            conn,
            &format!("SELECT cp.place, p.lat, p.lon FROM company_place cp LEFT JOIN places p ON p.name_norm = cp.place WHERE cp.entity_id IN ({qm})"),
            rusqlite::params_from_iter(&tr_c),
        )?
        .iter()
        .map(|r| Seat {
            place: s(r, "place").to_string(),
            at: r.get("lat").and_then(Value::as_f64).zip(r.get("lon").and_then(Value::as_f64)),
        })
        .collect()
    };
    let mun = place(conn, &e)?;
    let mut mun_ok = false;
    if !mun.is_empty() && !seats.is_empty() {
        let sig = mun_signal(conn, &mun, &seats)?;
        mun_ok = sig.1 == Some(true) && sig.2 == HARD;
        let head = sig.0.split(" (").next().unwrap_or("");
        let place_norm = head.strip_prefix("фирма в ").unwrap_or(head).to_string();
        out.push(sig);
        // често име в голям град: името и общината заедно не стигат за „много вероятно“
        let uniq = out.iter().position(|x| x.0 == "единствен с това име в ТР" && x.2 == HARD);
        let p = match uniq {
            Some(_) if mun_ok => likelihood(conn, s(&e, "name"), &place_norm, tr_c.len())?,
            _ => None,
        };
        match (p, uniq) {
            (Some(p), Some(u)) if p < MIN_LIKELY => {
                out[u] = ("единствен с това име в ТР".into(), Some(true), WEAK);
                let lam = expected_namesakes(conn, s(&e, "name"))?.unwrap_or(0.0);
                out.push((format!("често име в голям град: очаквани ~{lam:.1} съименника в ТР, оценка {:.0}%", p * 100.0), Some(false), WEAK));
            }
            (Some(p), _) => out.push((format!("рядко име за общината: оценка {:.0}%", p.min(0.99) * 100.0), None, WEAK)),
            _ => {}
        }
    } else if ext_id.starts_with("icij:") && !s(&e, "address").is_empty() && !seats.is_empty() {
        let addr = format!(" {} ", norm(s(&e, "address")));
        let hit = seats.iter().find(|x| addr.contains(&format!(" {} ", x.place)) || addr.contains(&format!(" {} ", translit(&x.place))));
        out.push(match hit {
            Some(h) => (format!("адресът в ICIJ е в {}, където е фирмата", h.place), Some(true), HARD),
            None => ("адресът в ICIJ не е при фирмите".into(), Some(false), WEAK),
        });
    }
    // рождена дата: само публикувана; в ТР няма (при чужденците е хеширана и не се пипа)
    let others: Vec<String> = rows(conn, "SELECT src FROM links WHERE dst = ? AND role = ? AND src != ?", params![tr_id, MATCH_ROLE, ext_id])?
        .iter()
        .map(|r| s(r, "src").to_string())
        .collect();
    if s(&t, "kind") == "person" {
        if let Some(born) = birth(conn, ext_id)? {
            let first: Option<String> = conn.query_row(
                "SELECT min(since) FROM links WHERE src = ? AND since != '' AND role NOT LIKE '≈%'",
                [tr_id],
                |r| r.get(0),
            )?;
            let adult = format!("{}{}", born[..4].parse::<i64>().unwrap_or(0) + 18, &born[4..]);
            match first.filter(|f| !f.is_empty()) {
                Some(f) if crate::util::take(&f, 10) < adult.as_str() => {
                    out.push((format!("роля в ТР от {}, преди пълнолетие (роден(а) {born})", crate::util::take(&f, 10)), Some(false), HARD))
                }
                _ => out.push((format!("роден(а) {born}; в ТР няма дата за сравнение"), None, WEAK)),
            }
            for o in &others {
                if let Some(b) = birth(conn, o)?.filter(|b| *b != born) {
                    out.push((format!("друго лице със същото име, родено {b}, също сочи към него"), Some(false), HARD));
                    break;
                }
            }
        }
    }
    // друга кандидатура със същото име в далечна община: и двете не могат да са това лице
    if ext_id.starts_with("cik:") && !mun.is_empty() {
        let here = coords(conn, &mun)?;
        for o in others.iter().filter(|o| o.starts_with("cik:")) {
            let om = match entity(conn, o)? {
                Some(oe) => place(conn, &oe)?,
                None => String::new(),
            };
            let there = if om.is_empty() { None } else { coords(conn, &om)? };
            if let (Some(h), Some(t)) = (here, there) {
                if km(h, t) > 50.0 {
                    out.push((format!("друга кандидатура със същото име в община {om}"), Some(false), if mun_ok { WEAK } else { HARD }));
                    break;
                }
            }
        }
    }
    // партия: същата партия и в друг източник, свързан с лицето или (дарител) с фирмите му
    let mine = parties(conn, ext_id)?;
    if !mine.is_empty() {
        let keys: BTreeSet<String> = mine.iter().flat_map(|p| party_key(p)).collect();
        let mut srcs = others.clone();
        for c in &tr_c {
            srcs.extend(
                rows(conn, "SELECT src FROM links WHERE dst = ? AND role = ? AND src LIKE 'don:%'", params![c, MATCH_ROLE])?
                    .iter()
                    .map(|r| s(r, "src").to_string()),
            );
        }
        'outer: for o in &srcs {
            for p in parties(conn, o)? {
                if !party_key(&p).is_disjoint(&keys) {
                    out.push((format!("същата партия и в друг източник: {p}"), Some(true), WEAK));
                    break 'outer;
                }
            }
        }
    }
    // семейство: кандидат от същата ОИК със същата фамилия, чието съвпадение е в същата фирма
    if ext_id.starts_with("cik:") && !tr_c.is_empty() && s(&t, "kind") == "person" {
        let oik = ext_id.split(':').nth(1).unwrap_or("");
        let sn = surname(s(&e, "name"));
        for r in rows(
            conn,
            "SELECT src, dst FROM links WHERE src >= ? AND src < ? AND role = ? AND src != ?",
            params![format!("cik:{oik}:"), format!("cik:{oik};"), MATCH_ROLE, ext_id],
        )? {
            let oname = s(&r, "src").splitn(3, ':').nth(2).unwrap_or("");
            if !sn.is_empty() && s(&r, "dst") != tr_id && surname(oname) == sn && !companies(conn, s(&r, "dst"))?.is_disjoint(&tr_c) {
                out.push((format!("кандидат със същата фамилия ({oname}) е в същата фирма"), Some(true), WEAK));
                break;
            }
        }
    }
    Ok(out)
}

const DECISIVE: i64 = 3;

/// (confidence, ниво, причини) от признаците. 100 само с документ или решение на журналист.
pub fn classify(signals: &[Signal], decision: Option<&str>, documented: bool) -> (i64, &'static str, Vec<String>) {
    let mut sorted: Vec<&Signal> = signals.iter().collect();
    sorted.sort_by_key(|x| (-x.2, x.1.is_none())); // стабилно, като sorted(key=(-тегло, без извод))
    let reasons = sorted
        .iter()
        .map(|(t, ok, _)| format!("{}{t}", match ok { Some(true) => "✓ ", Some(false) => "✕ ", None => "– " }))
        .collect();
    let against = |w: i64| signals.iter().any(|x| x.1 == Some(false) && x.2 >= w);
    if decision == Some("rejected") || against(DECISIVE) {
        return (0, "различни лица", reasons);
    }
    if decision == Some("confirmed") || documented {
        return (100, "потвърдено", reasons);
    }
    if against(HARD) {
        return (30, "съмнително", reasons);
    }
    if signals.iter().filter(|x| x.1 == Some(true) && x.2 >= HARD).count() >= 2 {
        return (90, "много вероятно", reasons);
    }
    (60, "възможно", reasons)
}

pub fn assess(conn: &Connection, ext_id: &str, tr_id: &str, decision: Option<&str>) -> Result<(i64, &'static str, Vec<String>)> {
    let sig = evidence(conn, ext_id, tr_id)?;
    let documented = ext_id.starts_with("kpk:") && sig.iter().any(|x| x.1 == Some(true) && x.0.contains("КПК"));
    Ok(classify(&sig, decision, documented))
}

/// Изводът за всяко ≈ съвпадение наново: confidence = нивото, note = нивото и причините. Брой по ниво.
pub fn reassess(conn: &Connection) -> Result<HashMap<&'static str, usize>> {
    let dec: HashMap<(String, String), String> = rows(conn, "SELECT * FROM match_decisions", [])?
        .into_iter()
        .map(|r| ((s(&r, "ext_id").to_string(), s(&r, "tr_id").to_string()), s(&r, "status").to_string()))
        .collect();
    let pairs = rows(conn, "SELECT src, dst FROM links WHERE role = ?", [MATCH_ROLE])?;
    let status_of = |r: &Row| dec.get(&(s(r, "src").to_string(), s(r, "dst").to_string())).map(String::as_str);
    // признаците се смятат паралелно (по връзка само за четене на ядро) от състоянието преди промените;
    // записват се после наведнъж. В Python бяха последователно, с изтриванията между тях: резултатът е същият,
    // освен ако изтрито съвпадение е сменило „други лица със същото име“ за следващо (рядко).
    let assessed: Vec<(i64, &'static str, Vec<String>)> = match conn.path().filter(|p| !p.is_empty()) {
        Some(path) if pairs.len() > 200 => {
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
            let chunk = pairs.len().div_ceil(threads);
            std::thread::scope(|sc| {
                let jobs: Vec<_> = pairs
                    .chunks(chunk)
                    .map(|part| {
                        sc.spawn(move || -> Result<Vec<_>> {
                            let ro = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                            ro.busy_timeout(std::time::Duration::from_secs(30))?;
                            part.iter().map(|r| assess(&ro, s(r, "src"), s(r, "dst"), status_of(r))).collect()
                        })
                    })
                    .collect();
                jobs.into_iter().map(|j| j.join().map_err(|_| anyhow::anyhow!("нишката за оценка спря"))?).collect::<Result<Vec<Vec<_>>>>()
            })?
            .into_iter()
            .flatten()
            .collect()
        }
        _ => pairs.iter().map(|r| assess(conn, s(r, "src"), s(r, "dst"), status_of(r))).collect::<Result<_>>()?,
    };
    let mut count = HashMap::new();
    for (r, (c, name, reasons)) in pairs.iter().zip(assessed) {
        let (src, dst) = (s(r, "src"), s(r, "dst"));
        let status = status_of(r);
        *count.entry(name).or_default() += 1;
        if c == 0 {
            conn.execute("DELETE FROM links WHERE src = ? AND dst = ? AND role = ?", params![src, dst, MATCH_ROLE])?;
        } else if status == Some("confirmed") {
            conn.execute("UPDATE links SET confidence = 100 WHERE src = ? AND dst = ? AND role = ?", params![src, dst, MATCH_ROLE])?;
        } else {
            let word = if c == 90 { "най-вероятно същото лице" } else { name };
            conn.execute(
                "UPDATE links SET confidence = ?, note = ? WHERE src = ? AND dst = ? AND role = ?",
                params![c, format!("{word}: {}", reasons.join("; ")), src, dst, MATCH_ROLE],
            )?;
        }
    }
    Ok(count)
}

/// Признаците като JSON [текст, за/против/null, тегло] за шаблона.
pub fn evidence_json(conn: &Connection, ext_id: &str, tr_id: &str) -> Result<Value> {
    Ok(evidence(conn, ext_id, tr_id)?.into_iter().map(|(t, ok, w)| json!([t, ok, w])).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_signals() {
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name, name_norm, address) VALUES
               ('cik:1:Иван Петров Иванов', 'person', 'Иван Петров Иванов', 'иван петров иванов', 'община Смолян'),
               ('p:1', 'person', 'Иван Петров Иванов', 'иван петров иванов', NULL),
               ('c:1', 'company', 'АЛФА', 'алфа', NULL);
             INSERT INTO links(src, dst, role, since, source) VALUES('p:1', 'c:1', 'управител', '2015-01-01', 'ТР');
             INSERT INTO places VALUES('смолян', 'Смолян', 41.57, 24.71);
             INSERT INTO company_place VALUES('c:1', 'смолян');
             INSERT INTO tags VALUES('cik:1:Иван Петров Иванов', 'кандидат (местни избори)', 'община Смолян, ПП ГЕРБ', 'ЦИК'),
               ('cik:1:Иван Петров Иванов', 'ПЕП', 'роден(а) 2000-05-01', 'ЦИК');",
        )
        .unwrap();
        let sig = evidence(&c, "cik:1:Иван Петров Иванов", "p:1").unwrap();
        let texts: Vec<&str> = sig.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(texts[0], "три имена, напълно еднакви");
        assert!(texts.contains(&"фирма в смолян (общината е Смолян)"), "{texts:?}");
        assert!(sig.iter().any(|x| x.0.starts_with("роля в ТР от 2015-01-01, преди пълнолетие") && x.1 == Some(false) && x.2 == HARD), "{texts:?}");
        assert_eq!(party_key("ПП ГЕРБ"), BTreeSet::from(["герб".to_string()]));
        assert!(km((42.7, 23.3), (42.15, 24.75)) > 100.0);
    }
}

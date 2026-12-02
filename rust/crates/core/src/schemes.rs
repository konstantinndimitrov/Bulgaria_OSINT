//! Сигнали за задкулисни схеми (bgosint/schemes.py): власт или влияние, насочено към пари за свои хора.
//! Всеки сигнал е повод за проверка, не доказателство.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use anyhow::Result;
use chrono::{Duration, NaiveDate};
use regex::Regex;
use rusqlite::{params, Connection};

use crate::analysis::add;
use crate::declarations::{self, surname, Filter};
use crate::labels::{MATCH_ROLE, STRONG};
use crate::matching::party_key;
use crate::names::{core_name, norm};
use crate::util::{f, is_null, py, s, take};
use crate::{rows, Row};

const BGN: f64 = 1.95583;
// shortcut: праговете на ЗОП (чл. 20) в лева, превърнати в евро; при нови прагове след еврото – да се обновят
const THRESHOLDS_BGN: [f64; 7] = [30_000.0, 50_000.0, 70_000.0, 140_000.0, 270_000.0, 1_000_000.0, 5_000_000.0];
const NEAR: f64 = 0.85; // „малко под прага“: от 85% до прага
const SPLIT_MIN: usize = 3; // отделни процедури в рамките на 365 дни
const SPLIT_SHARE: f64 = 0.5; // и поне половината от всички процедури между двамата за това време
const PARKED_YEARS: i64 = 6; // най-дълъг срок между прехвърлянето и връщането
pub const TERM_START: &str = "2023-11-01"; // мандатът на кметовете от изборите през 2023 г.
const DONATION_DAYS: i64 = 3 * 365; // дарение до 3 години преди поръчката
pub const MUNICIPAL_POSTS: [&str; 4] = ["общински съветник", "кмет", "секретар на община", "председател на общински съвет"];
const SMALL_STAFF_MAX: i64 = 2;
const SMALL_STAFF_MONEY: f64 = 100_000.0; // € поръчки в годината на отчета или в следващата

fn money(v: f64) -> String {
    format!("{} €", crate::util::money(v))
}

/// „ОБЩИНА СМОЛЯН“ -> „смолян“, „СТОЛИЧНА ОБЩИНА“ -> „столична“; иначе None.
pub fn municipality_of(buyer: &str) -> Option<String> {
    let n = core_name(buyer);
    n.strip_prefix("община ").or_else(|| n.strip_suffix(" община")).map(String::from)
}

pub fn run(conn: &Connection) -> Result<()> {
    own_institution(conn)?;
    parked_ownership(conn)?;
    split_threshold(conn)?;
    donation_to_ruling(conn)?;
    kpk_stake_relative(conn)?;
    small_staff(conn, &mut |e, code, d, w| add(conn, e, code, d, w))
}

/// (начало, край) на длъжността. Начало: встъпителната декларация (до 60 дни преди нея), а за общинските длъжности
/// без такава – началото на мандата от изборите през 2023 г. Край: декларацията при напускане.
pub fn term(conn: &Connection, oid: &str, municipal: bool) -> Result<(Option<String>, Option<String>)> {
    let (start, end): (Option<String>, Option<String>) = conn.query_row(
        "SELECT date(min(nullif(start, '')), '-60 days'), max(end) FROM positions WHERE entity_id = ? AND source = 'КПК'",
        [oid],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((start.or_else(|| municipal.then(|| TERM_START.to_string())), end))
}

pub static YEAR_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\(\d{4}\)$").unwrap());

fn own_institution(conn: &Connection) -> Result<()> {
    // без прехвърлените (вече не са негови); дяловете на лицето и на свързаните с него, отделно: OR в JOIN обхожда всичко
    let roles = "'декларирани дялове (КПК)','декларирани акции (КПК)'";
    let official = "декларира участие на";
    for r in rows(
        conn,
        &format!(
            "SELECT t.entity_id oid, e.name, t.detail, l.dst cid, l.role FROM tags t JOIN entities e ON e.id = t.entity_id
               CROSS JOIN links l ON l.src = t.entity_id AND l.role IN ({roles}) AND l.dst LIKE 'c:%'
               WHERE t.tag = 'ПЕП' AND t.source = 'КПК'
             UNION
             SELECT t.entity_id, e.name, t.detail, l.dst, l.role FROM tags t JOIN entities e ON e.id = t.entity_id
               CROSS JOIN links f ON f.dst = t.entity_id AND f.role = '{official}'
               CROSS JOIN links l ON l.src = f.src AND l.role IN ({roles}) AND l.dst LIKE 'c:%'
               WHERE t.tag = 'ПЕП' AND t.source = 'КПК'"
        ),
        [],
    )? {
        let head = YEAR_SUFFIX.replace(s(&r, "detail"), "").to_string();
        let Some((pos, inst)) = head.split_once(", ").filter(|(_, i)| !i.is_empty()) else { continue };
        let municipal = MUNICIPAL_POSTS.iter().any(|p| pos.to_lowercase().contains(p));
        let inst_n = norm(inst);
        // броят се само поръчките, спечелени докато лицето е на поста; спечелените преди мандата – само се споменават
        let (start, end) = term(conn, s(&r, "oid"), municipal)?;
        for k in rows(
            conn,
            "SELECT buyer_name, sum(date BETWEEN ?1 AND ?2) n, sum(CASE WHEN date BETWEEN ?1 AND ?2 THEN value END) v,
                    min(CASE WHEN date BETWEEN ?1 AND ?2 THEN date END) a, max(CASE WHEN date BETWEEN ?1 AND ?2 THEN date END) b,
                    sum(date < ?1) before FROM public_contracts
             WHERE winner_id = ?3 AND id NOT LIKE 'isun:%' GROUP BY buyer_name",
            params![start.as_deref().unwrap_or("0000"), end.as_deref().unwrap_or("9999"), s(&r, "cid")],
        )? {
            if f(&k, "n") == 0.0 {
                continue;
            }
            let buyer = s(&k, "buyer_name");
            let hit = if municipal {
                municipality_of(buyer) == Some(municipality_of(inst).unwrap_or_else(|| core_name(inst)))
            } else {
                // конкретна институция (не категория като „Училища“): името ѝ се съдържа в името на възложителя
                inst_n.chars().count() >= 12 && norm(buyer).contains(&inst_n)
            };
            if hit {
                let before = if f(&k, "before") != 0.0 { format!(", още {} преди мандата (не се броят)", py(k.get("before"))) } else { String::new() };
                add(
                    conn,
                    s(&r, "cid"),
                    "own_institution",
                    &format!(
                        "{} ({head}) е декларирал(а) пред КПК {} във фирмата, {} поръчки за {} от {} по време на мандата между {} и {}{before}",
                        py(r.get("name")),
                        s(&r, "role").replace(" (КПК)", ""),
                        py(k.get("n")),
                        money(f(&k, "v")),
                        py(k.get("buyer_name")),
                        take(s(&k, "a"), 4),
                        take(s(&k, "b"), 4)
                    ),
                    5,
                )?;
            }
        }
    }
    Ok(())
}

static TRANSFER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^прехвърлен дял: (.+?) → (.+?) \(").unwrap());

fn day(d: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(take(d, 10), "%Y-%m-%d").ok()
}

type Transfer = (String, String, String);

fn parked_ownership(conn: &Connection) -> Result<()> {
    // фирма -> [(дата, от кого, на кого)] по реда на първата поява
    let mut transfers: Vec<(String, Vec<Transfer>)> = vec![];
    for r in rows(conn, "SELECT entity_id, date, text FROM events WHERE kind = 'add' AND text LIKE 'прехвърлен дял:%'", [])? {
        let Some(m) = TRANSFER.captures(s(&r, "text")) else { continue };
        if s(&r, "date").is_empty() {
            continue;
        }
        let t = (s(&r, "date").to_string(), m[1].trim().to_string(), m[2].trim().to_string());
        match transfers.iter_mut().find(|x| x.0 == s(&r, "entity_id")) {
            Some(x) => x.1.push(t),
            None => transfers.push((s(&r, "entity_id").to_string(), vec![t])),
        }
    }
    let political: HashSet<String> = rows(
        conn,
        &format!(
            "SELECT DISTINCT p.name FROM tags t JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
             JOIN entities p ON p.id = m.dst WHERE t.tag IN ('ПЕП', 'кандидат (местни избори)')"
        ),
        [],
    )?
    .iter()
    .map(|r| norm(s(r, "name")))
    .collect();
    for (cid, mut ts) in transfers {
        ts.sort();
        for (i, (d1, a, b)) in ts.iter().enumerate() {
            if norm(a) == norm(b) || surname(a).is_empty() || surname(a) != surname(b) {
                continue;
            }
            let Some(back) = ts[i + 1..].iter().find(|(_, a2, b2)| norm(a2) == norm(b) && norm(b2) == norm(a)).map(|x| x.0.clone()) else { continue };
            match (day(&back), day(d1)) {
                (Some(x), Some(y)) if x - y <= Duration::days(365 * PARKED_YEARS) => {}
                _ => continue,
            }
            let (n, v): (i64, Option<f64>) = conn.query_row(
                "SELECT count(*) n, sum(value) v FROM public_contracts WHERE winner_id = ? AND date >= ? AND date < ? AND id NOT LIKE 'isun:%'",
                params![cid, d1, back],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if n == 0 {
                continue;
            }
            let pol = political.contains(&norm(a));
            let extra = if pol { format!(", {a} е политически ангажиран(а) (≈ по име)") } else { String::new() };
            add(
                conn,
                &cid,
                "parked_ownership",
                &format!("{a} прехвърля дяла на {b} ({d1}) и го получава обратно ({back}), междувременно {n} поръчки за {}{extra}", money(v.unwrap_or(0.0))),
                if pol { 4 } else { 3 },
            )?;
        }
    }
    Ok(())
}

/// (дата, номер, стойност, възложител) – сравнява се като кортеж в Python.
type Hit = (String, String, f64, String);

fn plus_year(d: &str) -> String {
    day(d).map_or(String::new(), |x| (x + Duration::days(365)).format("%Y-%m-%d").to_string())
}

/// Праговете по ЗОП в евро (закръглени до цент, като в Python).
pub fn thresholds_eur() -> Vec<f64> {
    THRESHOLDS_BGN.iter().map(|t| format!("{:.2}", t / BGN).parse().unwrap_or(0.0)).collect()
}

fn split_threshold(conn: &Connection) -> Result<()> {
    let limits = thresholds_eur();
    let mut pairs: Vec<((String, String, usize), Vec<Hit>)> = vec![];
    let mut pos: HashMap<(String, String, usize), usize> = HashMap::new();
    let mut every: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
    for r in rows(
        conn,
        "SELECT buyer_id, buyer_name, winner_id, date, notice, value FROM public_contracts
         WHERE buyer_id IS NOT NULL AND winner_id IS NOT NULL AND value > 0 AND date != '' AND id NOT LIKE 'isun:%'",
        [],
    )? {
        let (buyer, winner, date) = (s(&r, "buyer_id").to_string(), s(&r, "winner_id").to_string(), s(&r, "date").to_string());
        let notice = if s(&r, "notice").is_empty() { date.clone() } else { s(&r, "notice").to_string() };
        every.entry((buyer.clone(), winner.clone())).or_default().push((date.clone(), notice.clone()));
        let v = f(&r, "value");
        for (ti, t) in limits.iter().enumerate() {
            if NEAR * t <= v && v <= t * 1.001 {
                let key = (buyer.clone(), winner.clone(), ti);
                let i = *pos.entry(key.clone()).or_insert_with(|| {
                    pairs.push((key, vec![]));
                    pairs.len() - 1
                });
                pairs[i].1.push((date.clone(), notice.clone(), v, py(r.get("buyer_name"))));
            }
        }
    }
    for ((buyer, winner, ti), mut hits) in pairs {
        hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.total_cmp(&b.2)).then(a.3.cmp(&b.3)));
        let notices = |w: &[Hit]| w.iter().map(|x| x.1.clone()).collect::<BTreeSet<_>>().len();
        let mut best: Vec<Hit> = vec![];
        for i in 0..hits.len() {
            let end = plus_year(&hits[i].0);
            let window: Vec<Hit> = hits[i..].iter().filter(|x| x.0 <= end).cloned().collect();
            if notices(&window) > notices(&best) {
                best = window;
            }
        }
        let n = notices(&best);
        if n < SPLIT_MIN {
            continue;
        }
        let (a, b) = (best[0].0.clone(), plus_year(&best[0].0));
        let total: BTreeSet<&String> = every[&(buyer.clone(), winner.clone())].iter().filter(|(d, _)| a <= *d && *d <= b).map(|x| &x.1).collect();
        if n as f64 >= SPLIT_SHARE * total.len() as f64 {
            let t = limits[ti];
            add(
                conn,
                &winner,
                "split_threshold",
                &format!(
                    "{n} отделни поръчки от {} за една година, между {} и {}, всяка малко под прага {} ({} лв.), общо {}",
                    best[0].3,
                    take(&best[0].0, 10),
                    take(&best[best.len() - 1].0, 10),
                    money(t),
                    crate::util::money(t * BGN),
                    money(best.iter().map(|x| x.2).sum())
                ),
                3,
            )?;
        }
    }
    Ok(())
}

fn donation_to_ruling(conn: &Connection) -> Result<()> {
    let mayors: HashMap<String, Row> = rows(conn, "SELECT * FROM mayors", [])?.into_iter().map(|r| (norm(s(&r, "municipality")), r)).collect();
    if mayors.is_empty() {
        return Ok(());
    }
    let donors = rows(
        conn,
        &format!(
            "SELECT m.dst cid, d.date, d.party, d.donor_name, d.amount + d.value amt FROM donations d
               JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} AND m.dst LIKE 'c:%'
             UNION
             SELECT l.dst, d.date, d.party, d.donor_name, d.amount + d.value FROM donations d
               JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
               JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%' AND l.role != 'изпълнител по поръчка'
               AND l.until IS NULL"
        ),
        [],
    )?;
    let mut seen = HashSet::new();
    for r in donors {
        if s(&r, "date").is_empty() {
            continue;
        }
        let key = party_key(s(&r, "party"));
        for k in rows(
            conn,
            "SELECT buyer_name, count(*) n, sum(value) v, min(date) a FROM public_contracts
             WHERE winner_id = ? AND date >= ? AND date >= ? AND date <= date(?, '+' || ? || ' days') GROUP BY buyer_name",
            params![s(&r, "cid"), TERM_START, s(&r, "date"), s(&r, "date"), DONATION_DAYS],
        )? {
            let Some(mayor) = municipality_of(s(&k, "buyer_name")).and_then(|m| mayors.get(&m)) else { continue };
            let id = (s(&r, "cid").to_string(), s(&k, "buyer_name").to_string(), s(&r, "party").to_string());
            if !key.is_disjoint(&party_key(s(mayor, "party"))) && !seen.contains(&id) {
                seen.insert(id);
                add(
                    conn,
                    s(&r, "cid"),
                    "donation_to_ruling",
                    &format!(
                        "{} дарява {} на {} ({}), после {} поръчки за {} от {}, чийто кмет ({}) е от {}, дарителят е свързан с фирмата по име (≈)",
                        py(r.get("donor_name")),
                        money(f(&r, "amt")),
                        py(r.get("party")),
                        take(s(&r, "date"), 10),
                        py(k.get("n")),
                        money(f(&k, "v")),
                        py(k.get("buyer_name")),
                        py(mayor.get("name")),
                        py(mayor.get("party"))
                    ),
                    4,
                )?;
            }
        }
    }
    Ok(())
}

fn kpk_stake_relative(conn: &Connection) -> Result<()> {
    for ch in declarations::changes(conn, Filter::All)? {
        let st = |k: &str| ch[k].as_str().unwrap_or("").to_string();
        for o in ch["relative"].as_array().into_iter().flatten() {
            let when = if ch["year_from"].is_null() { format!("за {} година", st("year")) } else { format!("от {} до {} година", st("year_from"), st("year")) };
            let since = o["since"].as_str().filter(|x| !x.is_empty()).map_or(String::new(), |x| format!(" (от {})", take(x, 10)));
            add(
                conn,
                &st("company_id"),
                "kpk_stake_relative",
                &format!(
                    "{} ({} в декларацията пред КПК {when}), деклариран притежател {}, сега в ТР {} е {}{since}, същата фамилия, възможен роднина (≈ само по име)",
                    st("official"),
                    st("kind"),
                    py(ch.get("holder")),
                    o["role"].as_str().unwrap_or(""),
                    o["name"].as_str().unwrap_or("")
                ),
                3,
            )?;
        }
    }
    Ok(())
}

/// Фирма почти без персонал (по годишния отчет), която печели големи поръчки. add(обект, код, подробности, тегло).
pub fn small_staff(conn: &Connection, add: &mut dyn FnMut(&str, &str, &str, i64) -> Result<()>) -> Result<()> {
    for fin in rows(conn, "SELECT * FROM financials WHERE no_activity = 1 OR staff_costs = 0 OR employees <= ?", [SMALL_STAFF_MAX])? {
        let Ok(y) = s(&fin, "year").parse::<i64>() else { continue };
        let (n, v): (i64, Option<f64>) = conn.query_row(
            "SELECT count(*) n, sum(value) v FROM public_contracts WHERE winner_id = ? AND id NOT LIKE 'isun:%' AND date >= ? AND date < ?",
            params![s(&fin, "company_id"), y.to_string(), (y + 2).to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let v = v.unwrap_or(0.0);
        if n == 0 || v < SMALL_STAFF_MONEY {
            continue;
        }
        let employees = fin.get("employees").and_then(|e| e.as_i64());
        let why = if f(&fin, "no_activity") != 0.0 {
            "декларирана липса на дейност".to_string()
        } else if !is_null(&fin, "employees") && employees.is_some_and(|e| e <= SMALL_STAFF_MAX) {
            format!("{} служители", employees.unwrap_or(0))
        } else {
            "нулеви разходи за персонал".to_string()
        };
        add(
            s(&fin, "company_id"),
            "small_staff",
            &format!("годишният отчет за {y} показва {why}, данните са извлечени автоматично, проверете документа, {n} поръчки за {} през {y} и {}", money(v), y + 1),
            3,
        )?;
    }
    Ok(())
}

/// Преизчислява само флага small_staff (зависи само от отчетите).
pub fn refresh_small_staff(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM flags WHERE code = 'small_staff'", [])?;
    small_staff(conn, &mut |e, code, d, w| add(conn, e, code, d, w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_staff_flag() {
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO financials(company_id, year, staff_costs, employees, no_activity) VALUES('c:333333333', '2024', 0, NULL, 0);
             INSERT INTO contracts(id, winner_id, value, date) VALUES('fs1', 'c:333333333', 250000, '2025-03-01');",
        )
        .unwrap();
        refresh_small_staff(&c).unwrap();
        let d: String = c.query_row("SELECT detail FROM flags WHERE code='small_staff'", [], |r| r.get(0)).unwrap();
        assert_eq!(d, "годишният отчет за 2024 показва нулеви разходи за персонал, данните са извлечени автоматично, проверете документа, 1 поръчки за 250 000 € през 2024 и 2025");
        assert_eq!(municipality_of("ОБЩИНА СМОЛЯН").as_deref(), Some("смолян"));
        assert_eq!(municipality_of("СТОЛИЧНА ОБЩИНА").as_deref(), Some("столична"));
    }
}

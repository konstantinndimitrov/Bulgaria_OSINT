//! Риск при поръчки на фирми, свързани с длъжностно лице (bgosint/risk.py): две оси.
//! A. Сила на връзката L: възложителят е същата институция (1.0), подведомствена или дружество с принципал
//!    институцията (0.6); общинският съветник гласува, но не възлага (×0.5); роднина/свързано лице (×0.7).
//! B. Точки за процедурата (таван 10). R = L × min(B, 10) × V, V = 1 + log10(стойност / 70 000 €) в 0.5–2.
//! Висок: R ≥ 6. За проверка: R ≥ 2.5.
//! shortcut: праговете не са калибрирани на известни случаи; при набор от решения на КПК/АДФИ – да се изчислят наново.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::analysis::add;
use crate::labels::{MATCH_ROLE, OWNER_ROLES, STRONG};
use crate::names::{core_name, norm};
use crate::schemes::{municipality_of, term, MUNICIPAL_POSTS};
use crate::util::{f, py, s, take};
use crate::{rows, Row};

const HIGH: f64 = 6.0;
const CHECK: f64 = 2.5;
const HEADS: [&str; 8] = ["кмет", "председател", "секретар", "министър", "изпълнителен директор", "директор", "управител", "заместник"];
const COMPANY_POINTS: [(&str, i64); 9] = [
    ("split_threshold", 2), ("cover_bidder", 3), ("collusion", 3), ("bid_rotation", 3), ("donation_then_contract", 2),
    ("donation_to_ruling", 2), ("new_winner", 1), ("small_staff", 1), ("concentration", 1),
];

/// round(x, 2) в Python
fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

/// f"{x:.0%}"
fn pct(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

/// (L, описание) или None, ако възложителят няма връзка с институцията на лицето.
fn link_level(pos: &str, inst: &str, buyer_id: &str, buyer_name: &str, mun_eik: &HashMap<String, String>, owners: &HashMap<String, HashSet<String>>) -> Option<(f64, String)> {
    let pos_l = pos.to_lowercase();
    let municipal = MUNICIPAL_POSTS.iter().any(|p| pos_l.contains(p));
    let weight = if pos_l.contains("съветник") { 0.5 } else { 1.0 }; // съветът гласува бюджета, кметът възлага
    if municipal {
        let mun = municipality_of(inst).unwrap_or_else(|| core_name(inst));
        let eik = mun_eik.get(&mun);
        let district = eik.is_some_and(|e| buyer_id.starts_with(e.as_str()) && buyer_id.len() > e.len());
        if municipality_of(buyer_name).as_deref() == Some(mun.as_str()) || district {
            return Some((weight, format!("възложителят е общината, в която е {pos_l}"))); // вкл. районите (БУЛСТАТ с 13 знака)
        }
        if eik.is_some_and(|e| owners.get(buyer_id).is_some_and(|o| o.contains(e))) {
            return Some((round2(0.6 * weight), "възложителят е общинско дружество на същата община".into()));
        }
        return None;
    }
    let inst_n = norm(inst);
    if inst_n.chars().count() >= 12 && norm(buyer_name).contains(&inst_n) {
        let l = if HEADS.iter().any(|h| pos_l.contains(h)) { 1.0 } else { 0.6 };
        return Some((l, "възложителят е институцията, в която работи".into()));
    }
    None
}

struct Official {
    name: String,
    /// (длъжност, институция, година)
    posts: Vec<(String, String, Option<String>)>,
    /// (фирма, лице в ТР или None, чрез свързано лице)
    companies: BTreeSet<(String, Option<String>, bool)>,
}

static POST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?), (.+?)(?: \((\d{4})\))?$").unwrap());

fn owner_roles() -> String {
    OWNER_ROLES.iter().map(|x| format!("'{x}'")).collect::<Vec<_>>().join(",")
}

/// КПК лице -> длъжности и фирми (декларирани дялове, лично и на свързаните; роли в ТР на съвпадащото лице).
fn officials(conn: &Connection) -> Result<Vec<(String, Official)>> {
    let mut out: Vec<(String, Official)> = vec![];
    for t in rows(conn, "SELECT t.entity_id, e.name, t.detail FROM tags t JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'ПЕП' AND t.source = 'КПК'", [])? {
        let Some(m) = POST.captures(s(&t, "detail")) else { continue };
        let post = (m[1].to_string(), m[2].to_string(), m.get(3).map(|y| y.as_str().to_string()));
        let id = s(&t, "entity_id");
        let i = match out.iter().position(|o| o.0 == id) {
            Some(i) => i,
            None => {
                out.push((id.to_string(), Official { name: py(t.get("name")), posts: vec![], companies: BTreeSet::new() }));
                out.len() - 1
            }
        };
        if !out[i].1.posts.contains(&post) {
            out[i].1.posts.push(post);
        }
    }
    let roles = "'декларирани дялове (КПК)','декларирани акции (КПК)'"; // без прехвърлените
    let owner_roles = owner_roles();
    for (oid, o) in &mut out {
        for r in rows(conn, &format!("SELECT dst FROM links WHERE src = ? AND role IN ({roles}) AND dst LIKE 'c:%'"), [oid.as_str()])? {
            o.companies.insert((s(&r, "dst").into(), None, false));
        }
        for r in rows(
            conn,
            &format!("SELECT l.dst FROM links f JOIN links l ON l.src = f.src AND l.role IN ({roles}) AND l.dst LIKE 'c:%' WHERE f.dst = ? AND f.role = 'декларира участие на'"),
            [oid.as_str()],
        )? {
            o.companies.insert((s(&r, "dst").into(), None, true));
        }
        // роли в ТР на съвпадащото лице (само „потвърдено“ и „много вероятно“); активни към датата на договора
        for r in rows(
            conn,
            &format!(
                "SELECT DISTINCT m.dst p, l.dst FROM links m JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%'
                   AND (l.role IN ({owner_roles}) OR l.role = 'управител')
                 WHERE m.src = ? AND m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}"
            ),
            [oid.as_str()],
        )? {
            o.companies.insert((s(&r, "dst").into(), Some(s(&r, "p").into()), false));
        }
        // shortcut: в Python редът на длъжностите от една година е произволен (set); тук – редът на заявката
        o.posts.sort_by_key(|p| p.2.clone().unwrap_or_default());
    }
    Ok(out)
}

fn active(conn: &Connection, person: &str, cid: &str, day: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT 1 FROM links WHERE src = ? AND dst = ? AND (role IN ({}) OR role = 'управител')
                 AND (since = '' OR since IS NULL OR since <= ?) AND (until IS NULL OR until >= ?)",
                owner_roles()
            ),
            params![person, cid, day, day],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Редът от ЦАИС за договора: по УНП, а за TED (друг номер) – по възложител, изпълнител и дата ±10 дни;
/// при няколко обособени позиции – най-близката по стойност.
fn cais_row(conn: &Connection, c: &Row) -> Result<Option<Row>> {
    let eik = s(c, "winner_id").get(2..).unwrap_or("");
    let buyer = s(c, "buyer_id").get(2..).unwrap_or("");
    if eik.is_empty() {
        return Ok(None);
    }
    let like = format!("%{eik}%");
    let k = rows(conn, "SELECT * FROM cais_contracts WHERE unp = ? AND supplier_eik LIKE ? ORDER BY value DESC LIMIT 1", params![s(c, "notice"), like])?;
    if let Some(k) = k.into_iter().next() {
        return Ok(Some(k));
    }
    if buyer.is_empty() || s(c, "date").is_empty() {
        return Ok(None);
    }
    Ok(rows(
        conn,
        "SELECT * FROM cais_contracts WHERE buyer_eik = ? AND supplier_eik LIKE ?
         AND date BETWEEN date(?, '-10 days') AND date(?, '+10 days') ORDER BY abs(coalesce(value, 0) - ?) LIMIT 1",
        params![buyer, like, s(c, "date"), s(c, "date"), f(c, "value")],
    )?
    .into_iter()
    .next())
}

static EXCHANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"79,\s*ал\.\s*1,\s*т\.\s*7\b").unwrap());

/// (точки, [причини]) за един договор.
fn points(conn: &Connection, c: &Row, single: &HashMap<String, f64>, flags: &BTreeSet<String>) -> Result<(i64, Vec<String>)> {
    let (mut b, mut why) = (0, vec![]);
    let k = cais_row(conn, c)?;
    let kf = |key: &str| k.as_ref().map_or(0.0, |k| f(k, key));
    let ks = |key: &str| k.as_ref().map_or("", |k| s(k, key));
    let proc = [s(c, "procedure"), ks("procedure")].iter().filter(|x| !x.is_empty()).copied().collect::<Vec<_>>().join(" ").to_lowercase();
    let exchange = k.is_some() && EXCHANGE.is_match(ks("legal_basis"));
    if exchange {
        // покупка на стокова борса (чл. 79, ал. 1, т. 7 ЗОП): конкуренцията е на борсата, не в ЦАИС
        why.push("покупка през стокова борса (без обявление и с един изпълнител по закон)".to_string());
    } else if proc.contains("без предварително обявление") || proc.contains("пряко") || !ks("direct_award").is_empty() {
        b += 3;
        why.push("без обявление или с пряко възлагане".into());
    }
    let offers = if kf("offers") != 0.0 { kf("offers") } else { f(c, "bids") };
    let disq = kf("disqualified");
    if offers == 1.0 && !exchange {
        let cpv: String = s(c, "cpv").chars().take(2).collect();
        let usual = single.get(&cpv).copied().unwrap_or(0.0) >= 0.5;
        b += if usual { 1 } else { 2 };
        why.push(format!("една оферта{}", if usual { " (обичайно за сектора)" } else { "" }));
    } else if k.is_some() && offers != 0.0 && disq != 0.0 && offers - disq == 1.0 {
        b += 2;
        why.push(format!("отстранени {} от {} оферти, остава само победителят", py(k.as_ref().and_then(|k| k.get("disqualified"))), py(k.as_ref().and_then(|k| k.get("offers")).filter(|_| kf("offers") != 0.0).or(c.get("bids")))));
    }
    let (est, val) = (kf("estimated"), kf("value"));
    if k.is_some() && !exchange && est != 0.0 && val != 0.0 && val >= 0.98 * est {
        b += 1;
        why.push(format!("цена {} от прогнозната", pct(val / est)));
    }
    let unp = if k.is_some() { ks("unp").to_string() } else { s(c, "notice").to_string() };
    if !unp.is_empty() {
        // анексите на същия договор (при няколко позиции всяка има свой договор)
        let contract_no: Option<Value> = k.as_ref().map(|k| k.get("contract_no").cloned().unwrap_or(Value::Null));
        let no: Option<String> = contract_no.and_then(|v| v.as_str().map(String::from));
        let (a0, a1): (Option<f64>, Option<f64>) = conn.query_row(
            "SELECT min(before), max(after) FROM cais_annexes WHERE unp = ?1 AND (?2 IS NULL OR contract_no = ?2)",
            params![unp, no],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if let (Some(a0), Some(a1)) = (a0, a1) {
            if a0 != 0.0 && a1 != 0.0 && a1 > 1.1 * a0 {
                b += 2;
                why.push(format!("анекси с увеличение на стойността с {}", pct(a1 / a0 - 1.0)));
            }
        }
        let n: Option<Option<f64>> = conn
            .query_row("SELECT julianday(deadline) - julianday(published) FROM cais_notices WHERE unp = ?", [&unp], |r| r.get(0))
            .optional()?;
        if let Some(Some(n)) = n {
            if (0.0..20.0).contains(&n) {
                b += 1;
                why.push(format!("срок за оферти {n:.0} дни"));
            }
        }
    }
    for fl in flags {
        b += COMPANY_POINTS.iter().find(|x| x.0 == fl).map_or(0, |x| x.1);
        why.push(format!("фирмата има флаг {}", crate::labels::flag_name(fl)));
    }
    Ok((b, why))
}

pub fn run(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM pep_risk", [])?;
    let mut mun_eik: HashMap<String, String> = HashMap::new();
    for r in rows(conn, "SELECT DISTINCT buyer_id, buyer_name FROM public_contracts WHERE buyer_name LIKE '%ОБЩИНА%'", [])? {
        // „c:“ + 9 цифри: самата община, не район
        if let Some(m) = municipality_of(s(&r, "buyer_name")) {
            if s(&r, "buyer_id").chars().count() == 11 {
                mun_eik.insert(m, s(&r, "buyer_id").to_string());
            }
        }
    }
    let mut owners: HashMap<String, HashSet<String>> = HashMap::new(); // дружество -> собственици (община, министерство)
    for r in rows(
        conn,
        &format!("SELECT src, dst FROM links WHERE role IN ({}) AND until IS NULL AND src LIKE 'c:%' AND dst IN (SELECT buyer_id FROM public_contracts)", owner_roles()),
        [],
    )? {
        owners.entry(s(&r, "dst").into()).or_default().insert(s(&r, "src").into());
    }
    // базова честота на „една оферта“ по сектор (първите 2 цифри на CPV): където е обичайно, тежи по-малко
    let single: HashMap<String, f64> = rows(
        conn,
        "SELECT substr(cpv, 1, 2) k, avg(bids = 1) v FROM public_contracts WHERE bids IS NOT NULL AND cpv IS NOT NULL GROUP BY 1 HAVING count(*) >= 50",
        [],
    )?
    .iter()
    .map(|r| (s(r, "k").to_string(), f(r, "v")))
    .collect();
    let codes = COMPANY_POINTS.iter().map(|x| format!("'{}'", x.0)).collect::<Vec<_>>().join(",");
    let mut company_flags: HashMap<String, BTreeSet<String>> = HashMap::new();
    for r in rows(conn, &format!("SELECT entity_id, code FROM flags WHERE code IN ({codes})"), [])? {
        company_flags.entry(s(&r, "entity_id").into()).or_default().insert(s(&r, "code").into());
    }
    let none = BTreeSet::new();
    for (o, off) in officials(conn)? {
        let years: Vec<i64> = {
            let mut y: Vec<i64> = off.posts.iter().filter_map(|p| p.2.as_ref()?.parse().ok()).collect();
            y.sort();
            y
        };
        let (mut lo, mut hi) = match (years.first(), years.last()) {
            (Some(a), Some(b)) => (format!("{}-01-01", a - 1), format!("{b}-12-31")),
            _ => ("0000".to_string(), "9999".to_string()),
        };
        let municipal = off.posts.iter().any(|p| MUNICIPAL_POSTS.iter().any(|m| p.0.to_lowercase().contains(m)));
        let (start, end) = term(conn, &o, municipal)?;
        if let Some(st) = start {
            lo = st;
        }
        if let Some(e) = end {
            hi = hi.min(e); // поръчка преди мандата не е конфликт
        }
        for (cid, via, relative) in &off.companies {
            for c in rows(conn, "SELECT * FROM public_contracts WHERE winner_id = ? AND date BETWEEN ? AND ?", params![cid, lo, hi])? {
                if let Some(p) = via {
                    if !active(conn, p, cid, s(&c, "date"))? {
                        continue;
                    }
                }
                for (pos, inst, _) in &off.posts {
                    let Some((mut l, mut why)) = link_level(pos, inst, s(&c, "buyer_id"), s(&c, "buyer_name"), &mun_eik, &owners) else { continue };
                    if *relative {
                        l = round2(l * 0.7);
                        why += ", дялът е на свързано лице";
                    }
                    let (b, reasons) = points(conn, &c, &single, company_flags.get(cid).unwrap_or(&none))?;
                    if b == 0 {
                        continue;
                    }
                    let k = cais_row(conn, &c)?;
                    let value = k.as_ref().map(|k| f(k, "value")).filter(|v| *v != 0.0).unwrap_or_else(|| f(&c, "value"));
                    let v = (1.0 + (value.max(1.0) / 70_000.0).log10()).clamp(0.5, 2.0);
                    let r = round2(l * (b.min(10) as f64) * v);
                    let all: Vec<String> = std::iter::once(why).chain(reasons).collect();
                    conn.execute(
                        "INSERT OR REPLACE INTO pep_risk VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)",
                        params![s(&c, "id"), cid, o, format!("{} ({pos} в {inst})", off.name), l, b, round2(v), r, all.join(", ")],
                    )?;
                    break; // една длъжност е достатъчна за договора
                }
            }
        }
    }
    for r in rows(
        conn,
        "SELECT company, official, max(R) r, count(*) n, sum(c.value) v, group_concat(DISTINCT c.buyer_name) b,
           (SELECT reasons FROM pep_risk x WHERE x.company = p.company AND x.official = p.official ORDER BY R DESC LIMIT 1) reasons
         FROM pep_risk p JOIN contracts c ON c.id = p.contract GROUP BY company, official HAVING max(R) >= ?",
        [CHECK],
    )? {
        let rr = f(&r, "r");
        let level = if rr >= HIGH { "висок риск" } else { "за проверка" };
        add(
            conn,
            s(&r, "company"),
            "pep_risk",
            &format!(
                "{level} (R={}), {}, {} поръчки за {} € от {}, {}",
                py(r.get("r")),
                py(r.get("official")),
                py(r.get("n")),
                crate::util::money(f(&r, "v")),
                take(s(&r, "b"), 120),
                take(s(&r, "reasons"), 300)
            ),
            if rr >= HIGH { 6 } else { 3 },
        )?;
    }
    Ok(())
}

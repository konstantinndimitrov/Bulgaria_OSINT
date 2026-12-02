//! Следи (bgosint/leads.py): кандидат-истории от червените флагове – изречение, сума и доказателства с източник.
//! Следата е хипотеза за проверка: ≈ съвпаденията в нея стават задължителни твърдения в казуса.
use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::labels::{flag_name, LABELS, MATCH_ROLE, STRONG};
use crate::util::{f, py, s, take};
use crate::{rows, Row};

const TOP_CONTRACTS: usize = 3;
const TOP_PROJECTS: usize = 2;
const MAX_MATCHES: usize = 10;
pub const PARENT_ROLE: &str = "≈ възможен родител или дете на";
pub const SIBLING_ROLE: &str = "≈ възможен брат/сестра на";

/// (ключ, заглавие, флагове, трябват ли обществени пари, изречение) от leads.STORIES
pub struct Story {
    pub key: String,
    pub title: String,
    pub codes: Vec<String>,
    pub need_money: bool,
    pub template: String,
}

pub fn stories() -> Vec<Story> {
    LABELS["STORIES"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| Story {
            key: x[0].as_str().unwrap_or("").into(),
            title: x[1].as_str().unwrap_or("").into(),
            codes: x[2].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect(),
            need_money: x[3].as_bool().unwrap_or(false),
            template: x[4].as_str().unwrap_or("").into(),
        })
        .collect()
}

fn money(v: f64) -> String {
    format!("{} €", crate::util::money(v))
}

/// Първата подробност от сбития флаг, до n знака: пълните подробности са в доказателствата.
fn short(detail: &str, n: usize) -> String {
    let d = if detail.chars().count() > n { detail.split(',').next().unwrap_or("") } else { detail };
    if d.chars().count() <= n {
        return d.to_string();
    }
    let head = take(d, n);
    format!("{}…", head.rsplit_once(' ').map_or(head, |(a, _)| a))
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |first| first.to_lowercase().chain(c).collect())
}

/// (сума, откъде): поръчки и еврофондове на обекта.
pub fn public_money(conn: &Connection, eid: &str) -> Result<(f64, String)> {
    let (cv, cn): (f64, i64) =
        conn.query_row("SELECT coalesce(sum(value), 0), count(*) FROM contracts WHERE winner_id=?", [eid], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let (pv, pn): (f64, i64) = conn.query_row(
        "SELECT coalesce(sum(eu_budget), 0), count(*) FROM eu_projects WHERE beneficiary_id=?",
        [eid],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let kind: Vec<&str> = [("обществени поръчки", cn), ("еврофондове", pn)].iter().filter(|(_, n)| *n > 0).map(|(k, _)| *k).collect();
    Ok((cv + pv, kind.join(" и ")))
}

type Flag = (String, String, f64);

fn evidence(conn: &Connection, eid: &str, flags: &[Flag]) -> Result<Vec<Value>> {
    let mut out: Vec<Value> = flags
        .iter()
        .map(|(code, detail, _)| {
            json!({"text": format!("{}: {detail}", flag_name(code)), "source": "анализ на bulgaria_osint", "url": format!("/e/{eid}"), "kind": "flag"})
        })
        .collect();
    for c in rows(conn, &format!("SELECT * FROM contracts WHERE winner_id=? ORDER BY value DESC LIMIT {TOP_CONTRACTS}"), [eid])? {
        let bids = c.get("bids").filter(|v| v.as_f64().is_some_and(|x| x != 0.0)).map_or("?".into(), |v| py(Some(v)));
        let reg = if s(&c, "id").starts_with("isun:") { "ИСУН" } else { "TED/ЦАИС" };
        let notice = if s(&c, "notice").is_empty() { py(c.get("id")) } else { s(&c, "notice").to_string() };
        out.push(json!({
            "text": format!("Поръчка от {} за {} ({bids} оферти, {}): „{}“", py(c.get("buyer_name")), money(f(&c, "value")), py(c.get("date")), py(c.get("title"))),
            "source": format!("{reg} {notice}"), "url": c["url"], "kind": "fact"}));
    }
    for p in rows(conn, &format!("SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY eu_budget DESC LIMIT {TOP_PROJECTS}"), [eid])? {
        let who = if s(&p, "id").starts_with("dfz:") { py(p.get("authority")) } else { "Kohesio".into() };
        out.push(json!({
            "text": format!("Проект „{}“: {} от ЕС ({})", py(p.get("name")), money(f(&p, "eu_budget")), py(p.get("programme"))),
            "source": format!("{who} {}", s(&p, "code")).trim().to_string(), "url": p["url"], "kind": "fact"}));
    }
    Ok(out)
}

/// ≈ съвпадения, на които стъпва следата: самият обект и лицата с роля в него.
fn matches(conn: &Connection, eid: &str) -> Result<Vec<Row>> {
    rows(
        conn,
        &format!(
            "SELECT m.src ext_id, m.dst tr_id, m.confidence, m.source, s.name ext_name, t.name tr_name FROM links m
             JOIN entities s ON s.id = m.src JOIN entities t ON t.id = m.dst
             WHERE m.role = ?1 AND m.confidence >= {STRONG} AND (m.dst = ?2 OR m.dst IN (SELECT src FROM links WHERE dst = ?2 AND role NOT LIKE '≈%'))
             ORDER BY m.confidence LIMIT {MAX_MATCHES}"
        ),
        params![MATCH_ROLE, eid],
    )
}

/// ≈ роднини сред лицата на фирмата: също се проверяват, преди да се твърдят.
fn family_links(conn: &Connection, eid: &str) -> Result<Vec<Row>> {
    let people = "SELECT src FROM links WHERE dst = ?1 AND src LIKE 'p:%'";
    rows(
        conn,
        &format!(
            "SELECT a.name an, b.name bn, f.role FROM (
               SELECT src, dst, role FROM links WHERE src IN ({people}) AND role IN (?2, ?3)
               UNION SELECT src, dst, role FROM links WHERE dst IN ({people}) AND role IN (?2, ?3)) f
             JOIN entities a ON a.id = f.src JOIN entities b ON b.id = f.dst LIMIT 5"
        ),
        params![eid, PARENT_ROLE, SIBLING_ROLE],
    )
}

fn build(conn: &Connection, st: &Story, eid: &str, flags: &[Flag]) -> Result<Option<Value>> {
    let (amount, kind) = public_money(conn, eid)?;
    if st.need_money && amount == 0.0 {
        return Ok(None);
    }
    let Some(e) = rows(conn, "SELECT id, name, kind FROM entities WHERE id=?", [eid])?.into_iter().next() else { return Ok(None) };
    let why = flags.iter().take(2).map(|(c, d, _)| format!("{} ({})", lower_first(&flag_name(c)), short(d, 90))).collect::<Vec<_>>().join(" и ");
    let got = if amount != 0.0 { format!(" (получава {} от {kind})", money(amount)) } else { String::new() };
    let subj = if s(&e, "kind") == "company" { format!("Фирмата „{}“", s(&e, "name")) } else { py(e.get("name")) };
    let key = format!("{}:{eid}", st.key);
    let case: Option<i64> = conn.query_row("SELECT id FROM cases WHERE lead_key=?", [&key], |r| r.get(0)).optional()?;
    let sentence = st
        .template
        .replace("{subj}", &subj)
        .replace("{amount}", &money(amount))
        .replace("{kind}", &kind)
        .replace("{why}", &why)
        .replace("{got}", &got);
    Ok(Some(json!({
        "key": key, "story": st.key, "title": st.title, "entity_id": eid, "name": e["name"], "kind": e["kind"],
        "sentence": sentence, "amount": amount, "score": flags.iter().map(|x| x.2).sum::<f64>(),
        "codes": flags.iter().map(|x| &x.0).collect::<Vec<_>>(), "evidence": evidence(conn, eid, flags)?,
        "matches": matches(conn, eid)?, "family": family_links(conn, eid)?, "case_id": case,
    })))
}

/// Флаговете с дадените кодове по обект (по реда на първата поява, тежките първи).
fn flags_by_entity(conn: &Connection, codes: &[String], eid: Option<&str>) -> Result<Vec<(String, Vec<Flag>)>> {
    let qm = vec!["?"; codes.len()].join(",");
    let mut sql = format!("SELECT entity_id, code, detail, weight FROM flags WHERE code IN ({qm})");
    let mut args: Vec<&str> = codes.iter().map(String::as_str).collect();
    if let Some(e) = eid {
        sql += " AND entity_id = ?";
        args.push(e);
    }
    let mut out: Vec<(String, Vec<Flag>)> = vec![];
    let mut pos: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for r in rows(conn, &(sql + " ORDER BY weight DESC"), params_from_iter(args))? {
        let id = s(&r, "entity_id").to_string();
        let fl = (s(&r, "code").to_string(), s(&r, "detail").to_string(), f(&r, "weight"));
        match pos.get(&id) {
            Some(&i) => out[i].1.push(fl),
            None => {
                pos.insert(id.clone(), out.len());
                out.push((id, vec![fl]));
            }
        }
    }
    Ok(out)
}

/// Най-силните следи. Обектите се подреждат по тегло на флаговете; парите се смятат само за първите `scan`.
/// distinct: по една (най-силната) следа на обект, за таблото.
pub fn generate(conn: &Connection, story: &str, limit: usize, distinct: bool) -> Result<Vec<Value>> {
    const SCAN: usize = 400;
    let all = stories();
    let gone: HashSet<String> = rows(conn, "SELECT lead_key FROM lead_dismissals", [])?.iter().map(|r| s(r, "lead_key").to_string()).collect();
    // първо само парите и подреждането (евтино); пълната следа с доказателства – само за показаните
    let mut light: Vec<(bool, f64, f64, usize, String, Vec<Flag>)> = vec![];
    for (si, st) in all.iter().enumerate() {
        if !story.is_empty() && st.key != story {
            continue;
        }
        let mut cands = flags_by_entity(conn, &st.codes, None)?;
        cands.sort_by(|a, b| total(&b.1).total_cmp(&total(&a.1))); // стабилно, като sorted(key=-сума)
        let mut found = 0;
        for (eid, flags) in cands.into_iter().take(SCAN) {
            let key = format!("{}:{eid}", st.key);
            if gone.contains(&key) {
                continue;
            }
            let amount = public_money(conn, &eid)?.0;
            if st.need_money && amount == 0.0 {
                continue;
            }
            let case = conn.query_row("SELECT 1 FROM cases WHERE lead_key=?", [&key], |_| Ok(())).optional()?.is_some();
            light.push((case, -total(&flags), -amount, si, eid, flags));
            found += 1;
            if found >= limit {
                break;
            }
        }
    }
    light.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.total_cmp(&b.2)));
    if distinct {
        let mut seen = HashSet::new();
        light.retain(|x| seen.insert(x.4.clone()));
    }
    let mut out = vec![];
    for (_, _, _, si, eid, flags) in light.into_iter().take(limit) {
        if let Some(l) = build(conn, &all[si], &eid, &flags)? {
            out.push(l);
        }
    }
    Ok(out)
}

fn total(flags: &[Flag]) -> f64 {
    flags.iter().map(|x| x.2).sum()
}

pub fn get(conn: &Connection, lead_key: &str) -> Result<Option<Value>> {
    let (story, eid) = lead_key.split_once(':').unwrap_or((lead_key, ""));
    let all = stories();
    let Some(st) = all.iter().find(|s| s.key == story) else { return Ok(None) };
    if eid.is_empty() {
        return Ok(None);
    }
    match flags_by_entity(conn, &st.codes, Some(eid))?.into_iter().next() {
        Some((_, flags)) => build(conn, st, eid, &flags),
        None => Ok(None),
    }
}

/// Журналистът е видял следата и я счита за безинтересна: не се връща в списъка.
pub fn dismiss(conn: &Connection, lead_key: &str, reason: &str, user: &str) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() {
        anyhow::bail!("Нужна е причина");
    }
    let at = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    conn.execute("INSERT OR REPLACE INTO lead_dismissals VALUES(?, ?, ?, ?)", params![lead_key, take(reason, 300), user, at])?;
    Ok(())
}

pub fn restore(conn: &Connection, lead_key: &str) -> Result<()> {
    conn.execute("DELETE FROM lead_dismissals WHERE lead_key=?", [lead_key])?;
    Ok(())
}

/// Отхвърлените следи с причината; изчезналите след преизчисляване на флаговете се пропускат.
pub fn dismissed(conn: &Connection, story: &str) -> Result<Vec<Value>> {
    let mut out = vec![];
    for r in rows(conn, "SELECT * FROM lead_dismissals ORDER BY at DESC", [])? {
        if let Some(mut lead) = get(conn, s(&r, "lead_key"))? {
            if story.is_empty() || lead["story"] == story {
                lead["dismissed"] = Value::Object(r);
                out.push(lead);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lead_from_flags_and_money() {
        assert_eq!(short("първо, второ", 5), "първо");
        assert_eq!(lower_first("Нова фирма"), "нова фирма");
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name) VALUES('c:1', 'company', 'ДАРК ФОРЕСТ');
             INSERT INTO flags VALUES('c:1', 'new_winner', 'учредена 2024-01-01, поръчка 2024-03-01', 3);
             INSERT INTO contracts(id, buyer_name, winner_id, value, date, bids, title, notice) VALUES('t1', 'Община', 'c:1', 250000, '2024-03-01', 1, 'ремонт', '9');",
        )
        .unwrap();
        let ls = generate(&c, "", 30, false).unwrap();
        assert_eq!(ls.len(), 1);
        assert_eq!(ls[0]["key"], "fast_money:c:1");
        assert_eq!(
            ls[0]["sentence"],
            "Фирмата „ДАРК ФОРЕСТ“ получава 250 000 € от обществени поръчки скоро след създаването си или след смяна на собственика. Основанието е нова фирма печели поръчка (учредена 2024-01-01, поръчка 2024-03-01)."
        );
        dismiss(&c, "fast_money:c:1", "проверено", "ана").unwrap();
        assert!(generate(&c, "", 30, false).unwrap().is_empty());
        assert_eq!(dismissed(&c, "").unwrap().len(), 1);
        assert!(dismiss(&c, "x:y", " ", "").is_err());
    }
}

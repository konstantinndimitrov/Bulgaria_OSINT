//! Казусът като работно място (bgosint/casework.py): хипотеза, статус, твърдения, право на отговор, източници.
//!
//! Правилата за статуса пазят от публикуване на непроверено:
//! - „Готово“ иска поне едно потвърдено твърдение и нито едно отворено; ≈ съвпадение се решава само като самоличност;
//! - „Публикувано“ иска и всяко искане за право на отговор да е с отговор или с изтекъл срок.
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::labels::level_name;
use crate::util::s;
use crate::{matching, rows, Row};

pub const ORDER: [&str; 4] = ["lead", "checking", "ready", "published"];
pub const STATUS_NAMES: [&str; 4] = ["Следа", "Проверка", "Готово", "Публикувано"];
pub const CLAIM_STATUSES: [&str; 3] = ["open", "confirmed", "refuted"];
pub const SOURCE_KINDS: [&str; 6] = ["регистър", "документ", "човек", "ЗДОИ", "медия", "друго"];
const REPLY_DAYS: i64 = 7;

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Твърденията; статусът на ≈ твърдение идва от решението за самоличност (където и да е взето).
pub fn claims(conn: &Connection, cid: i64) -> Result<Vec<Row>> {
    rows(
        conn,
        "SELECT c.*, CASE WHEN c.ext_id IS NULL THEN c.status
                          WHEN d.status = 'confirmed' THEN 'confirmed' WHEN d.status = 'rejected' THEN 'refuted'
                          ELSE 'open' END state, d.decided
         FROM case_claims c LEFT JOIN match_decisions d ON d.ext_id = c.ext_id AND d.tr_id = c.tr_id
         WHERE c.case_id = ? ORDER BY c.ext_id IS NULL, c.id",
        [cid],
    )
}

pub fn replies(conn: &Connection, cid: i64, today: &str) -> Result<Vec<Row>> {
    let mut out = rows(conn, "SELECT * FROM case_replies WHERE case_id=? ORDER BY id", [cid])?;
    for r in &mut out {
        let deadline = if s(r, "deadline").is_empty() { "9999".to_string() } else { s(r, "deadline").to_string() };
        let state = if !s(r, "answered").is_empty() {
            "answered"
        } else if deadline.as_str() < today {
            "expired"
        } else {
            "pending"
        };
        r.insert("state".into(), state.into());
    }
    Ok(out)
}

pub fn sources(conn: &Connection, cid: i64) -> Result<Vec<Row>> {
    rows(conn, "SELECT * FROM case_sources WHERE case_id=? ORDER BY coalesce(accessed, added) DESC, id DESC", [cid])
}

fn open_with_ext(c: &Row) -> bool {
    !s(c, "ext_id").is_empty()
}

/// Защо казусът още не може да мине в този статус (празно = може). Назад винаги може.
pub fn blockers(conn: &Connection, cid: i64, status: &str, today: &str) -> Result<Vec<String>> {
    let Some(to) = ORDER.iter().position(|x| *x == status) else { return Ok(vec!["Невалиден статус".into()]) };
    let current: Option<String> = conn.query_row("SELECT status FROM cases WHERE id=?", [cid], |r| r.get(0))?;
    let from = ORDER.iter().position(|x| Some(*x) == current.as_deref().filter(|c| !c.is_empty())).unwrap_or(0);
    if to <= from {
        return Ok(vec![]);
    }
    let mut out = vec![];
    if to >= 2 {
        let cl = claims(conn, cid)?;
        let open_match = cl.iter().filter(|c| s(c, "state") == "open" && open_with_ext(c)).count();
        let open_other = cl.iter().filter(|c| s(c, "state") == "open" && !open_with_ext(c)).count();
        if open_match > 0 {
            out.push(format!("{open_match} ≈ съвпадения не са потвърдени или отхвърлени като самоличност"));
        }
        if open_other > 0 {
            out.push(format!("{open_other} твърдения не са проверени"));
        }
        if !cl.iter().any(|c| s(c, "state") == "confirmed") {
            out.push("няма нито едно потвърдено твърдение".into());
        }
    }
    if status == "published" {
        let rs = replies(conn, cid, today)?;
        if rs.is_empty() {
            out.push("никой не е потърсен за право на отговор".into());
        }
        let pending: Vec<&str> = rs.iter().filter(|r| s(r, "state") == "pending").map(|r| s(r, "party")).collect();
        if !pending.is_empty() {
            out.push(format!("чака се отговор от {} (срокът не е изтекъл)", pending.join(", ")));
        }
    }
    Ok(out)
}

pub fn set_status(conn: &Connection, cid: i64, status: &str) -> Result<Vec<String>> {
    let b = blockers(conn, cid, status, &today())?;
    if !b.is_empty() {
        return Ok(b);
    }
    let name = ORDER.iter().position(|x| *x == status).map_or(status, |i| STATUS_NAMES[i]);
    conn.execute("UPDATE cases SET status=? WHERE id=?", params![status, cid])?;
    conn.execute("INSERT INTO case_notes(case_id, created, text) VALUES(?, ?, ?)", params![cid, now(), format!("Статус: {name}")])?;
    Ok(vec![])
}

pub fn add_claim(conn: &Connection, cid: i64, text: &str, evidence: &str, url: &str, ext: Option<(&str, &str)>) -> Result<()> {
    if let Some((e, t)) = ext {
        let dup = conn
            .query_row("SELECT 1 FROM case_claims WHERE case_id=? AND ext_id=? AND tr_id=?", params![cid, e, t], |_| Ok(()))
            .optional()?;
        if dup.is_some() {
            return Ok(());
        }
    }
    conn.execute(
        "INSERT INTO case_claims(case_id, text, evidence, url, ext_id, tr_id) VALUES(?, ?, ?, ?, ?, ?)",
        params![cid, text, evidence, Some(url).filter(|u| !u.is_empty()), ext.map(|x| x.0), ext.map(|x| x.1)],
    )?;
    Ok(())
}

/// Проверка на твърдение. За ≈ твърдение решението е за самоличността и важи за цялата база.
/// Връща дали е решение за самоличност (тогава флаговете трябва да се преизчислят).
pub fn check_claim(conn: &Connection, cid: i64, claim_id: i64, status: &str, how: &str, user: &str) -> Result<bool> {
    let c = rows(conn, "SELECT * FROM case_claims WHERE id=? AND case_id=?", [claim_id, cid])?.into_iter().next();
    let Some(c) = c.filter(|_| CLAIM_STATUSES.contains(&status)) else { bail!("Няма такова твърдение или статус") };
    if status == "confirmed" && !open_with_ext(&c) && how.trim().is_empty() {
        bail!("Запишете как е потвърдено (документ, регистър, човек)");
    }
    if open_with_ext(&c) {
        let decision = match status {
            "confirmed" => "confirmed",
            "refuted" => "rejected",
            _ => "reset",
        };
        matching::decide(conn, s(&c, "ext_id"), s(&c, "tr_id"), decision, how)?;
    }
    conn.execute(
        "UPDATE case_claims SET status=?, how=?, checked=?, user=? WHERE id=?",
        params![status, how, now(), user, claim_id],
    )?;
    Ok(open_with_ext(&c))
}

pub fn add_reply(conn: &Connection, cid: i64, party: &str, channel: &str, asked: &str, deadline: &str) -> Result<()> {
    let asked = if asked.is_empty() { today() } else { asked.to_string() };
    let deadline = if deadline.is_empty() {
        (chrono::NaiveDate::parse_from_str(&asked, "%Y-%m-%d")? + chrono::Duration::days(REPLY_DAYS)).format("%Y-%m-%d").to_string()
    } else {
        deadline.to_string()
    };
    conn.execute(
        "INSERT INTO case_replies(case_id, party, channel, asked, deadline) VALUES(?, ?, ?, ?, ?)",
        params![cid, party, channel, asked, deadline],
    )?;
    Ok(())
}

pub fn answer_reply(conn: &Connection, cid: i64, reply_id: i64, response: &str, answered: &str) -> Result<()> {
    let answered = if answered.is_empty() { today() } else { answered.to_string() };
    conn.execute(
        "UPDATE case_replies SET response=?, answered=? WHERE id=? AND case_id=?",
        params![response, answered, reply_id, cid],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn add_source(conn: &Connection, cid: i64, kind: &str, title: &str, url: &str, accessed: &str, note: &str, confidential: bool) -> Result<()> {
    let accessed = if accessed.is_empty() { today() } else { accessed.to_string() };
    conn.execute(
        "INSERT INTO case_sources(case_id, kind, title, url, accessed, note, confidential, added) VALUES(?, ?, ?, ?, ?, ?, ?, ?)",
        params![cid, kind, title, Some(url).filter(|u| !u.is_empty()), accessed, note, confidential as i64, now()],
    )?;
    Ok(())
}

/// Нов казус от следа: хипотеза = изречението; обектите; твърденията – доказателствата и ≈ съвпаденията.
pub fn start_from_lead(conn: &Connection, lead: &Value) -> Result<i64> {
    let key = lead["key"].as_str().unwrap_or("");
    if let Some(id) = conn.query_row("SELECT id FROM cases WHERE lead_key=?", [key], |r| r.get(0)).optional()? {
        return Ok(id);
    }
    let st = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    conn.execute(
        "INSERT INTO cases(title, description, created, hypothesis, status, lead_key) VALUES(?, ?, ?, ?, 'lead', ?)",
        params![format!("{}: {}", st(lead, "title"), st(lead, "name")), "Създаден от следа на таблото.", now(), st(lead, "sentence"), key],
    )?;
    let cid = conn.last_insert_rowid();
    let arr = |k: &str| lead[k].as_array().cloned().unwrap_or_default();
    let mut ids = vec![st(lead, "entity_id")];
    for m in arr("matches") {
        let t = st(&m, "tr_id");
        if !ids.contains(&t) {
            ids.push(t);
        }
    }
    for eid in &ids {
        conn.execute("INSERT OR IGNORE INTO case_items VALUES(?, ?, '', ?)", params![cid, eid, now()])?;
    }
    for m in arr("matches") {
        let conf = m["confidence"].as_f64().unwrap_or(0.0);
        add_claim(
            conn,
            cid,
            &format!("{} ({}) е същото лице като {} от ТР", st(&m, "ext_name"), st(&m, "source"), st(&m, "tr_name")),
            &format!("съвпадение по име: {}", level_name(conf)),
            &format!("/e/{}", st(&m, "tr_id")),
            Some((&st(&m, "ext_id"), &st(&m, "tr_id"))),
        )?;
    }
    for fm in arr("family") {
        add_claim(
            conn,
            cid,
            &format!("{} и {} са роднини ({})", st(&fm, "an"), st(&fm, "bn"), st(&fm, "role")),
            "извод по фамилия и бащино име; трябва документ или потвърждение",
            "",
            None,
        )?;
    }
    for ev in arr("evidence") {
        add_claim(conn, cid, &st(&ev, "text"), &st(&ev, "source"), &st(&ev, "url"), None)?;
    }
    for ev in arr("evidence") {
        if ev["kind"] == "fact" && !st(&ev, "url").is_empty() {
            add_source(conn, cid, "регистър", &st(&ev, "source"), &st(&ev, "url"), "", "от следата", false)?;
        }
    }
    conn.execute(
        "INSERT INTO case_notes(case_id, created, text) VALUES(?, ?, ?)",
        params![cid, now(), format!("Разследването започва от следа: {}", st(lead, "sentence"))],
    )?;
    Ok(cid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_rules() {
        let (_d, c) = crate::db::test_db();
        c.execute("INSERT INTO cases(id, title, created) VALUES(1, 'К', '2026-01-01')", []).unwrap();
        assert!(blockers(&c, 1, "checking", "2026-01-01").unwrap().is_empty());
        assert_eq!(blockers(&c, 1, "ready", "2026-01-01").unwrap(), ["няма нито едно потвърдено твърдение"]);
        add_claim(&c, 1, "А е управител", "", "", None).unwrap();
        assert!(check_claim(&c, 1, 1, "confirmed", "", "ана").is_err()); // без „как“
        assert!(!check_claim(&c, 1, 1, "confirmed", "ТР, вписване", "ана").unwrap());
        assert!(set_status(&c, 1, "ready").unwrap().is_empty());
        add_reply(&c, 1, "Кмета", "имейл", "2026-01-01", "").unwrap();
        assert_eq!(blockers(&c, 1, "published", "2026-01-03").unwrap(), ["чака се отговор от Кмета (срокът не е изтекъл)"]);
        assert!(blockers(&c, 1, "published", "2026-01-09").unwrap().is_empty()); // срокът изтече
        // ≈ твърдение: решението е за самоличността
        c.execute_batch("INSERT INTO links(src, dst, role, since, source, confidence) VALUES('x', 'y', '≈ възможно същото лице', '', 'ЦИК', 60)").unwrap();
        add_claim(&c, 1, "X е Y", "", "", Some(("x", "y"))).unwrap();
        add_claim(&c, 1, "X е Y", "", "", Some(("x", "y"))).unwrap(); // без повторение
        assert_eq!(claims(&c, 1).unwrap().len(), 2);
        assert!(check_claim(&c, 1, 2, "refuted", "", "ана").unwrap());
        let n: i64 = c.query_row("SELECT count(*) FROM links WHERE src='x'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }
}

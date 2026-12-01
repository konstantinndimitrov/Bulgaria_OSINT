//! Чернова на материал от казус (bgosint/draft.py): текст по шаблон, само от проверена информация.
//!
//! 1. документални факти от регистрите – влизат в текста с бележка за източника;
//! 2. ≈ съвпадения по име – само ако журналист ги е потвърдил; роднини по име – никога сами по себе си;
//! 3. флагове и непотвърдени твърдения – не са факти: отиват в „Непроверено“ като въпроси за проверка.
use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use rusqlite::{params, params_from_iter, Connection};
use serde_json::{json, Value};

use crate::graph::{self, group};
use crate::labels::{flag_name, level_name, CONTRACT_ROLE, MATCH_ROLE};
use crate::leads::public_money;
use crate::util::{f, py, s, take};
use crate::{casework, report, rows, Row};

const TOP: usize = 5; // поръчки/проекти на фирма в раздела „Обществени пари“
pub const SECTIONS: [(&str, &str); 4] =
    [("lede", ""), ("people", "Кой стои зад фирмите"), ("money", "Обществени пари"), ("timeline", "Хронология на връзките")];

fn money(v: f64) -> String {
    format!("{} €", crate::util::money(v))
}

/// Бележки под линия: един номер на източник (име + адрес); един и същ адрес е един източник.
#[derive(Default)]
struct Notes(Vec<(String, String)>);

impl Notes {
    fn note(&mut self, source: &str, url: Option<&str>) -> Option<usize> {
        if source.is_empty() {
            return None;
        }
        let url = url.unwrap_or("");
        if let Some(i) = self.0.iter().position(|(s, u)| (!url.is_empty() && u == url) || (url.is_empty() && u.is_empty() && s == source)) {
            return Some(i + 1);
        }
        self.0.push((source.to_string(), url.to_string()));
        Some(self.0.len())
    }
}

fn rstrip_dots(t: &str) -> &str {
    t.trim_end_matches('.')
}

pub fn build(conn: &Connection, cid: i64, today: &str) -> Result<Option<Value>> {
    let Some(case) = rows(conn, "SELECT * FROM cases WHERE id=?", [cid])?.into_iter().next() else { return Ok(None) };
    let mut notes = Notes::default();
    let ids: Vec<String> =
        rows(conn, "SELECT entity_id FROM case_items WHERE case_id=? ORDER BY added", [cid])?.iter().map(|r| s(r, "entity_id").to_string()).collect();
    let (ents, links) = if ids.len() > 1 {
        let (e, l, _) = graph::connect_all(conn, &ids, None)?;
        (e, l)
    } else {
        (graph::entities(conn, &ids)?, vec![])
    };
    let names: HashMap<&str, &str> = ents.iter().map(|(i, e)| (i.as_str(), s(e, "name"))).collect();
    let name = |i: &str| names.get(i).copied().unwrap_or(i).to_string();
    let decided: HashMap<(String, String), Row> =
        rows(conn, "SELECT * FROM match_decisions", [])?.into_iter().map(|r| ((s(&r, "ext_id").into(), s(&r, "tr_id").into()), r)).collect();
    let (mut body, mut unverified, mut checked): (Vec<Value>, Vec<String>, Vec<Value>) = (vec![], vec![], vec![]);
    let mut say = |notes: &mut Notes, section: &str, text: &str, source: &str, url: Option<&str>, date: &str| {
        body.push(json!({"section": section, "text": rstrip_dots(text), "date": date, "ref": notes.note(source, url)}));
    };
    let companies: Vec<&String> = ids.iter().filter(|i| i.starts_with("c:")).collect();

    // водещ абзац: обектът с най-много обществени пари
    let mut lead: Option<(&String, f64, String)> = None;
    for i in &companies {
        let (amount, kind) = public_money(conn, i)?;
        if lead.as_ref().is_none_or(|l| amount > l.1) {
            lead = Some((i, amount, kind));
        }
    }
    if let Some((lead_id, amount, kind)) = lead.filter(|l| l.1 != 0.0) {
        let (y0, y1): (Option<String>, Option<String>) = conn.query_row(
            "SELECT min(y), max(y) FROM (SELECT substr(date, 1, 4) y FROM contracts WHERE winner_id = ?1 AND date != ''
               UNION ALL SELECT substr(start, 1, 4) FROM eu_projects WHERE beneficiary_id = ?1 AND start != '')",
            [lead_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let span = match (&y0, &y1) {
            (Some(a), Some(b)) if !a.is_empty() && a != b => format!(" между {a} и {b} г."),
            (Some(a), _) if !a.is_empty() => format!(" през {a} г."),
            _ => String::new(),
        };
        let (n, single): (i64, i64) =
            conn.query_row("SELECT count(*), coalesce(sum(bids = 1), 0) FROM contracts WHERE winner_id=?", [lead_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let count = if n > 0 {
            let single = if single > 0 { format!(", от тях {single} с една оферта") } else { String::new() };
            format!(" ({n} {}{single})", if n == 1 { "поръчка" } else { "поръчки" })
        } else {
            String::new()
        };
        say(
            &mut notes,
            "lede",
            &format!("„{}“ (ЕИК {}) е получила {} от {kind}{span}{count}", name(lead_id), &lead_id[2..], money(amount)),
            "Обществени поръчки (ЦАИС ЕОП, TED, ИСУН) и еврофондове (Kohesio, ДФЗ)",
            None,
            "",
        );
    }

    // кой стои зад фирмите: действащи собственици и управители по ТР
    for c in &companies {
        for r in rows(
            conn,
            "SELECT l.*, e.name FROM links l JOIN entities e ON e.id = l.src
             WHERE l.dst = ? AND l.until IS NULL AND l.role NOT LIKE '≈%' AND l.role NOT IN (?, 'дарител') ORDER BY l.since LIMIT 12",
            params![c, CONTRACT_ROLE],
        )? {
            let since = if s(&r, "since").is_empty() { String::new() } else { format!(" от {}", s(&r, "since")) };
            let src = if s(&r, "source").is_empty() { "Търговски регистър" } else { s(&r, "source") };
            say(&mut notes, "people", &format!("{} е вписан(а) като {} на „{}“{since}", py(r.get("name")), s(&r, "role"), name(c)), src, None, s(&r, "since"));
        }
    }

    // обществени пари
    for c in &companies {
        for k in rows(conn, "SELECT * FROM contracts WHERE winner_id=? ORDER BY value DESC LIMIT ?", params![c, TOP as i64])? {
            let bids = match k.get("bids").and_then(Value::as_i64) {
                Some(1) => "с една оферта".to_string(),
                None => String::new(),
                Some(b) => format!("с {b} оферти"),
            };
            let year = take(s(&k, "date"), 4);
            let reg = if s(&k, "id").starts_with("isun:") { "ИСУН" } else { "TED/ЦАИС" };
            let notice = if s(&k, "notice").is_empty() { s(&k, "id") } else { s(&k, "notice") };
            say(
                &mut notes,
                "money",
                &format!(
                    "През {} г. {} възлага на „{}“ поръчка за {}{}: „{}“",
                    if year.is_empty() { "?" } else { year },
                    py(k.get("buyer_name")),
                    name(c),
                    money(f(&k, "value")),
                    if bids.is_empty() { String::new() } else { format!(", {bids}") },
                    py(k.get("title"))
                ),
                &format!("{reg} {notice}"),
                k.get("url").and_then(Value::as_str),
                s(&k, "date"),
            );
        }
        for p in rows(conn, "SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY eu_budget DESC LIMIT ?", params![c, TOP as i64])? {
            let who = if s(&p, "id").starts_with("dfz:") { py(p.get("authority")) } else { "Kohesio".into() };
            say(
                &mut notes,
                "money",
                &format!("„{}“ получава {} от ЕС по проект „{}“ ({})", name(c), money(f(&p, "eu_budget")), py(p.get("name")), py(p.get("programme"))),
                format!("{who} {}", s(&p, "code")).trim(),
                p.get("url").and_then(Value::as_str),
                s(&p, "start"),
            );
        }
    }

    // връзките между участниците: само документални; ≈ – само потвърдени
    let mut all_ids = ids.clone();
    all_ids.extend(ents.keys().filter(|i| !ids.contains(i)).cloned());
    let rep = report::build(conn, &all_ids, &links)?;
    for fact in rep["facts"].as_array().into_iter().flatten() {
        let text = fact["text"].as_str().unwrap_or("");
        let source = fact["source"].as_str().unwrap_or("");
        if fact["kind"] == "fact" && !source.is_empty() && !text.contains("печели поръчка") && !text.contains("от ЕС по проект") {
            say(&mut notes, "timeline", rstrip_dots(text), source, fact["url"].as_str(), fact["date"].as_str().unwrap_or(""));
        }
    }
    for r in &links {
        let role = s(r, "role");
        if role == MATCH_ROLE {
            let who = format!("{} ({}) и {} от ТР", name(s(r, "src")), py(r.get("source")), name(s(r, "dst")));
            match decided.get(&(s(r, "src").to_string(), s(r, "dst").to_string())) {
                Some(d) if s(d, "status") == "confirmed" => {
                    let how = if s(d, "note").is_empty() { "потвърдено от редакцията" } else { s(d, "note") };
                    let src = format!("Проверка на редакцията: {}", if s(d, "note").is_empty() { "самоличност" } else { s(d, "note") });
                    checked.push(json!({"text": format!("{who} са едно и също лице"), "how": how, "when": d["decided"], "ref": notes.note(&src, None)}));
                }
                None => unverified.push(format!(
                    "{who} може да са едно лице (съвпадение по име, {}): не е потвърдено.",
                    level_name(f(r, "confidence"))
                )),
                _ => {}
            }
        } else if group(role) == "family" {
            unverified.push(format!(
                "{} и {}: {} (извод по фамилия и бащино име, не е доказана роднинска връзка).",
                name(s(r, "src")),
                name(s(r, "dst")),
                role.trim_start_matches(['≈', ' '])
            ));
        }
    }

    // твърдения от казуса
    for c in casework::claims(conn, cid)? {
        if s(&c, "state") == "confirmed" && s(&c, "ext_id").is_empty() {
            let url = Some(s(&c, "url")).filter(|u| !u.is_empty() && !u.starts_with('/')); // вътрешна страница не е източник
            let r = notes.note(&format!("Проверка на редакцията: {}", py(c.get("how"))), url);
            checked.push(json!({"text": c["text"], "how": s(&c, "how"), "when": c["checked"], "ref": r}));
        } else if s(&c, "state") == "open" {
            unverified.push(format!("{} (твърдение за проверка)", s(&c, "text")));
        }
    }

    // сигнали: въпроси, не факти
    let qm = if ids.is_empty() { "''".to_string() } else { vec!["?"; ids.len()].join(",") };
    let asked = unverified.iter().cloned().chain(checked.iter().map(|c| c["text"].as_str().unwrap_or("").to_string())).collect::<Vec<_>>().join(" ");
    let questions: Vec<String> = rows(
        conn,
        &format!("SELECT f.*, e.name FROM flags f JOIN entities e ON e.id = f.entity_id WHERE f.entity_id IN ({qm}) ORDER BY f.weight DESC LIMIT 15"),
        params_from_iter(&ids),
    )?
    .iter()
    .filter(|r| !asked.contains(&flag_name(s(r, "code")))) // вече е твърдение в казуса
    .map(|r| format!("{}: {}. {}", py(r.get("name")), flag_name(s(r, "code")).to_lowercase(), py(r.get("detail"))))
    .collect();

    // право на отговор
    let mut answers = vec![];
    for r in casework::replies(conn, cid, today)? {
        match s(&r, "state") {
            "answered" => answers.push(format!("{} отговаря ({}): „{}“", s(&r, "party"), s(&r, "answered"), py(r.get("response")))),
            "expired" => {
                let ch = if s(&r, "channel").is_empty() { String::new() } else { format!(" ({})", s(&r, "channel")) };
                answers.push(format!(
                    "Редакцията потърси {} на {}{ch}. До {} отговор не беше получен.",
                    s(&r, "party"),
                    py(r.get("asked")),
                    py(r.get("deadline"))
                ));
            }
            _ => {}
        }
    }
    for src in casework::sources(conn, cid)? {
        if f(&src, "confidential") == 0.0 {
            notes.note(&format!("{} ({}, {})", s(&src, "title"), py(src.get("kind")), py(src.get("accessed"))), src.get("url").and_then(Value::as_str));
        }
    }
    let mut problems =
        if s(&case, "status") != "published" { casework::blockers(conn, cid, "published", today)? } else { vec![] };
    problems.extend(verify(&body, today));
    Ok(Some(json!({
        "case": case, "body": body, "checked": checked, "answers": answers, "unverified": unverified,
        "questions": questions, "notes": notes.0, "problems": problems,
    })))
}

static ZERO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[^\d ]) ?0 €").unwrap());

/// Автоматична проверка на текста: всяко изречение с източник, без дата в бъдещето, без празни суми.
fn verify(body: &[Value], today: &str) -> Vec<String> {
    let mut out = vec![];
    for b in body {
        let text = take(b["text"].as_str().unwrap_or(""), 80);
        let date = b["date"].as_str().unwrap_or("");
        if b["ref"].is_null() {
            out.push(format!("Изречение без източник: „{text}“"));
        }
        if !date.is_empty() && date > today {
            out.push(format!("Дата в бъдещето ({date}): „{text}“"));
        }
        if ZERO.is_match(b["text"].as_str().unwrap_or("")) {
            out.push(format!("Нулева сума: „{text}“"));
        }
    }
    out
}

pub fn markdown(d: &Value) -> String {
    let sup = |n: &Value| n.as_u64().map_or(String::new(), |n| format!("[{n}]"));
    let st = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let arr = |k: &str| d[k].as_array().cloned().unwrap_or_default();
    let mut lines = vec![format!("# {}", st(&d["case"], "title")), String::new()];
    if !arr("problems").is_empty() {
        lines.push("> **Не е готово за публикуване:**".into());
        lines.extend(arr("problems").iter().map(|p| format!("> - {}", p.as_str().unwrap_or(""))));
        lines.push(String::new());
    }
    for (key, title) in SECTIONS {
        let part: Vec<Value> = arr("body").into_iter().filter(|b| b["section"] == key).collect();
        if part.is_empty() {
            continue;
        }
        if !title.is_empty() {
            lines.extend([format!("## {title}"), String::new()]);
        }
        if key == "lede" {
            lines.push(part.iter().map(|b| format!("{}.{}", st(b, "text"), sup(&b["ref"]))).collect::<Vec<_>>().join(" "));
        } else {
            lines.extend(part.iter().map(|b| format!("- {}.{}", st(b, "text"), sup(&b["ref"]))));
        }
        lines.push(String::new());
    }
    if !arr("checked").is_empty() {
        lines.extend(["## Проверено от редакцията".into(), String::new()]);
        lines.extend(arr("checked").iter().map(|c| format!("- {} (как: {}){}", st(c, "text"), st(c, "how"), sup(&c["ref"]))));
        lines.push(String::new());
    }
    if !arr("answers").is_empty() {
        lines.extend(["## Позиция на засегнатите".into(), String::new()]);
        lines.extend(arr("answers").iter().map(|a| format!("- {}", a.as_str().unwrap_or(""))));
        lines.push(String::new());
    }
    if !arr("unverified").is_empty() || !arr("questions").is_empty() {
        lines.extend(["## Непроверено: не за публикуване".into(), String::new()]);
        lines.extend(arr("unverified").iter().map(|u| format!("- {}", u.as_str().unwrap_or(""))));
        lines.extend(arr("questions").iter().map(|q| format!("- Въпрос за проверка и право на отговор: {}", q.as_str().unwrap_or(""))));
        lines.push(String::new());
    }
    lines.extend(["## Източници".into(), String::new()]);
    for (i, n) in arr("notes").iter().enumerate() {
        let (src, url) = (n[0].as_str().unwrap_or(""), n[1].as_str().unwrap_or(""));
        lines.push(format!("{}. {src}{}", i + 1, if url.is_empty() { String::new() } else { format!(" {url}") }));
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_only_from_checked_facts() {
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO cases(id, title, created) VALUES(1, 'Казус', '2026-01-01');
             INSERT INTO entities(id, kind, name) VALUES('c:206111111', 'company', 'ДАРК ФОРЕСТ'), ('p:1', 'person', 'Иван Петров');
             INSERT INTO case_items VALUES(1, 'c:206111111', '', '2026-01-01'), (1, 'p:1', '', '2026-01-02');
             INSERT INTO links(src, dst, role, since, until, source) VALUES('p:1', 'c:206111111', 'управител', '2022-01-01', NULL, 'ТР');
             INSERT INTO contracts(id, buyer_name, winner_id, value, date, bids, title, notice, url)
               VALUES('t1', 'Община', 'c:206111111', 120000, '2024-05-01', 1, 'ремонт', '9', 'https://x/9');
             INSERT INTO flags VALUES('c:206111111', 'new_winner', 'учредена 2024', 3);",
        )
        .unwrap();
        let d = build(&c, 1, "2026-06-01").unwrap().unwrap();
        assert_eq!(
            d["body"][0]["text"],
            "„ДАРК ФОРЕСТ“ (ЕИК 206111111) е получила 120 000 € от обществени поръчки през 2024 г. (1 поръчка, от тях 1 с една оферта)"
        );
        assert!(d["questions"][0].as_str().unwrap().starts_with("ДАРК ФОРЕСТ: нова фирма печели поръчка."));
        let md = markdown(&d);
        assert!(md.contains("## Кой стои зад фирмите") && md.contains("1. Обществени поръчки"), "{md}");
        assert!(build(&c, 9, "2026-06-01").unwrap().is_none());
    }
}

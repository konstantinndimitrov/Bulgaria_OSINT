//! Автоматичен доклад (bgosint/report.py): хронология с източник за всеки факт.
use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value};

use crate::graph::group;
use crate::labels::{flag_name, CONTRACT_ROLE};
use crate::util::{f, py, s};
use crate::{rows, Row};

const TOP_CONTRACTS: usize = 8; // на фирма; останалите се обобщават в един ред
const TOP_PROJECTS: usize = 5;

fn money(v: f64) -> String {
    format!("{} €", crate::util::money(v))
}

fn fact(date: &str, text: String, source: String, url: Option<&Value>, kind: &str) -> Value {
    json!({"date": date, "text": text, "source": source, "url": url.cloned().unwrap_or(Value::Null), "kind": kind})
}

fn link_facts(r: &Row, names: &HashMap<String, String>) -> Vec<Value> {
    let name = |k: &str| names.get(s(r, k)).cloned().unwrap_or_else(|| s(r, k).to_string());
    let (a, b, role) = (name("src"), name("dst"), s(r, "role"));
    let src = py(r.get("source"));
    match group(role) {
        "match" => {
            let conf = r.get("confidence").filter(|v| v.as_f64().is_some_and(|x| x != 0.0)).map_or("?".into(), |v| py(Some(v)));
            vec![fact("", format!("{a} и {b} вероятно са едно и също лице (съвпадение по име, {conf}%). Проверете самоличността преди публикуване."), src, None, "warning")]
        }
        "family" => {
            let rel = if role.contains("родител") { "възможен родител или дете на" } else { "възможен брат/сестра на" };
            vec![fact("", format!("{a} е {rel} {b} (по фамилия и бащино име). Не е доказана роднинска връзка."), src, None, "warning")]
        }
        _ if role == CONTRACT_ROLE => vec![], // поръчките идват с подробностите си от таблицата contracts
        g => {
            let text = if g != "donation" {
                format!("{a} е вписан(а) като {role} на {b}.")
            } else {
                format!("{a} дарява на {b}: {}.", s(r, "note"))
            };
            let mut out = vec![fact(s(r, "since"), text, src.clone(), None, "fact")];
            if !s(r, "until").is_empty() {
                out.push(fact(s(r, "until"), format!("{a} е заличен(а) като {role} на {b}."), src, None, "fact"));
            }
            out
        }
    }
}

/// ids: обектите в доклада; links: връзките между тях. Връща {entities, facts, signals}.
pub fn build(conn: &Connection, ids: &[String], links: &[Row]) -> Result<Value> {
    let mut uniq: Vec<&String> = vec![];
    for i in ids {
        if !uniq.contains(&i) {
            uniq.push(i);
        }
    }
    let qm = if uniq.is_empty() { "''".to_string() } else { vec!["?"; uniq.len()].join(",") };
    let ents: HashMap<String, Row> = rows(conn, &format!("SELECT * FROM entities WHERE id IN ({qm})"), params_from_iter(&uniq))?
        .into_iter()
        .map(|r| (s(&r, "id").to_string(), r))
        .collect();
    let names: HashMap<String, String> = ents.iter().map(|(i, e)| (i.clone(), s(e, "name").to_string())).collect();
    let mut facts: Vec<Value> = links.iter().flat_map(|r| link_facts(r, &names)).collect();
    for cid in &uniq {
        let name = names.get(*cid).unwrap_or(cid);
        let won = rows(conn, "SELECT * FROM contracts WHERE winner_id=? ORDER BY value DESC", [cid])?;
        for c in won.iter().take(TOP_CONTRACTS) {
            let bids = c.get("bids").filter(|v| v.as_f64().is_some_and(|x| x != 0.0)).map_or("?".into(), |v| py(Some(v)));
            facts.push(fact(
                s(c, "date"),
                format!("{name} печели поръчка от {} за {} ({bids} оферти): „{}“.", py(c.get("buyer_name")), money(f(c, "value")), py(c.get("title"))),
                format!("TED {}", py(c.get("notice"))),
                c.get("url"),
                "fact",
            ));
        }
        if won.len() > TOP_CONTRACTS {
            let rest = &won[TOP_CONTRACTS..];
            let total: f64 = rest.iter().map(|c| f(c, "value")).sum();
            let last = rest.last().map_or("", |c| s(c, "date"));
            facts.push(fact(last, format!("{name} има още {} поръчки за {}.", rest.len(), money(total)), "TED".into(), None, "fact"));
        }
        let eu = rows(conn, "SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY eu_budget DESC", [cid])?;
        for p in eu.iter().take(TOP_PROJECTS) {
            facts.push(fact(
                s(p, "start"),
                format!("{name} получава {} от ЕС по проект „{}“ ({}).", money(f(p, "eu_budget")), py(p.get("name")), py(p.get("programme"))),
                format!("Kohesio {}", py(p.get("code"))),
                p.get("url"),
                "fact",
            ));
        }
        if eu.len() > TOP_PROJECTS {
            let total: f64 = eu.iter().map(|p| f(p, "eu_budget")).sum();
            facts.push(fact("", format!("{name} има общо {} проекта с еврофондове за {}.", eu.len(), money(total)), "Kohesio".into(), None, "fact"));
        }
        for d in rows(conn, "SELECT * FROM donations WHERE donor_id=?", [cid])? {
            facts.push(fact(
                s(&d, "date"),
                format!("{} дарява {} на {} ({}).", py(d.get("donor_name")), money(f(&d, "amount") + f(&d, "value")), py(d.get("party")), py(d.get("election"))),
                "ЕРИК, Сметна палата".into(),
                None,
                "fact",
            ));
        }
    }
    let sort_key = |f: &Value| (f["kind"] != "fact", f["date"].as_str().filter(|d| !d.is_empty()).unwrap_or("9999").to_string());
    facts.sort_by_key(sort_key);
    let flags = rows(
        conn,
        &format!("SELECT f.*, e.name FROM flags f JOIN entities e ON e.id = f.entity_id WHERE f.entity_id IN ({qm}) ORDER BY f.weight DESC"),
        params_from_iter(&uniq),
    )?;
    let signals: Vec<Value> =
        flags.iter().map(|r| json!({"name": r["name"], "flag": flag_name(s(r, "code")), "detail": r["detail"]})).collect();
    let entities: Vec<&Row> = uniq.iter().filter_map(|i| ents.get(*i)).collect();
    Ok(json!({"entities": entities, "facts": facts, "signals": signals}))
}

/// Доклад като Markdown.
pub fn markdown(title: &str, rep: &Value) -> String {
    let arr = |k: &str| rep[k].as_array().cloned().unwrap_or_default();
    let st = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let mut lines = vec![
        format!("# {title}"),
        String::new(),
        "Автоматично генерирана чернова от bulgaria_osint. Всеки факт е с източник. Съвпаденията по име (≈) и роднинските връзки са хипотези за проверка.".into(),
        String::new(),
        "## Участници".into(),
        String::new(),
    ];
    for e in arr("entities") {
        let id = st(&e, "id");
        let uic = id.strip_prefix("c:").map_or(String::new(), |u| format!(", ЕИК {u}"));
        let addr = if st(&e, "address").is_empty() { String::new() } else { format!(", {}", st(&e, "address")) };
        lines.push(format!("- **{}**{uic}{addr}", py(e.get("name"))));
    }
    lines.extend([String::new(), "## Хронология".into(), String::new()]);
    for f in arr("facts").iter().filter(|f| f["kind"] == "fact") {
        let src = if st(f, "url").is_empty() { st(f, "source") } else { format!("[{}]({})", st(f, "source"), st(f, "url")) };
        let date = if st(f, "date").is_empty() { "без дата".into() } else { st(f, "date") };
        lines.push(format!("- **{date}**: {} *({src})*", st(f, "text")));
    }
    let warnings: Vec<Value> = arr("facts").into_iter().filter(|f| f["kind"] == "warning").collect();
    if !warnings.is_empty() {
        lines.extend([String::new(), "## За проверка".into(), String::new()]);
        lines.extend(warnings.iter().map(|f| format!("- {} *({})*", st(f, "text"), st(f, "source"))));
    }
    let signals = arr("signals");
    if !signals.is_empty() {
        lines.extend([String::new(), "## Сигнали".into(), String::new()]);
        lines.extend(signals.iter().map(|s| format!("- {}: **{}**: {}", py(s.get("name")), st(s, "flag"), py(s.get("detail")))));
    }
    lines.join("
") + "
"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_with_sources_in_date_order() {
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name) VALUES('c:1', 'company', 'Ф'), ('p:1', 'person', 'А');
             INSERT INTO links(src, dst, role, since, until, source) VALUES('p:1', 'c:1', 'управител', '2022-01-01', '2023-01-01', 'ТР');
             INSERT INTO contracts(id, buyer_name, winner_id, value, date, bids, title, notice)
               VALUES('t1', 'Община', 'c:1', 1500.0, '2021-03-01', 1, 'ремонт', '123');",
        )
        .unwrap();
        let links = rows(&c, "SELECT * FROM links", []).unwrap();
        let rep = build(&c, &["c:1".into(), "p:1".into()], &links).unwrap();
        let texts: Vec<&str> = rep["facts"].as_array().unwrap().iter().map(|f| f["text"].as_str().unwrap()).collect();
        assert_eq!(
            texts,
            [
                "Ф печели поръчка от Община за 1 500 € (1 оферти): „ремонт“.",
                "А е вписан(а) като управител на Ф.",
                "А е заличен(а) като управител на Ф."
            ]
        );
    }
}

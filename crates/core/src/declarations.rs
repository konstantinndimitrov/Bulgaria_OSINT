//! Декларации пред КПК за показване (bgosint/declarations.py: changes, timeline).
use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::labels::KPK_MOVED;
use crate::names::norm;
use crate::util::s;
use crate::{rows, Row};

const OWNER_ROLES: [&str; 4] = ["съдружник", "едноличен собственик", "придобил дял", "действителен собственик"];
const NEW: &str = "нов дял";
const GONE: &str = "дялът изчезва";
const MOVED: &str = "прехвърлен дял";

/// schemes.surname: фамилия без женското окончание („Сабрутева“ и „Сабрутев“ съвпадат).
pub fn surname(name: &str) -> String {
    let n = norm(name);
    let parts: Vec<&str> = n.split(' ').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 { parts[parts.len() - 1].trim_end_matches('а').to_string() } else { String::new() }
}

pub enum Filter<'a> {
    Official(&'a str),
    Company(&'a str),
    All,
}

/// Промени в декларираните дялове между две поредни години, за които лицето е подало декларация:
/// нов, изчезнал и прехвърлен дял; за изчезналите и прехвърлените – кой е собственик сега по ТР.
pub fn changes(conn: &Connection, by: Filter) -> Result<Vec<Value>> {
    let (cond, arg, company) = match by {
        Filter::Official(o) => ("official_id = ?1", o, None),
        Filter::Company(c) => ("official_id IN (SELECT official_id FROM kpk_holdings WHERE company_id = ?1)", c, Some(c)),
        Filter::All => ("?1 = ?1", "", None),
    };
    // по реда на първата поява, като dict в Python
    let mut filed: Vec<(String, Vec<String>)> = vec![];
    for r in rows(conn, &format!("SELECT official_id, year FROM kpk_filings WHERE {cond}"), [arg])? {
        let (oid, y) = (s(&r, "official_id").to_string(), s(&r, "year").to_string());
        match filed.iter_mut().find(|f| f.0 == oid) {
            Some(f) if !f.1.contains(&y) => f.1.push(y),
            Some(_) => {}
            None => filed.push((oid, vec![y])),
        }
    }
    let mut held: HashMap<(String, String), Vec<Row>> = HashMap::new();
    for r in rows(conn, &format!("SELECT * FROM kpk_holdings WHERE {cond}"), [arg])? {
        held.entry((s(&r, "official_id").into(), s(&r, "year").into())).or_default().push(r);
    }
    let mut owners_cache: HashMap<String, Vec<Row>> = HashMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut out = vec![];
    let stakes = |rs: &[Row]| -> Vec<((String, String), Row)> {
        let mut v: Vec<((String, String), Row)> = vec![];
        for r in rs.iter().filter(|r| s(r, "role") != KPK_MOVED) {
            let k = (s(r, "company_id").to_string(), norm(s(r, "holder")));
            match v.iter_mut().find(|x| x.0 == k) {
                Some(x) => x.1 = r.clone(),
                None => v.push((k, r.clone())),
            }
        }
        v
    };
    for (oid, ys) in &mut filed {
        ys.sort();
        for i in 0..ys.len() {
            let empty = vec![];
            let rows2 = held.get(&(oid.clone(), ys[i].clone())).unwrap_or(&empty);
            let stakes2 = stakes(rows2);
            let mut found: Vec<(&str, Row)> = rows2.iter().filter(|r| s(r, "role") == KPK_MOVED).map(|r| (MOVED, r.clone())).collect();
            if i > 0 {
                let stakes1 = stakes(held.get(&(oid.clone(), ys[i - 1].clone())).unwrap_or(&empty));
                found.extend(stakes2.iter().filter(|(k, _)| !stakes1.iter().any(|x| &x.0 == k)).map(|(_, r)| (NEW, r.clone())));
                let moved: Vec<(String, String)> =
                    found.iter().map(|(_, r)| (s(r, "company_id").to_string(), norm(s(r, "holder")))).collect();
                found.extend(
                    stakes1
                        .iter()
                        .filter(|(k, _)| !stakes2.iter().any(|x| &x.0 == k) && !moved.contains(k))
                        .map(|(_, r)| (GONE, r.clone())),
                );
            }
            for (kind, r) in found {
                if company.is_some_and(|c| s(&r, "company_id") != c) {
                    continue;
                }
                if !names.contains_key(oid) {
                    let n: Option<String> =
                        conn.query_row("SELECT name FROM entities WHERE id = ?", [oid.as_str()], |x| x.get(0)).optional()?;
                    names.insert(oid.clone(), n.unwrap_or_else(|| oid.clone()));
                }
                let official = &names[oid];
                let now = if kind != NEW { owners(conn, &mut owners_cache, s(&r, "company_id"), s(&r, "holder"), official)? } else { vec![] };
                let relative: Vec<Value> = now.iter().filter(|o| o["relative"] == true).cloned().collect();
                out.push(json!({
                    "official_id": oid, "official": official, "year_from": if i > 0 { json!(ys[i - 1]) } else { Value::Null },
                    "year": ys[i], "kind": kind, "company_id": r["company_id"], "company": r["company"], "holder": r["holder"],
                    "holder_id": r["holder_id"], "share": r["share"], "value": r["value"], "owners": now, "relative": relative,
                }));
            }
        }
    }
    // стабилно, като sort(key=(year, kind), reverse=True)
    out.sort_by(|a, b| (b["year"].as_str(), b["kind"].as_str()).cmp(&(a["year"].as_str(), a["kind"].as_str())));
    Ok(out)
}

fn owners(conn: &Connection, cache: &mut HashMap<String, Vec<Row>>, cid: &str, holder: &str, official: &str) -> Result<Vec<Value>> {
    if !cache.contains_key(cid) {
        let found = if cid.starts_with("c:") {
            rows(
                conn,
                "SELECT l.src, e.name, l.role, l.since FROM links l JOIN entities e ON e.id = l.src
                 WHERE l.dst = ?1 AND l.until IS NULL AND l.role IN (?2, ?3, ?4, ?5)",
                rusqlite::params![cid, OWNER_ROLES[0], OWNER_ROLES[1], OWNER_ROLES[2], OWNER_ROLES[3]],
            )?
        } else {
            vec![]
        };
        cache.insert(cid.to_string(), found);
    }
    // едно лице с няколко роли: веднъж (позицията от първата, данните от последната)
    let mut uniq: Vec<&Row> = vec![];
    for o in &cache[cid] {
        match uniq.iter().position(|u| s(u, "src") == s(o, "src")) {
            Some(i) => uniq[i] = o,
            None => uniq.push(o),
        }
    }
    let hs = surname(holder);
    let skip = [norm(holder), norm(official)];
    Ok(uniq
        .into_iter()
        .filter(|o| !skip.contains(&norm(s(o, "name"))))
        .map(|o| {
            let relative = !hs.is_empty() && surname(s(o, "name")) == hs;
            json!({"id": o["src"], "name": o["name"], "role": o["role"], "since": o["since"], "relative": relative})
        })
        .collect())
}

/// Дяловете на длъжностното лице по години, без прехвърлените: {година: [{id, name}]}.
pub fn timeline(conn: &Connection, official: &str) -> Result<Value> {
    let mut out = serde_json::Map::new();
    for r in rows(conn, "SELECT DISTINCT year FROM kpk_filings WHERE official_id = ? ORDER BY year", [official])? {
        out.insert(s(&r, "year").to_string(), json!([]));
    }
    for r in rows(conn, "SELECT * FROM kpk_holdings WHERE official_id = ? AND role != ?", [official, KPK_MOVED])? {
        if let Some(Value::Array(a)) = out.get_mut(s(&r, "year")) {
            a.push(json!({"id": r["company_id"], "name": r["company"]}));
        }
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stake_gone_to_same_surname() {
        assert_eq!(surname("Мария Сабрутева"), "сабрутев");
        assert_eq!(surname("Иван"), "");
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name) VALUES('kpk:1', 'person', 'Иван Петров'), ('p:2', 'person', 'Мария Петрова'),
               ('c:1', 'company', 'Ф');
             INSERT INTO kpk_filings VALUES('kpk:1', '2024', 'кмет'), ('kpk:1', '2025', 'кмет');
             INSERT INTO kpk_holdings VALUES('kpk:1', '2024', NULL, 'Иван Петров', 'c:1', 'Ф', 'декларирани дялове (КПК)', '50%', '100');
             INSERT INTO links(src, dst, role, since, until, source) VALUES('p:2', 'c:1', 'съдружник', '2025-02-01', NULL, 'ТР');",
        )
        .unwrap();
        let ch = changes(&c, Filter::Official("kpk:1")).unwrap();
        assert_eq!(ch.len(), 1);
        assert_eq!(ch[0]["kind"], GONE);
        assert_eq!(ch[0]["year_from"], "2024");
        assert_eq!(ch[0]["owners"][0]["relative"], true);
        assert_eq!(changes(&c, Filter::Company("c:1")).unwrap().len(), 1);
        assert_eq!(timeline(&c, "kpk:1").unwrap(), json!({"2024": [{"id": "c:1", "name": "Ф"}], "2025": []}));
    }
}

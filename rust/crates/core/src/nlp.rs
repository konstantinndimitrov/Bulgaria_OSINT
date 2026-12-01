//! Разпознаване на имена в документи (bgosint/nlp.py): ЕИК, лица (три имена по българския модел), фирми (с правна форма).
use std::collections::BTreeSet;
use std::sync::LazyLock;

use anyhow::Result;
use fancy_regex::Regex;
use rusqlite::{params, Connection};

use crate::names::{core_name, norm};

// Име Бащино Фамилия: бащиното и фамилията завършват като български фамилни имена
static PERSON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b([А-ЯЁЪЬЮЯ][а-яёъьюя]+)\s+([А-ЯЁЪЬЮЯ][а-яёъьюя]+(?:ов|ев|ова|ева|ин|ина))\s+([А-ЯЁЪЬЮЯ][а-яёъьюя]+(?:ов|ев|ова|ева|ски|ска|ин|ина|ян|янова))\b|\b([А-ЯЁЪЬЮЯ]{2,})\s+([А-ЯЁЪЬЮЯ]{2,}(?:ОВ|ЕВ|ОВА|ЕВА|ИН|ИНА))\s+([А-ЯЁЪЬЮЯ]{2,}(?:ОВ|ЕВ|ОВА|ЕВА|СКИ|СКА|ИН|ИНА))\b",
    )
    .unwrap()
});
static COMPANY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[„"«]?([A-ZА-ЯЁЪЬЮЯ0-9][^,;\n„“"«»()]{1,60}?)[“"»]?\s+(ЕООД|ООД|ЕАД|АД|ЕТ|ДЗЗД|КДА|КД|СД)(?![А-Яа-я])"#).unwrap()
});
static UIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:ЕИК|БУЛСТАТ|ЕИК/ПИК)[\s:№]*(\d{9}|\d{13})\b|\b(\d{9}|\d{13})\b").unwrap());

pub fn people(text: &str) -> BTreeSet<String> {
    PERSON
        .captures_iter(text)
        .flatten()
        .map(|m| m.iter().skip(1).flatten().map(|g| g.as_str()).collect::<Vec<_>>().join(" "))
        .collect()
}

pub fn companies(text: &str) -> BTreeSet<String> {
    COMPANY
        .captures_iter(text)
        .flatten()
        .filter(|m| m[1].trim().chars().count() > 1)
        .map(|m| format!("{} {}", m[1].trim(), &m[2]))
        .collect()
}

pub fn uics(text: &str) -> BTreeSet<String> {
    UIC.captures_iter(text).flatten().filter_map(|m| m.get(1).or(m.get(2)).map(|g| g.as_str().to_string())).collect()
}

/// Известни: [(id, съвпадение)] по реда на намиране; непознати: [(вид, текст)].
pub type Analysis = (Vec<(String, String)>, Vec<(String, String)>);

fn add(known: &mut Vec<(String, String)>, id: String, m: &str) {
    if !known.iter().any(|(k, _)| *k == id) {
        known.push((id, m.to_string()));
    }
}

pub fn analyse(conn: &Connection, text: &str) -> Result<Analysis> {
    let (mut known, mut unknown) = (vec![], vec![]);
    for u in uics(text) {
        let id = format!("c:{u}");
        if conn.query_row("SELECT 1 FROM entities WHERE id=?", [&id], |_| Ok(())).is_ok() {
            add(&mut known, id, &format!("ЕИК {u}"));
        } else if Regex::new(&format!(r"(?:ЕИК|БУЛСТАТ)[\s:№/ПИК]*{u}"))?.is_match(text)? {
            unknown.push(("ЕИК".into(), u));
        }
    }
    for name in people(text) {
        let ids = ids(conn, "SELECT id FROM entities WHERE name_norm=? AND kind='person' LIMIT 5", params![norm(&name)])?;
        if ids.is_empty() {
            unknown.push(("лице".into(), name));
            continue;
        }
        ids.into_iter().for_each(|i| add(&mut known, i, &name));
    }
    for name in companies(text) {
        let ids = ids(
            conn,
            "SELECT id FROM entities WHERE kind='company' AND (name_norm=? OR name_norm=?) LIMIT 5",
            params![norm(&name), core_name(&name)],
        )?;
        if ids.is_empty() {
            unknown.push(("фирма".into(), name));
            continue;
        }
        ids.into_iter().for_each(|i| add(&mut known, i, &name));
    }
    Ok((known, unknown))
}

fn ids(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<String>> {
    Ok(conn.prepare_cached(sql)?.query_map(p, |r| r.get(0))?.collect::<Result<_, _>>()?)
}

static WORDS: LazyLock<Regex> = LazyLock::new(|| {
    let w = r"[А-ЯЁЪЬЮЯA-Z][А-Яа-яЁёЪъЬьЮюЯяA-Za-z\-]+";
    Regex::new(&format!(r"(?:{w}\s+){{1,3}}{w}")).unwrap()
});

/// ЕИК, лица и фирми от текста, които са в базата (и известни имена извън модела по-горе).
pub fn find_entities(conn: &Connection, text: &str) -> Result<Vec<(String, String)>> {
    let (mut known, _) = analyse(conn, text)?;
    let found: BTreeSet<String> = WORDS.find_iter(text).flatten().map(|m| m.as_str().to_string()).collect();
    for m in found {
        for i in ids(conn, "SELECT id FROM entities WHERE name_norm=? LIMIT 5", params![norm(&m)])? {
            add(&mut known, i, &m);
        }
    }
    Ok(known)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_text() {
        // същият пример като в tests/test_core.py
        let text = "Договор между „Алфа Тест“ ЕООД, ЕИК 206111111, представлявано от Иван Петров Иванов, и ГАМА ПРОЕКТ ЕООД.";
        assert!(people(text).contains("Иван Петров Иванов"));
        let c = companies(text);
        assert!(c.contains("Алфа Тест ЕООД") && c.contains("ГАМА ПРОЕКТ ЕООД"), "{c:?}");
        assert_eq!(uics(text).into_iter().collect::<Vec<_>>(), ["206111111"]);
        let (_d, conn) = crate::db::test_db();
        conn.execute("INSERT INTO entities(id, kind, name, name_norm) VALUES('p:1', 'person', 'Иван Петров Иванов', 'иван петров иванов')", []).unwrap();
        let (known, unknown) = analyse(&conn, text).unwrap();
        assert_eq!(known, [("p:1".to_string(), "Иван Петров Иванов".to_string())]);
        assert!(unknown.contains(&("ЕИК".to_string(), "206111111".to_string())));
    }
}

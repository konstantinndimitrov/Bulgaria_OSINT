//! Актуално състояние на ЕДНА фирма от портала на Агенцията по вписванията (bgosint/tr_portal.py).
//! Само при поискване за конкретна фирма, не за масово сваляне. Порталът показва имена без идентификатори,
//! затова лицата се свързват с известно лице със същото име в същата фирма, ако има такова.
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use bgosint_core::db::{upsert_entity, Extra};
use bgosint_core::norm;
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

const URL: &str = "https://portal.registryagency.bg/CR/api/Deeds/";
// shortcut: 00070, 00190, 00230, 00050, 00310 са сверени с реални данни; останалите кодове са по номерацията на полетата в ТР.
const FIELD_ROLES: &[(&str, &str)] = &[
    ("00070", "управител"), ("00071", "член на управителен орган"), ("00090", "член на съвета на директорите"),
    ("00100", "член на управителния съвет"), ("00110", "член на надзорния съвет"), ("00120", "прокурист"),
    ("00190", "съдружник"), ("00200", "неограничено отговорен съдружник"), ("00230", "едноличен собственик"),
    ("00530", "действителен собственик"), ("05020", "ликвидатор"), ("04020", "синдик"),
];

static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<p class='field-text'>(.*?)</p>").unwrap());
static BR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<br\s*/?>").unwrap());
static UIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ЕИК/ПИК\s*(\d{9,13})").unwrap());
static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#[0-9]+|#[xX][0-9a-fA-F]+|[a-zA-Z]+);").unwrap());

/// shortcut: само честите HTML символи (&amp; &quot; &nbsp; числовите); при други имена в портала – пълна таблица.
fn unescape(s: &str) -> String {
    ENTITY
        .replace_all(s, |c: &regex::Captures| {
            let e = &c[1];
            let ch = match e {
                "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
                _ if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
                _ => None,
            };
            ch.map_or_else(|| c[0].to_string(), String::from)
        })
        .into_owned()
}

fn records(html: &str) -> Vec<String> {
    FIELD.captures_iter(html).map(|c| unescape(&BR.replace_all(&c[1], "\n")).trim().to_string()).collect()
}

/// None, ако ЕИК не е вписан в ТР (общини, болници, училища са само в БУЛСТАТ: порталът връща празен отговор).
pub fn fetch(uic: &str) -> Result<Option<Value>> {
    let body = crate::net::get(&format!("{URL}{uic}"), Duration::from_secs(30))?;
    let text = String::from_utf8_lossy(&body);
    Ok(if text.trim().is_empty() { None } else { Some(serde_json::from_str(&text)?) })
}

fn date10(f: &Value) -> String {
    f["fieldEntryDate"].as_str().unwrap_or("").chars().take(10).collect()
}

/// Записва актуалното състояние. Връща броя нови връзки.
pub fn apply(conn: &Connection, uic: &str, data: &Value) -> Result<usize> {
    let cid = format!("c:{uic}");
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let source = format!("ТР портал, актуално към {today}");
    let arr = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut fields: Vec<Value> = vec![];
    for s in arr(data, "sections") {
        for sd in arr(&s, "subDeeds") {
            for g in arr(&sd, "groups") {
                fields.extend(arr(&g, "fields"));
            }
        }
    }
    let by = |ident: &str| -> Vec<&Value> { fields.iter().filter(|f| f["fieldIdent"].as_str() == Some(ident)).collect() };
    let first = |ident: &str| -> Option<String> {
        by(ident).first().and_then(|f| records(f["htmlData"].as_str().unwrap_or("")).into_iter().next())
    };
    let seat = first("00050").map(|s| s.replace('\n', ", "));
    let registered = by("00010").first().map(|f| date10(f)).filter(|d| !d.is_empty());
    let (legal_form, capital) = (first("00030"), first("00310"));
    let name = data["companyName"].as_str().filter(|n| !n.is_empty()).unwrap_or(uic);
    upsert_entity(
        conn,
        &cid,
        "company",
        name,
        &source,
        Extra { legal_form: legal_form.as_deref(), address: seat.as_deref(), capital: capital.as_deref(), registered: registered.as_deref() },
    )?;
    conn.execute(
        "UPDATE entities SET kind='company', registered=coalesce(registered, ?), updated=? WHERE id=?",
        params![registered, today, cid],
    )?;
    let mut added = 0;
    for (ident, role) in FIELD_ROLES {
        for f in by(ident) {
            let since = date10(f);
            for rec in records(f["htmlData"].as_str().unwrap_or("")) {
                let pname = rec.split(',').next().unwrap_or("").split('\n').next().unwrap_or("").trim().to_string();
                if pname.is_empty() {
                    continue;
                }
                let (pid, kind) = match UIC.captures(&rec) {
                    Some(m) => (format!("c:{}", &m[1]), "company"),
                    None => {
                        let known: Option<String> = conn
                            .query_row(
                                "SELECT l.src FROM links l JOIN entities e ON e.id=l.src WHERE l.dst=? AND e.name_norm=? LIMIT 1",
                                params![cid, norm(&pname)],
                                |r| r.get(0),
                            )
                            .optional()?;
                        (known.unwrap_or_else(|| format!("p:{}@{uic}", norm(&pname))), "person")
                    }
                };
                upsert_entity(conn, &pid, kind, &pname, &source, Extra::default())?;
                let exists = conn
                    .query_row("SELECT 1 FROM links WHERE src=? AND dst=? AND role=? AND until IS NULL", params![pid, cid, role], |_| Ok(()))
                    .optional()?
                    .is_some();
                if !exists {
                    added += conn.execute(
                        "INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) VALUES(?, ?, ?, ?, NULL, ?, ?, NULL)",
                        params![pid, cid, role, since, source, ident],
                    )?;
                }
            }
        }
    }
    conn.execute(
        "DELETE FROM search WHERE id IN (SELECT id FROM entities WHERE id=?1 OR id IN (SELECT src FROM links WHERE dst=?1))",
        [&cid],
    )?;
    conn.execute(
        "INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities WHERE id=?1 OR id IN (SELECT src FROM links WHERE dst=?1)",
        [&cid],
    )?;
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn applies_owner_and_manager() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        Connection::open(&path).unwrap();
        let c = bgosint_core::connect(&path).unwrap();
        let field = |ident: &str, html: &str| json!({"fieldIdent": ident, "fieldEntryDate": "2019-04-02T00:00:00", "htmlData": html});
        let data = json!({"companyName": "ДАРК ФОРЕСТ", "sections": [{"subDeeds": [{"groups": [{"fields": [
            field("00010", ""),
            field("00050", "<p class='field-text'>София<br/>ул. &quot;Шипка&quot; 1</p>"),
            field("00070", "<p class='field-text'>Иван Петров, България</p>"),
            field("00230", "<p class='field-text'>ХОЛДИНГ АД, ЕИК/ПИК 206111111</p>"),
        ]}]}]}]});
        assert_eq!(apply(&c, "206222222", &data).unwrap(), 2);
        assert_eq!(apply(&c, "206222222", &data).unwrap(), 0); // второ зареждане не дублира
        let (addr, reg): (String, String) =
            c.query_row("SELECT address, registered FROM entities WHERE id='c:206222222'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(addr, "София, ул. \"Шипка\" 1");
        assert_eq!(reg, "2019-04-02");
        let owner: String = c.query_row("SELECT src FROM links WHERE role='едноличен собственик'", [], |r| r.get(0)).unwrap();
        assert_eq!(owner, "c:206111111");
        let n: i64 = c.query_row("SELECT count(*) FROM search WHERE text MATCH '\"иван петров\"'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }
}

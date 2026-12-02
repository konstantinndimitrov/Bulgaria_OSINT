//! Всички обявления за анекси от дневните отворени данни на ЦАИС ЕОП (storage.eop.bg, CC BY 4.0):
//! дата, стойност преди и след, причина, връзка към ТЕД. Стъпва по дни; последният внесен ден е в meta.
use std::time::Duration;

use anyhow::{bail, Result};
use chrono::{Duration as Days, NaiveDate};
use regex::Regex;
use rusqlite::{params, Connection};
use serde_json::Value;

use crate::net;

const BASE: &str = "https://storage.eop.bg";
const BGN: f64 = 1.95583;
const PARALLEL: usize = 8;
const FIRST_DAY: &str = "2020-06-14";

type Row = (i64, String, String, String, String, Option<f64>, Option<f64>, String, String, Option<String>, Option<i64>);

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn text(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        o => o.to_string(),
    }
}

/// „1 234,56“ -> евро (BGN се дели на 1.95583)
fn eur(v: &Value, cur: &str) -> Option<f64> {
    let s: String = v.as_str().unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect::<String>().replace(',', ".");
    let x: f64 = s.parse().ok()?;
    Some(if cur == "BGN" { x / BGN } else { x })
}

pub fn parse(body: &[u8]) -> Result<Vec<Row>> {
    let s = std::str::from_utf8(body)?.trim_start_matches('\u{feff}');
    let Value::Array(a) = serde_json::from_str(s)? else { bail!("не е масив") };
    Ok(a.iter()
        .filter_map(|r| {
            let id = text(r, "noticeId").parse().ok()?;
            let cur = text(r, "contractCurrency");
            let reason = [text(r, "changeReasonDescription"), text(r, "changeReason")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            let ted = Some(text(r, "linkToOjEu")).filter(|s| s.starts_with("http"));
            Some((
                id, text(r, "uniqueProcurementNumber"), text(r, "contractNumber"), text(r, "lotIdentifier"),
                text(r, "publicationDate").chars().take(10).collect(),
                eur(&r["lastContractValue"], &cur), eur(&r["currentContractValue"], &cur),
                reason, text(r, "changeDescription"), ted, text(r, "tenderId").parse().ok(),
            ))
        })
        .collect())
}

/// Редовете за деня; None, ако няма данни (403/404 или няма файл с анекси).
fn fetch(day: NaiveDate) -> Result<Option<Vec<Row>>> {
    let dir = format!("{BASE}/open-data-{day}/");
    let list = match net::get(&dir, Duration::from_secs(60)) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.to_string().contains("40") => return Ok(None),
        Err(e) => return Err(e),
    };
    let key = Regex::new("<Key>([^<]*анекси[^<]*)</Key>")?;
    let mut rows = vec![];
    for k in key.captures_iter(&list) {
        rows.extend(parse(&net::get(&format!("{dir}{}", enc(&k[1])), Duration::from_secs(300))?)?);
    }
    Ok(Some(rows))
}

/// Внася дните от последния внесен до днес; връща броя редове в таблицата.
pub fn run(conn: &Connection) -> Result<usize> {
    conn.busy_timeout(Duration::from_secs(60))?;
    let last: Option<String> = conn.query_row("SELECT value FROM meta WHERE key='annex_notices_last'", [], |r| r.get(0)).ok();
    let mut day: NaiveDate = last.as_deref().unwrap_or(FIRST_DAY).parse()?;
    let today = chrono::Local::now().date_naive();
    while day <= today {
        let days: Vec<NaiveDate> = (0..PARALLEL as i64).map(|i| day + Days::days(i)).filter(|d| *d <= today).collect();
        let got: Vec<Result<Option<Vec<Row>>>> = std::thread::scope(|s| {
            let hs: Vec<_> = days.iter().map(|d| s.spawn(move || fetch(*d))).collect();
            hs.into_iter().map(|h| h.join().expect("нишката падна")).collect()
        });
        for (d, r) in days.iter().zip(got) {
            let rows = r?;
            let tx = conn.unchecked_transaction()?;
            for x in rows.unwrap_or_default() {
                tx.execute(
                    "INSERT OR REPLACE INTO annex_notices VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                    params![x.0, x.1, x.2, x.3, x.4, x.5, x.6, x.7, x.8, x.9, x.10],
                )?;
            }
            tx.execute("INSERT OR REPLACE INTO meta VALUES('annex_notices_last', ?1)", [d.to_string()])?;
            tx.commit()?;
        }
        day += Days::days(days.len() as i64);
        eprintln!("анекси до {}", day - Days::days(1));
    }
    Ok(conn.query_row("SELECT count(*) FROM annex_notices", [], |r| r.get::<_, i64>(0))? as usize)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_bom_json() {
        let j = "\u{feff}[{\"noticeId\":5,\"publicationDate\":\"2025-03-01T10:00:00\",\"uniqueProcurementNumber\":\"U\",\"contractNumber\":\"C\",\"lastContractValue\":\"1 955,83\",\"currentContractValue\":\"3911,66\",\"contractCurrency\":\"BGN\",\"linkToOjEu\":null}]";
        let r = super::parse(j.as_bytes()).unwrap();
        assert_eq!((r[0].0, r[0].4.as_str()), (5, "2025-03-01"));
        assert!((r[0].5.unwrap() - 1000.0).abs() < 1e-6 && (r[0].6.unwrap() - 2000.0).abs() < 1e-6);
    }
}

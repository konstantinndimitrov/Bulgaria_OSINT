//! Национален концесионен регистър (nkr.government.bg): публичният CSV експорт на всички партиди на концесии.
//! Експортът няма ЕИК, срок и възнаграждение: концесионерът се свързва с фирма от ТР само при едно-единствено
//! съвпадение на името (с или без правната форма).
use std::time::Duration;

use anyhow::{bail, Result};
use bgosint_core::{core_name, norm};
use rusqlite::{params, Connection};

use crate::net;

pub const URL: &str = "https://nkr.government.bg/concessions/export?format=csv";

/// Минимален CSV парсер (RFC 4180: кавички, "" и нови редове в полето).
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field, mut quoted) = (vec![], vec![], String::new(), false);
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, _) => field.push(c),
            (false, '"') => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (false, '\r') => {}
            (false, _) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// „18.11.2026“ -> „2026-11-18“
fn iso(s: &str) -> Option<String> {
    let p: Vec<&str> = s.trim().split('.').collect();
    (p.len() == 3 && p[2].len() == 4).then(|| format!("{}-{}-{}", p[2], p[1], p[0]))
}

/// c:ЕИК на фирмата, ако името съвпада с точно една фирма.
fn company(conn: &Connection, name: &str) -> Result<Option<String>> {
    let (full, core) = (norm(name), core_name(name));
    if core.is_empty() {
        return Ok(None);
    }
    let ids: Vec<String> = conn
        .prepare("SELECT DISTINCT id FROM entities WHERE name_norm IN (?1, ?2) AND kind = 'company' AND id LIKE 'c:%' LIMIT 2")?
        .query_map(params![full, core], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok((ids.len() == 1).then(|| ids[0].clone()))
}

/// Сваля експорта и попълва concessions; връща (партиди, свързани с фирма).
pub fn run(conn: &Connection) -> Result<(usize, usize)> {
    let text = String::from_utf8(net::get(URL, Duration::from_secs(300))?)?;
    store(conn, &text)
}

pub fn store(conn: &Connection, text: &str) -> Result<(usize, usize)> {
    let rows = parse_csv(text);
    let Some(head) = rows.first() else { bail!("празен експорт от НКР") };
    let col = |name: &str| head.iter().position(|h| h.trim() == name);
    let cols: Vec<Option<usize>> = [
        "№ на партида на концесия", "Дата на откриване", "Свързана процедура", "Партида", "Европейски праг", "Наименование",
        "Вид на концесия", "Предмет на концесия", "Концедент", "Съвместни концеденти", "Концесионер", "Местонахождение",
        "Дата на сключване на договор", "Дата на влизане в сила", "Дата на приключване",
    ]
    .iter()
    .map(|n| col(n))
    .collect();
    if cols[0].is_none() || cols[10].is_none() {
        bail!("непознат формат на експорта от НКР: {head:?}");
    }
    let tx = conn.unchecked_transaction()?;
    let (mut n, mut linked) = (0, 0);
    for r in &rows[1..] {
        let v = |i: usize| cols[i].and_then(|c| r.get(c)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let Some(id) = v(0) else { continue };
        let who = v(10);
        let cid = match &who {
            Some(w) => company(&tx, w)?,
            None => None,
        };
        let d = |i: usize| v(i).and_then(|s| iso(&s));
        tx.execute(
            "INSERT OR REPLACE INTO concessions VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![id, d(1), v(2), v(3), v(4), v(5), v(6), v(7), v(8), v(9), who, cid, v(11), d(12), d(13), d(14)],
        )?;
        n += 1;
        linked += cid.is_some() as usize;
    }
    tx.execute("INSERT OR REPLACE INTO meta VALUES('nkr_last', date('now'))", [])?;
    tx.commit()?;
    Ok((n, linked))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::OptionalExtension;

    #[test]
    fn csv_quotes_and_newlines() {
        let r = parse_csv("\u{feff}a,b\r\n1,\"\"\"ЮППИ\"\" ООД\"\n2,\"x\ny\"\n");
        assert_eq!(r, vec![vec!["a", "b"], vec!["1", "\"ЮППИ\" ООД"], vec!["2", "x\ny"]]);
        assert_eq!(iso("18.11.2026").as_deref(), Some("2026-11-18"));
    }

    #[test]
    fn links_only_unique_company_name() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(bgosint_core::db::SCHEMA).unwrap();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name, name_norm) VALUES('c:104602731', 'company', 'ЮППИ', 'юппи'),
               ('c:1', 'company', 'ДВЕ', 'две'), ('c:2', 'company', 'ДВЕ', 'две');",
        )
        .unwrap();
        let csv = "№ на партида на концесия,Концесионер,Дата на откриване\n221-1/01.01.2026,\"\"\"ЮППИ\"\" ООД\",01.01.2026\n221-2/01.01.2026,ДВЕ ЕООД,\n";
        assert_eq!(store(&c, csv).unwrap(), (2, 1));
        let cid: Option<String> = c.query_row("SELECT company_id FROM concessions WHERE id='221-1/01.01.2026'", [], |r| r.get(0)).optional().unwrap().flatten();
        assert_eq!(cid.as_deref(), Some("c:104602731"));
    }
}

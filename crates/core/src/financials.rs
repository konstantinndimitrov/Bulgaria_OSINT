//! Годишни финансови отчети за показване (bgosint/financials.py: rows).
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::rows;
use crate::util::s;

const DOC: &str = "https://portal.registryagency.bg/CR/api/Documents/";

/// Отчетите на фирмата, най-новият първи, с линкове към документите („заглавие\tключ“ на ред).
pub fn rows_for(conn: &Connection, cid: &str) -> Result<Vec<Value>> {
    Ok(rows(conn, "SELECT * FROM financials WHERE company_id = ? ORDER BY year DESC", [cid])?
        .into_iter()
        .map(|mut r| {
            let links: Vec<Value> = s(&r, "docs")
                .lines()
                .map(|line| {
                    let (title, key) = line.split_once('\t').unwrap_or((line, ""));
                    json!({"title": title, "url": format!("{DOC}{key}")})
                })
                .collect();
            r.insert("links".into(), links.into());
            Value::Object(r)
        })
        .collect())
}

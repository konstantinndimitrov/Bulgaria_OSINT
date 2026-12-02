//! SQLite: същият файл и схема като bgosint/db.py.
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{bail, Context, Result};
use r2d2_sqlite::SqliteConnectionManager;
use regex::Regex;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Params};
use serde_json::{Map, Value};

use crate::names::{norm, search_text, LEGAL_SUFFIXES};

pub const SCHEMA: &str = include_str!("schema.sql");

pub type Pool = r2d2::Pool<SqliteConnectionManager>;
/// Ред като JSON обект: колона -> стойност (за шаблоните и /api).
pub type Row = Map<String, Value>;

/// Връзка към съществуваща база. Липсващ файл е грешка: празна база би показала празен сайт без обяснение.
pub fn connect(path: impl AsRef<Path>) -> Result<Connection> {
    let path = path.as_ref();
    if !path.is_file() {
        bail!("Няма база {}: задайте BGOSINT_DB или --db", path.display());
    }
    let conn = Connection::open(path).with_context(|| format!("отваряне на {}", path.display()))?;
    configure(&conn)?;
    Ok(conn)
}

/// Пул от връзки за уеба; всяка се настройва като connect().
pub fn pool(path: impl AsRef<Path>, size: u32) -> Result<Pool> {
    let path = path.as_ref();
    connect(path)?; // проверка за файла и схемата веднъж, преди пула
    let manager = SqliteConnectionManager::file(path).with_init(|c| configure(c).map_err(to_sqlite));
    Ok(r2d2::Pool::builder().max_size(size).build(manager)?)
}

fn to_sqlite(e: anyhow::Error) -> rusqlite::Error {
    rusqlite::Error::UserFunctionError(e.into())
}

static SCHEMA_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    Regex::new(r"IF NOT EXISTS (\w+)").unwrap().captures_iter(SCHEMA).map(|c| c[1].to_string()).collect()
});

/// PRAGMA, SQL функциите и схемата (само ако липсва таблица или индекс: CREATE иска заключване за запис).
pub fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function("search_text", 1, flags, |ctx| {
        Ok(search_text(&ctx.get::<Option<String>>(0)?.unwrap_or_default()))
    })?;
    // lower() на SQLite е само за латиница
    conn.create_scalar_function("lower_bg", 1, flags, |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| s.to_lowercase())))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    for (k, v) in [("cache_size", "-262144"), ("mmap_size", "1073741824"), ("temp_store", "MEMORY"), ("synchronous", "NORMAL")] {
        conn.pragma_update(None, k, v)?;
    }
    let have: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if !SCHEMA_NAMES.iter().all(|n| have.contains(n)) {
        conn.execute_batch(SCHEMA)?;
    }
    // бази от по-стара версия
    add_column(conn, "docs", "note", "TEXT")?;
    add_column(conn, "links", "confidence", "INTEGER")?;
    for (col, decl) in [("hypothesis", "TEXT"), ("status", "TEXT DEFAULT 'lead'"), ("lead_key", "TEXT")] {
        add_column(conn, "cases", col, decl)?;
    }
    Ok(())
}

fn add_column(conn: &Connection, table: &str, col: &str, decl: &str) -> Result<()> {
    let cols: Vec<String> = conn
        .prepare(&format!("PRAGMA table_info({table})"))?
        .query_map([], |r| r.get(1))?
        .collect::<Result<_, _>>()?;
    if !cols.iter().any(|c| c == col) {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {decl}"), [])?;
    }
    Ok(())
}

/// Всички редове на заявката като JSON обекти.
pub fn rows(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut q = stmt.query(params)?;
    while let Some(r) = q.next()? {
        let mut m = Map::with_capacity(names.len());
        for (i, n) in names.iter().enumerate() {
            let v = match r.get_ref(i)? {
                ValueRef::Null | ValueRef::Blob(_) => Value::Null,
                ValueRef::Integer(x) => x.into(),
                ValueRef::Real(x) => x.into(),
                ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
            };
            m.insert(n.clone(), v);
        }
        out.push(m);
    }
    Ok(out)
}

/// Допълнителните полета на обект (останалите са None).
#[derive(Default)]
pub struct Extra<'a> {
    pub legal_form: Option<&'a str>,
    pub address: Option<&'a str>,
    pub capital: Option<&'a str>,
    pub registered: Option<&'a str>,
}

/// Създава обект или допълва липсващите полета, без да презаписва известни стойности с празни.
pub fn upsert_entity(conn: &Connection, id: &str, kind: &str, name: &str, source: &str, x: Extra) -> Result<()> {
    conn.execute(
        "INSERT INTO entities(id, kind, name, name_norm, source, legal_form, address, address_key, country, capital, registered)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET legal_form=coalesce(excluded.legal_form, legal_form), address=coalesce(excluded.address, address),
           address_key=coalesce(excluded.address_key, address_key), country=coalesce(excluded.country, country),
           capital=coalesce(excluded.capital, capital), registered=coalesce(excluded.registered, registered)",
        rusqlite::params![id, kind, name, norm(name), source, x.legal_form, x.address, x.capital, x.registered],
    )?;
    Ok(())
}

pub fn get_meta(conn: &Connection) -> Result<Row> {
    Ok(rows(conn, "SELECT * FROM meta", [])?
        .into_iter()
        .map(|r| (crate::util::s(&r, "key").to_string(), r.get("value").cloned().unwrap_or(Value::Null)))
        .collect())
}

/// Търсене по име или ЕИК (bgosint/db.py: search).
pub fn search(conn: &Connection, q: &str, limit: i64, kind: Option<&str>) -> Result<Vec<Row>> {
    let q = q.trim();
    if !q.is_empty() && q.chars().all(char::is_numeric) {
        return rows(conn, "SELECT * FROM entities WHERE id = ?", [format!("c:{q}")]);
    }
    // „ДИМИТРОВ ШОП ООД“: в ТР името е без правната форма, затова тя не се търси
    let n = norm(q);
    let core = n.split(' ').filter(|w| !w.is_empty() && !LEGAL_SUFFIXES.contains(w)).collect::<Vec<_>>().join(" ");
    let q = if core.is_empty() { n } else { core };
    if q.chars().count() < 3 {
        return Ok(vec![]); // trigram индексът не търси по-къси низове
    }
    let phrase = format!("\"{}\"", q.replace('"', "\"\""));
    // Обща дума („иванов“) съвпада с 60 000 записа; четенето на всички от диска отнема до половин минута.
    // Подреждаме само кандидатите: първите 1000, всички с флагове и тези, чието име е или започва със заявката.
    // shortcut: при над 1000 съвпадения без флаг и с друго начало на името част от тях не се показват; при оплакване — пълнотекстов ранг.
    let mut sql = String::from(
        "WITH hits AS (SELECT id FROM search WHERE text MATCH ?1),
         cand AS (SELECT id FROM (SELECT id FROM hits LIMIT 1000)
           UNION SELECT id FROM hits WHERE id IN (SELECT entity_id FROM flags)
           UNION SELECT id FROM entities INDEXED BY entities_norm WHERE name_norm >= ?2 AND name_norm < ?2 || char(1114111) AND id IN (SELECT id FROM hits))
         SELECT e.*, (SELECT coalesce(sum(weight), 0) FROM flags f WHERE f.entity_id = e.id) score
         FROM cand s JOIN entities e ON e.id = s.id WHERE 1",
    );
    if kind.is_some() {
        sql += " AND e.kind = ?4";
    }
    // първо точното име, после името, което започва така, после фирмите; рискът подрежда останалото
    sql += " ORDER BY e.name_norm = ?2 DESC, e.name_norm LIKE ?2 || '%' DESC, e.kind = 'company' DESC, score DESC LIMIT ?3";
    match kind {
        Some(k) => rows(conn, &sql, rusqlite::params![phrase, q, limit, k]),
        None => rows(conn, &sql, rusqlite::params![phrase, q, limit]),
    }
}

#[cfg(test)]
pub(crate) fn test_db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    Connection::open(&path).unwrap();
    let c = connect(&path).unwrap();
    (dir, c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_db_is_an_error() {
        let e = connect("няма-такъв-файл.db").unwrap_err();
        assert!(e.to_string().contains("Няма база"));
    }

    #[test]
    fn search_by_name_and_uic() {
        let (_d, c) = test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name, name_norm) VALUES
               ('c:206111111', 'company', 'ДИМИТРОВ ШОП', 'димитров шоп'),
               ('p:1', 'person', 'Иван Димитров Шопов', 'иван димитров шопов');
             INSERT INTO flags VALUES('p:1', 'x', '', 5);
             INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities;",
        )
        .unwrap();
        let ids = |v: Vec<Row>| v.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        // правната форма не се търси; точното име е първо
        assert_eq!(ids(search(&c, "„Димитров шоп“ ООД", 10, None).unwrap()), ["c:206111111", "p:1"]);
        assert_eq!(ids(search(&c, "dimitrov shop", 10, Some("person")).unwrap()), ["p:1"]);
        assert_eq!(ids(search(&c, " 206111111 ", 10, None).unwrap()), ["c:206111111"]);
        assert!(search(&c, "ди", 10, None).unwrap().is_empty());
    }
}

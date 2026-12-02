//! Потребители и дневник (bgosint/users.py). Паролите са scrypt N=2^14, r=8, p=1, 64 байта, със сол:
//! съвместимо с вече добавените потребители.
use anyhow::{bail, Result};
use base64::Engine;
use rusqlite::{params, Connection, OptionalExtension};
use subtle::ConstantTimeEq;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS users(name TEXT PRIMARY KEY, salt BLOB, hash BLOB, created TEXT)";

fn hash(password: &str, salt: &[u8]) -> Vec<u8> {
    let p = scrypt::Params::new(14, 8, 1, 64).expect("валидни параметри");
    let mut out = vec![0u8; 64];
    scrypt::scrypt(password.as_bytes(), salt, &p, &mut out).expect("дължина 64");
    out
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn add(conn: &Connection, name: &str, password: &str) -> Result<()> {
    if password.chars().count() < 10 {
        bail!("Паролата трябва да е поне 10 знака");
    }
    conn.execute(SCHEMA, [])?;
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|e| anyhow::anyhow!("{e}"))?;
    conn.execute("INSERT OR REPLACE INTO users VALUES(?, ?, ?, ?)", params![name, &salt[..], hash(password, &salt), now()])?;
    Ok(())
}

/// Има ли потребители (само четене: CREATE би чакал, докато анализът пише).
pub fn enabled(conn: &Connection) -> Result<bool> {
    let has = conn.query_row("SELECT 1 FROM sqlite_master WHERE name = 'users'", [], |_| Ok(())).optional()?.is_some();
    Ok(has && conn.query_row("SELECT count(*) FROM users", [], |r| r.get::<_, i64>(0))? > 0)
}

/// Името от заглавката `Authorization: Basic`, ако паролата е вярна.
pub fn check(conn: &Connection, header: &str) -> Result<Option<String>> {
    let Some(b64) = header.strip_prefix("Basic ") else { return Ok(None) };
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) else { return Ok(None) };
    let Ok(text) = String::from_utf8(raw) else { return Ok(None) };
    let (name, password) = text.split_once(':').unwrap_or((&text, ""));
    let row: Option<(Vec<u8>, Vec<u8>)> = conn
        .query_row("SELECT salt, hash FROM users WHERE name = ?", [name], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.filter(|(salt, h)| bool::from(hash(password, salt).ct_eq(h))).map(|_| name.to_string()))
}

pub fn audit(conn: &Connection, user: &str, action: &str, target: &str, detail: &str) -> Result<()> {
    let detail: String = detail.chars().take(500).collect();
    conn.execute("INSERT INTO audit VALUES(?, ?, ?, ?, ?)", params![now(), user, action, target, detail])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_python() {
        // hashlib.scrypt(b'correct horse 1', salt=b'0123456789abcdef', n=2**14, r=8, p=1).hex()
        let want = "7587b6ab9fc9cdf8a731bbcf72ad101bdbaba952d1e8fcf5d362da2cd42d569ee4bad349c83e2be89a08abb6dd28d20e5a18546fc994c35b6cc81c30f58dde30";
        let got: String = hash("correct horse 1", b"0123456789abcdef").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn add_and_check() {
        let (_d, c) = crate::db::test_db();
        assert!(!enabled(&c).unwrap());
        assert!(add(&c, "ана", "късa").is_err());
        add(&c, "ана", "дълга парола 1").unwrap();
        assert!(enabled(&c).unwrap());
        let b = |s: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(s));
        assert_eq!(check(&c, &b("ана:дълга парола 1")).unwrap().as_deref(), Some("ана"));
        assert_eq!(check(&c, &b("ана:грешна")).unwrap(), None);
        assert_eq!(check(&c, "Bearer x").unwrap(), None);
    }
}

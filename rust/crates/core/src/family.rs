//! Възможни роднини по българските имена (bgosint/family.py): бащиното име се образува от личното име на родителя.
//! „ЙОРДАН ДИМИТРОВ УЗУНОВ“ и „ДИМИТЪР ЙОРДАНОВ УЗУНОВ“: същата фамилия, бащино Йорданов от Йордан. Посоката не може
//! да се определи без рождени дати, затова връзката е „родител или дете“. Сравняват се само хора, свързани с една фирма
//! или с фирми на един адрес. Резултатът е хипотеза (≈), не доказана роднинска връзка.
use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::leads::{PARENT_ROLE, SIBLING_ROLE};
use crate::names::norm;
use crate::rows;
use crate::util::s;

const SOURCE: &str = "анализ на имената";
const MAX_GROUP: usize = 60; // по-големи групи (банки, холдинги) дават твърде много случайни съвпадения
const VOWELS: &str = "аеиоуъюя";

/// Узунов/Узунова, Петровски/Петровска -> обща основа.
fn surname_key(s: &str) -> String {
    if let Some(b) = s.strip_suffix("ска") {
        return format!("{b}ски");
    }
    if let Some(b) = s.strip_suffix("цка") {
        return format!("{b}цки");
    }
    s.strip_suffix('а').unwrap_or(s).to_string()
}

fn patronymic_key(p: &str) -> &str {
    p.strip_suffix('а').unwrap_or(p) // Йорданова -> Йорданов
}

/// Възможни бащини имена (мъжка форма) от лично име.
fn patronymics(f: &str) -> HashSet<String> {
    let drop = |n: usize| f.chars().take(f.chars().count().saturating_sub(n)).collect::<String>();
    let last = f.chars().last();
    let mut out = HashSet::new();
    if f.ends_with("ър") {
        // Димитър -> Димитров, Петър -> Петров
        out.extend([format!("{}ров", drop(2)), format!("{}рев", drop(2))]);
    } else if f.ends_with('й') {
        out.insert(format!("{}ев", drop(1))); // Николай -> Николаев
    } else if f.ends_with('а') || f.ends_with('о') {
        out.extend([format!("{}ов", drop(1)), format!("{}ев", drop(1))]); // Никола -> Николов, Христо -> Христов
    } else if f.ends_with('я') {
        out.insert(format!("{}ев", drop(1))); // Илия -> Илиев
    } else if f.ends_with('и') || f.ends_with('е') {
        out.extend([format!("{f}ев"), format!("{f}ов")]); // Георги -> Георгиев
    } else if last.is_some_and(|c| !VOWELS.contains(c)) {
        out.extend([format!("{f}ов"), format!("{f}ев")]); // Йордан -> Йорданов
    }
    out
}

fn split(name: &str) -> Option<Vec<String>> {
    let parts: Vec<String> = norm(name).split_whitespace().map(String::from).collect();
    (parts.len() == 3 && parts.iter().all(|p| p.chars().any(|c| ('а'..='я').contains(&c)))).then_some(parts)
}

/// „parent“ (родител или дете), „sibling“ или None.
fn relation(a: &[String], b: &[String]) -> Option<&'static str> {
    let (fa, pa, sa) = (&a[0], &a[1], &a[2]);
    let (fb, pb, sb) = (&b[0], &b[1], &b[2]);
    if surname_key(sa) != surname_key(sb) {
        return None;
    }
    if patronymics(fa).contains(patronymic_key(pb)) || patronymics(fb).contains(patronymic_key(pa)) {
        return Some("parent");
    }
    if patronymic_key(pa) == patronymic_key(pb) && fa != fb {
        return Some("sibling");
    }
    None
}

/// Множества от лица, свързани с една фирма или с фирми на един адрес (без адреси за масова регистрация).
fn groups(conn: &Connection) -> Result<Vec<BTreeSet<String>>> {
    let mut order: Vec<String> = vec![];
    let mut by_company: HashMap<String, BTreeSet<String>> = HashMap::new();
    for r in rows(conn, "SELECT src, dst FROM links WHERE src LIKE 'p:%' AND dst LIKE 'c:%' AND role NOT LIKE '≈%' AND role != 'изпълнител по поръчка'", [])? {
        let dst = s(&r, "dst").to_string();
        by_company
            .entry(dst.clone())
            .or_insert_with(|| {
                order.push(dst);
                BTreeSet::new()
            })
            .insert(s(&r, "src").to_string());
    }
    let mut out: Vec<BTreeSet<String>> = order.iter().map(|c| by_company[c].clone()).filter(|p| p.len() > 1 && p.len() <= MAX_GROUP).collect();
    let mut addr_order: Vec<String> = vec![];
    let mut by_addr: HashMap<String, Vec<String>> = HashMap::new();
    for r in rows(conn, "SELECT id, address_key FROM entities WHERE kind='company' AND address_key IS NOT NULL", [])? {
        let k = s(&r, "address_key").to_string();
        by_addr
            .entry(k.clone())
            .or_insert_with(|| {
                addr_order.push(k);
                vec![]
            })
            .push(s(&r, "id").to_string());
    }
    for k in addr_order {
        let companies = &by_addr[&k];
        if companies.len() > 1 && companies.len() <= 10 {
            let people: BTreeSet<String> = companies.iter().filter_map(|c| by_company.get(c)).flatten().cloned().collect();
            if people.len() > 1 && people.len() <= MAX_GROUP {
                out.push(people);
            }
        }
    }
    Ok(out)
}

pub fn run(conn: &Connection) -> Result<usize> {
    conn.execute("DELETE FROM links WHERE source=?", [SOURCE])?;
    let names: HashMap<String, String> =
        rows(conn, "SELECT id, name FROM entities WHERE id LIKE 'p:%'", [])?.iter().map(|r| (s(r, "id").to_string(), s(r, "name").to_string())).collect();
    let (mut seen, mut n): (HashSet<(String, String)>, usize) = (HashSet::new(), 0);
    for people in groups(conn)? {
        // BTreeSet: по ред на id, затова a < b – една връзка на двойка
        let parsed: Vec<(&String, Vec<String>)> = people.iter().filter_map(|p| split(names.get(p).map_or("", String::as_str)).map(|s| (p, s))).collect();
        for i in 0..parsed.len() {
            for j in i + 1..parsed.len() {
                let ((a, sa), (b, sb)) = (&parsed[i], &parsed[j]);
                if seen.contains(&((*a).clone(), (*b).clone())) || sa == sb {
                    continue;
                }
                seen.insert(((*a).clone(), (*b).clone()));
                let Some(rel) = relation(sa, sb) else { continue };
                let (role, conf) = if rel == "parent" { (PARENT_ROLE, 60) } else { (SIBLING_ROLE, 45) };
                n += conn.execute(
                    "INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note, confidence) VALUES(?, ?, ?, '', NULL, ?, NULL, ?, ?)",
                    params![a, b, role, SOURCE, "по фамилия и бащино име; свързани с обща фирма или адрес", conf],
                )?;
            }
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_and_sibling_by_names() {
        let a = split("ЙОРДАН ДИМИТРОВ УЗУНОВ").unwrap();
        let b = split("ДИМИТЪР ЙОРДАНОВ УЗУНОВ").unwrap();
        assert_eq!(relation(&a, &b), Some("parent"));
        let c = split("Мария Йорданова Узунова").unwrap();
        let d = split("Петър Йорданов Узунов").unwrap();
        assert_eq!(relation(&c, &d), Some("sibling"));
        assert_eq!(relation(&a, &split("Иван Петров Иванов").unwrap()), None);
        assert!(split("Иван Петров").is_none());
    }
}

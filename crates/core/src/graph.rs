//! Обхождане на графа (bgosint/graph.py): околност, филтър по дата и вид връзка, история по години.
use std::collections::{BTreeSet, HashMap};

use indexmap::IndexMap;

use anyhow::Result;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Value};

use crate::labels::{level_name, link_cert, CONTRACT_ROLE, OWNER_ROLES};
use crate::util::{f, is_null, s};
use crate::{rows, Row};

const CHUNK: usize = 400;
/// след първата стъпка не разгръщаме обекти с повече връзки (възложители, банки, агенти)
const HUB: usize = 40;
pub const DEFAULT_GROUPS: &[&str] = &["mgmt", "own", "contract", "donation", "match", "family"];
pub const GROUPS: &[&str] = &["mgmt", "own", "contract", "donation", "match", "family", "debt"];

pub fn group(role: &str) -> &'static str {
    if role.starts_with("≈ възможен родител") || role.starts_with("≈ възможен брат") {
        "family"
    } else if role.starts_with('≈') {
        "match"
    } else if role == "дарител" {
        "donation"
    } else if role == CONTRACT_ROLE {
        "contract"
    } else if OWNER_ROLES.contains(&role) || ["офшор", "акционер", "бенефициент", "дял"].iter().any(|w| role.contains(w)) {
        "own"
    } else if ["запор", "залог", "длъжник", "кредитор"].iter().any(|w| role.contains(w)) {
        "debt"
    } else {
        "mgmt"
    }
}

type Key = (String, String, String, String);

fn key(r: &Row) -> Key {
    (s(r, "src").into(), s(r, "dst").into(), s(r, "role").into(), s(r, "since").into())
}

/// Редове без повторения по ключ: позицията е от първия, стойността от последния (като dict в Python).
#[derive(Default)]
struct Ordered {
    pos: HashMap<Key, usize>,
    rows: Vec<Row>,
}

impl Ordered {
    fn insert(&mut self, r: Row) {
        match self.pos.get(&key(&r)) {
            Some(&i) => self.rows[i] = r,
            None => {
                self.pos.insert(key(&r), self.rows.len());
                self.rows.push(r);
            }
        }
    }
}

pub fn links_of(conn: &Connection, ids: &[String], date: Option<&str>, groups: &[&str]) -> Result<Vec<Row>> {
    let mut out = Ordered::default();
    for chunk in ids.chunks(CHUNK) {
        let qm = vec!["?"; chunk.len()].join(",");
        let mut sql = format!("SELECT * FROM links WHERE (src IN ({qm}) OR dst IN ({qm}))");
        let mut args: Vec<&str> = chunk.iter().chain(chunk).map(String::as_str).collect();
        if let Some(d) = date {
            sql += " AND since <= ? AND (until IS NULL OR until > ?)";
            args.extend([d, d]);
        }
        for r in rows(conn, &sql, params_from_iter(args))? {
            if groups.contains(&group(s(&r, "role"))) {
                out.insert(r);
            }
        }
    }
    Ok(out.rows)
}

/// Обектите с риск (сбор от флаговете) и етикетите им.
pub fn entities(conn: &Connection, ids: &[String]) -> Result<IndexMap<String, Row>> {
    let mut out = IndexMap::new();
    for chunk in ids.chunks(CHUNK) {
        let qm = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT e.*, (SELECT coalesce(sum(weight), 0) FROM flags f WHERE f.entity_id = e.id) score,
               (SELECT group_concat(DISTINCT tag) FROM tags t WHERE t.entity_id = e.id) tags
             FROM entities e WHERE id IN ({qm})"
        );
        for r in rows(conn, &sql, params_from_iter(chunk))? {
            out.insert(s(&r, "id").to_string(), r);
        }
    }
    Ok(out)
}

pub struct Subgraph {
    pub entities: IndexMap<String, Row>,
    pub edges: Vec<Row>,
    pub truncated: bool,
}

pub fn subgraph(conn: &Connection, centers: &[String], depth: usize, date: Option<&str>, groups: &[&str], limit: usize) -> Result<Subgraph> {
    let mut nodes: BTreeSet<String> = centers.iter().cloned().collect();
    let mut frontier: Vec<String> = nodes.iter().cloned().collect();
    let (mut edges, mut truncated) = (Ordered::default(), false);
    for step in 0..depth {
        let mut new = BTreeSet::new();
        let mut found = links_of(conn, &frontier, date, groups)?;
        if step > 0 {
            let mut deg: HashMap<&str, usize> = HashMap::new();
            for r in &found {
                *deg.entry(s(r, "src")).or_default() += 1;
                *deg.entry(s(r, "dst")).or_default() += 1;
            }
            let hubs: BTreeSet<String> =
                frontier.iter().filter(|n| deg.get(n.as_str()).copied().unwrap_or(0) > HUB).cloned().collect();
            let before = found.len();
            found.retain(|r| {
                let (a, b) = (s(r, "src"), s(r, "dst"));
                !(hubs.contains(a) || hubs.contains(b)) || (nodes.contains(a) && nodes.contains(b))
            });
            truncated |= found.len() < before;
        }
        for r in found {
            let (a, b) = (s(&r, "src").to_string(), s(&r, "dst").to_string());
            if nodes.len() + new.len() >= limit && !(nodes.contains(&a) && nodes.contains(&b)) {
                truncated = true;
                continue;
            }
            edges.insert(r);
            for n in [a, b] {
                if !nodes.contains(&n) {
                    new.insert(n);
                }
            }
        }
        nodes.extend(new.iter().cloned());
        frontier = new.into_iter().collect();
        if frontier.is_empty() || truncated {
            break;
        }
    }
    let ids: Vec<String> = nodes.into_iter().collect();
    Ok(Subgraph { entities: entities(conn, &ids)?, edges: edges.rows, truncated })
}

/// Най-кратък път между a и b (или между две множества, напр. членовете на два обръча): (възли, връзки) или None.
/// Двупосочно търсене в ширина, разширява се по-малкият фронт.
pub fn shortest_path(
    conn: &Connection,
    a: &[String],
    b: &[String],
    date: Option<&str>,
    groups: &[&str],
    max_depth: usize,
) -> Result<Option<(Vec<String>, Vec<Row>)>> {
    const MAX_NODES: usize = 200_000;
    if let Some(x) = a.iter().find(|x| b.contains(x)) {
        return Ok(Some((vec![x.clone()], vec![])));
    }
    // родител: възел -> (предишен възел, връзка); None за началните
    let mut par: [HashMap<String, Option<(String, Row)>>; 2] =
        [a.iter().map(|x| (x.clone(), None)).collect(), b.iter().map(|x| (x.clone(), None)).collect()];
    let mut front = [a.to_vec(), b.to_vec()];
    for _ in 0..max_depth {
        let side = if front[0].len() <= front[1].len() { 0 } else { 1 };
        let fset: BTreeSet<&String> = front[side].iter().collect();
        let mut next = vec![];
        for r in links_of(conn, &front[side], date, groups)? {
            for (x, y) in [(s(&r, "src"), s(&r, "dst")), (s(&r, "dst"), s(&r, "src"))] {
                if fset.contains(&x.to_string()) && !par[side].contains_key(y) {
                    par[side].insert(y.to_string(), Some((x.to_string(), r.clone())));
                    next.push(y.to_string());
                    if par[1 - side].contains_key(y) {
                        return Ok(Some(join(&par, y)));
                    }
                }
            }
        }
        front[side] = next;
        if front[side].is_empty() || par[0].len() + par[1].len() > MAX_NODES {
            break;
        }
    }
    Ok(None)
}

fn join(par: &[HashMap<String, Option<(String, Row)>>; 2], meet: &str) -> (Vec<String>, Vec<Row>) {
    let walk = |p: &HashMap<String, Option<(String, Row)>>| {
        let (mut nodes, mut links, mut n) = (vec![], vec![], meet.to_string());
        while let Some(Some((prev, link))) = p.get(&n) {
            nodes.push(prev.clone());
            links.push(link.clone());
            n = prev.clone();
        }
        (nodes, links)
    };
    let (mut left, mut llinks) = walk(&par[0]);
    left.reverse();
    left.push(meet.to_string());
    llinks.reverse();
    let (right, rlinks) = walk(&par[1]);
    left.extend(right);
    llinks.extend(rlinks);
    (left, llinks)
}

/// Най-кратките пътища между всички двойки (за казуси, до 12 обекта): възли, връзки, несвързани двойки.
/// Обектите, връзките между тях и двойките без път.
pub type Connected = (IndexMap<String, Row>, Vec<Row>, Vec<(String, String)>);

pub fn connect_all(conn: &Connection, ids: &[String], date: Option<&str>) -> Result<Connected> {
    let mut nodes: BTreeSet<String> = ids.iter().cloned().collect();
    let (mut links, mut missing) = (Ordered::default(), vec![]);
    let ids = &ids[..ids.len().min(12)];
    for (i, a) in ids.iter().enumerate() {
        for b in &ids[i + 1..] {
            match shortest_path(conn, std::slice::from_ref(a), std::slice::from_ref(b), date, DEFAULT_GROUPS, 6)? {
                Some((ns, ls)) => {
                    nodes.extend(ns);
                    ls.into_iter().for_each(|r| links.insert(r));
                }
                None => missing.push((a.clone(), b.clone())),
            }
        }
    }
    let nodes: Vec<String> = nodes.into_iter().collect();
    Ok((entities(conn, &nodes)?, links.rows, missing))
}

/// Елементи за Cytoscape.
pub fn to_cy(ents: &IndexMap<String, Row>, edges: &[Row], highlight: &[&str]) -> Vec<Value> {
    let mut out: Vec<Value> = ents
        .iter()
        .map(|(i, e)| {
            json!({"data": {"id": i, "label": e["name"], "kind": e["kind"], "score": e.get("score").filter(|v| !v.is_null()).cloned().unwrap_or(json!(0)),
                            "tags": s(e, "tags"), "hl": highlight.contains(&i.as_str())}})
        })
        .collect();
    for r in edges.iter().filter(|r| ents.contains_key(s(r, "src")) && ents.contains_key(s(r, "dst"))) {
        let role = s(r, "role");
        let conf = f(r, "confidence");
        let label = if conf != 0.0 && role.starts_with('≈') { format!("{role} ({})", level_name(conf)) } else { role.to_string() };
        let (cert, _, basis) = link_cert(role, r.get("confidence").and_then(Value::as_f64), s(r, "note"));
        out.push(json!({"data": {
            "id": format!("{}|{}|{}|{}", s(r, "src"), s(r, "dst"), role, s(r, "since")),
            "source": r["src"], "target": r["dst"], "label": label, "group": group(role),
            "since": r["since"], "until": r["until"], "doc": r["source"], "note": r["note"], "confidence": r["confidence"],
            "cert": cert, "basis": basis}}));
    }
    out
}

const TIMELINE_YEARS: i32 = 12;
/// shortcut: над толкова лица надписите се застъпват; при нужда – отделен изглед с филтър
const TIMELINE_NODES: usize = 40;

/// Собственици и управа по ТР в края на всяка година: ({година: [{id, name, group}]}, промени между годините).
pub fn timeline(conn: &Connection, cid: &str, today: &str) -> Result<(Value, Value)> {
    let found: Vec<Row> = rows(
        conn,
        "SELECT l.src, e.name, l.role, l.since, l.until FROM links l JOIN entities e ON e.id = l.src WHERE l.dst = ?",
        [cid],
    )?
    .into_iter()
    .filter(|r| matches!(group(s(r, "role")), "own" | "mgmt"))
    .collect();
    if found.is_empty() {
        return Ok((json!({}), json!([])));
    }
    let this_year: i32 = today[..4].parse()?;
    let first = found.iter().filter_map(|r| s(r, "since").get(..4)?.parse::<i32>().ok()).min().unwrap_or(this_year);
    let years: Vec<String> = (first.max(this_year - TIMELINE_YEARS + 1)..=this_year).map(|y| y.to_string()).collect();
    // година -> лица по реда на първата поява: (id, име, група)
    let mut by_year: Vec<Vec<(String, String, &str)>> = vec![];
    for y in &years {
        let end = format!("{y}-12-31");
        let d = end.as_str().min(today);
        let mut people: Vec<(String, String, &str)> = vec![];
        for r in &found {
            if s(r, "since") <= d && (is_null(r, "until") || s(r, "until") > d) {
                let i = match people.iter().position(|p| p.0 == s(r, "src")) {
                    Some(i) => i,
                    None => {
                        people.push((s(r, "src").into(), s(r, "name").into(), "mgmt"));
                        people.len() - 1
                    }
                };
                if group(s(r, "role")) == "own" {
                    people[i].2 = "own";
                }
            }
        }
        by_year.push(people);
    }
    // при много лица: първо сегашните, после най-скорошните
    let last: BTreeSet<&str> = by_year.last().map(|ps| ps.iter().map(|p| p.0.as_str()).collect()).unwrap_or_default();
    let mut seen: Vec<(&str, (bool, &str))> = vec![];
    for (y, ps) in years.iter().zip(&by_year) {
        for p in ps {
            let v = (last.contains(p.0.as_str()), y.as_str());
            match seen.iter_mut().find(|s| s.0 == p.0) {
                Some(s) => s.1 = v,
                None => seen.push((&p.0, v)),
            }
        }
    }
    seen.sort_by(|a, b| b.1.cmp(&a.1)); // стабилно, като sorted(reverse=True)
    let keep: BTreeSet<String> = seen.iter().take(TIMELINE_NODES).map(|s| s.0.to_string()).collect();
    let by_year: Vec<Vec<_>> = by_year.into_iter().map(|ps| ps.into_iter().filter(|p| keep.contains(&p.0)).collect()).collect();
    let mut out = serde_json::Map::new();
    for (y, ps) in years.iter().zip(&by_year) {
        out.insert(y.clone(), ps.iter().map(|p| json!({"id": p.0, "name": p.1, "group": p.2})).collect());
    }
    let mut changes = vec![];
    for i in 1..years.len() {
        let (before, after) = (&by_year[i - 1], &by_year[i]);
        for p in after.iter().filter(|p| !before.iter().any(|b| b.0 == p.0)) {
            changes.push(json!({"year": years[i], "kind": "влиза", "holder_id": p.0, "holder": p.1, "owners": []}));
        }
        for p in before.iter().filter(|p| !after.iter().any(|a| a.0 == p.0)) {
            changes.push(json!({"year": years[i], "kind": "излиза", "holder_id": p.0, "holder": p.1, "owners": []}));
        }
    }
    Ok((Value::Object(out), Value::Array(changes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_and_neighbourhood() {
        assert_eq!(group("≈ възможен брат/сестра"), "family");
        assert_eq!(group(crate::labels::MATCH_ROLE), "match");
        assert_eq!(group("съдружник"), "own");
        assert_eq!(group("запор"), "debt");
        assert_eq!(group("управител"), "mgmt");

        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name) VALUES('c:1', 'company', 'Ф'), ('p:1', 'person', 'А'), ('p:2', 'person', 'Б');
             INSERT INTO links(src, dst, role, since, until, source) VALUES
               ('p:1', 'c:1', 'управител', '2020-01-01', '2023-05-01', 'ТР'),
               ('p:2', 'c:1', 'съдружник', '2023-05-01', NULL, 'ТР');",
        )
        .unwrap();
        let g = subgraph(&c, &["c:1".into()], 1, None, DEFAULT_GROUPS, 350).unwrap();
        assert_eq!(g.entities.len(), 3);
        assert_eq!(g.edges.len(), 2);
        let g = subgraph(&c, &["c:1".into()], 1, Some("2024-01-01"), DEFAULT_GROUPS, 350).unwrap();
        assert_eq!(g.edges.len(), 1); // управителят е заличен преди датата

        let (years, changes) = timeline(&c, "c:1", "2024-06-01").unwrap();
        assert_eq!(years.as_object().unwrap().keys().next().unwrap(), "2020");
        assert_eq!(years["2024"], json!([{"id": "p:2", "name": "Б", "group": "own"}]));
        assert_eq!(changes[0]["kind"], "влиза");
        assert_eq!(changes[0]["year"], "2023");
    }
}

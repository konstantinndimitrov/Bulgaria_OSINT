//! Сигнали в обществените поръчки (bgosint/procurement.py): картел, фиктивни участници, концентрация,
//! поръчки след дарение. Участниците идват от TED; стойностите са обявените.
use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

use crate::analysis::add;
use crate::leads::{PARENT_ROLE, SIBLING_ROLE};
use crate::util::{commas, f, py, s};
use crate::rows;

const MIN_BUYER_CONTRACTS: i64 = 5;
const MIN_BUYER_VALUE: f64 = 100_000.0;
const CONCENTRATION: f64 = 0.5;
const COVER_MIN_BIDS: i64 = 4;
const COVER_SHARE: f64 = 0.75;

/// Защо две фирми не са независими: един обръч, общо лице, роднини, общ адрес.
struct Relations<'a> {
    conn: &'a Connection,
    ring: HashMap<String, i64>,
    people: HashMap<String, HashSet<String>>,
    addr: HashMap<String, String>,
    family: HashSet<(String, String)>,
    names: std::cell::RefCell<HashMap<String, String>>,
}

impl<'a> Relations<'a> {
    fn new(conn: &'a Connection) -> Result<Self> {
        let mut ring = HashMap::new();
        for r in rows(conn, "SELECT entity_id, ring_id FROM rings", [])? {
            ring.insert(s(&r, "entity_id").to_string(), f(&r, "ring_id") as i64);
        }
        let mut people: HashMap<String, HashSet<String>> = HashMap::new();
        for r in rows(
            conn,
            "SELECT src, dst FROM links WHERE src LIKE 'p:%' AND dst LIKE 'c:%' AND role NOT LIKE '≈%' AND role != 'изпълнител по поръчка'",
            [],
        )? {
            people.entry(s(&r, "dst").into()).or_default().insert(s(&r, "src").into());
        }
        let addr = rows(conn, "SELECT id, address_key FROM entities WHERE kind='company' AND address_key IS NOT NULL", [])?
            .iter()
            .map(|r| (s(r, "id").to_string(), s(r, "address_key").to_string()))
            .collect();
        let mut family = HashSet::new();
        for r in rows(conn, "SELECT src, dst FROM links WHERE role IN (?, ?)", [PARENT_ROLE, SIBLING_ROLE])? {
            let (a, b) = (s(&r, "src").to_string(), s(&r, "dst").to_string());
            family.insert(if a <= b { (a, b) } else { (b, a) });
        }
        Ok(Relations { conn, ring, people, addr, family, names: Default::default() })
    }

    fn name(&self, eid: &str) -> Result<String> {
        if let Some(n) = self.names.borrow().get(eid) {
            return Ok(n.clone());
        }
        let n: Option<Option<String>> = self.conn.query_row("SELECT name FROM entities WHERE id=?", [eid], |r| r.get(0)).optional()?;
        let n = match n {
            Some(n) => n.unwrap_or_else(|| "None".into()),
            None => eid.to_string(),
        };
        self.names.borrow_mut().insert(eid.to_string(), n.clone());
        Ok(n)
    }

    fn why(&self, a: &str, b: &str) -> Result<String> {
        let mut reasons = vec![];
        if let (Some(ra), Some(rb)) = (self.ring.get(a), self.ring.get(b)) {
            if *ra != 0 && ra == rb {
                reasons.push(format!("един обръч #{ra}"));
            }
        }
        let empty = HashSet::new();
        let (pa, pb) = (self.people.get(a).unwrap_or(&empty), self.people.get(b).unwrap_or(&empty));
        let shared: Vec<&String> = pa.intersection(pb).collect();
        if !shared.is_empty() {
            let mut names = shared.iter().map(|p| self.name(p)).collect::<Result<Vec<_>>>()?;
            names.sort();
            names.truncate(3);
            reasons.push(format!("общо лице: {}", names.join(", ")));
        } else if pa.iter().any(|x| pb.iter().any(|y| self.family.contains(&if x <= y { (x.clone(), y.clone()) } else { (y.clone(), x.clone()) }))) {
            reasons.push("собственици/управители са възможни роднини".into());
        }
        if let (Some(x), Some(y)) = (self.addr.get(a), self.addr.get(b)) {
            if !x.is_empty() && x == y {
                reasons.push("общ адрес на управление".into());
            }
        }
        Ok(reasons.join("; "))
    }
}

/// Съперничество има само в процедура с един победител: при обособени позиции всеки участник печели своя част
/// (1524 от 1797 общи процедури в TED), затова тези не се броят за картел, редуване и фиктивни участници.
pub fn run(conn: &Connection) -> Result<()> {
    let rel = Relations::new(conn)?;
    // 1) свързани фирми, които участват една срещу друга в една процедура
    for p in rows(
        conn,
        "SELECT a.bidder_id a, b.bidder_id b, count(*) n, sum(a.won) wa, sum(b.won) wb
         FROM tenders a JOIN tenders b ON a.notice = b.notice AND a.bidder_id < b.bidder_id
         WHERE a.notice IN (SELECT notice FROM tenders GROUP BY notice HAVING sum(won) = 1) GROUP BY a.bidder_id, b.bidder_id",
        [],
    )? {
        let (a, b, n) = (s(&p, "a"), s(&p, "b"), f(&p, "n") as i64);
        let why = rel.why(a, b)?;
        if !why.is_empty() {
            for (x, y) in [(a, b), (b, a)] {
                add(conn, x, "collusion", &format!("участва срещу {} в {n} процедури, а са свързани ({why})", rel.name(y)?), 4)?;
            }
        } else if n >= 3 && f(&p, "wa") != 0.0 && f(&p, "wb") != 0.0 {
            for (x, y) in [(a, b), (b, a)] {
                let won = if x == a { py(p.get("wa")) } else { py(p.get("wb")) };
                add(conn, x, "bid_rotation", &format!("редува победите с {}: {n} общи процедури, {won} спечелени", rel.name(y)?), 2)?;
            }
        }
    }
    // 2) фиктивен участник: много участия, нито една победа, почти винаги губи от един и същ
    for r in rows(conn, &format!("SELECT bidder_id, count(*) n FROM tenders WHERE notice IN (SELECT notice FROM tenders GROUP BY notice HAVING sum(won) = 1) GROUP BY bidder_id HAVING n >= {COVER_MIN_BIDS} AND sum(won) = 0"), [])? {
        let bidder = s(&r, "bidder_id");
        let top = rows(
            conn,
            "SELECT w.bidder_id, count(*) k FROM tenders t JOIN tenders w ON w.notice = t.notice AND w.won = 1
             WHERE t.bidder_id = ? AND t.notice IN (SELECT notice FROM tenders GROUP BY notice HAVING sum(won) = 1) GROUP BY w.bidder_id ORDER BY k DESC LIMIT 1",
            [bidder],
        )?;
        if let Some(t) = top.first().filter(|t| f(t, "k") / f(&r, "n") >= COVER_SHARE) {
            let k = py(t.get("k"));
            add(conn, bidder, "cover_bidder", &format!("{} участия без победа; в {k} печели {}", py(r.get("n")), rel.name(s(t, "bidder_id"))?), 2)?;
            add(conn, s(t, "bidder_id"), "cover_bidder", &format!("постоянен губещ съперник: {} ({k} процедури)", rel.name(bidder)?), 2)?;
        }
    }
    // 3) концентрация при възложител и повтарящи се двойки с една оферта
    let totals: HashMap<String, (i64, f64)> =
        rows(conn, "SELECT buyer_id, count(*) n, sum(value) v FROM public_contracts WHERE buyer_id IS NOT NULL GROUP BY buyer_id", [])?
            .iter()
            .map(|r| (s(r, "buyer_id").to_string(), (f(r, "n") as i64, f(r, "v"))))
            .collect();
    for r in rows(
        conn,
        "SELECT buyer_id, buyer_name, winner_id, count(*) n, sum(value) v, coalesce(sum(bids = 1), 0) single
         FROM public_contracts WHERE buyer_id IS NOT NULL GROUP BY buyer_id, winner_id",
        [],
    )? {
        let (n_all, v_all) = totals.get(s(&r, "buyer_id")).copied().unwrap_or((0, 0.0));
        let v = f(&r, "v");
        if n_all >= MIN_BUYER_CONTRACTS && v_all >= MIN_BUYER_VALUE && v / v_all >= CONCENTRATION {
            add(
                conn,
                s(&r, "winner_id"),
                "concentration",
                &format!("{:.0}% от поръчките на {} ({} € от {} €)", 100.0 * v / v_all, py(r.get("buyer_name")), commas(v), commas(v_all)),
                2,
            )?;
        }
        if f(&r, "single") >= 3.0 {
            add(conn, s(&r, "winner_id"), "single_bid_pair", &format!("{} поръчки с една оферта от {}", py(r.get("single")), py(r.get("buyer_name"))), 3)?;
        }
    }
    // 4) поръчка до година след дарение (от фирмата или от неин собственик/управител, ≈ по име)
    for r in rows(
        conn,
        "WITH donor_firm AS (
           SELECT m.dst cid, d.date, d.party, d.donor_name FROM donations d
             JOIN links m ON m.src = d.donor_id AND m.role LIKE '≈%' AND m.dst LIKE 'c:%'
           UNION
           SELECT l.dst, d.date, d.party, d.donor_name FROM donations d
             JOIN links m ON m.src = d.donor_id AND m.role LIKE '≈%'
             JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%' AND l.role != 'изпълнител по поръчка')
         SELECT f.cid, f.party, f.donor_name, f.date, min(c.date) cdate, count(*) n, sum(c.value) v
         FROM donor_firm f JOIN public_contracts c ON c.winner_id = f.cid AND c.date BETWEEN f.date AND date(f.date, '+365 days')
         GROUP BY f.cid, f.party",
        [],
    )? {
        add(
            conn,
            s(&r, "cid"),
            "donation_then_contract",
            &format!(
                "{} дарява на {} ({}); след това {} поръчки за {} € (кой контролира възложителя не се проверява автоматично)",
                py(r.get("donor_name")),
                py(r.get("party")),
                py(r.get("date")),
                py(r.get("n")),
                commas(f(&r, "v"))
            ),
            2,
        )?;
    }
    Ok(())
}

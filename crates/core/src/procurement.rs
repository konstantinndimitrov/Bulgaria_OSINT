//! Сигнали в обществените поръчки (bgosint/procurement.py): картел, фиктивни участници, концентрация,
//! поръчки след дарение. Участниците идват от TED; стойностите са обявените.
use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

use crate::analysis::add;
use crate::labels::{MATCH_ROLE, STRONG};
use crate::leads::{PARENT_ROLE, SIBLING_ROLE};
use crate::util::{f, link, money, py, s};
use crate::rows;

const COVER_MIN_BIDS: i64 = 4;
const COVER_SHARE: f64 = 0.75;
/// Роля на лице `l.src` във фирмата `l.dst`, която се брои „към датата на договора“: собственик, управа, съвет
/// (без ≈ съвпадения, поръчки, дарения, декларации пред КПК и запори/залози).
pub const HELD_ROLE: &str = "l.src LIKE 'p:%' AND l.role NOT LIKE '≈%' AND l.role NOT IN ('изпълнител по поръчка', 'дарител')
  AND l.role NOT LIKE '%(КПК)' AND l.role NOT LIKE '%запор%' AND l.role NOT LIKE '%залог%' AND l.role NOT LIKE '%длъжник%' AND l.role NOT LIKE '%кредитор%'";
/// Длъжностите `p` на лицето от ТР `m.dst` (силно ≈ съвпадение с длъжностно лице); `join` е JOIN или CROSS JOIN
/// (CROSS JOIN: от длъжностите към връзките, когато се тръгва от всички длъжности).
pub fn posts(join: &str) -> String {
    format!("positions p {join} links m ON m.src = p.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}")
}
/// Длъжността `p` е действала на датата `d`; без известно начало не се брои. Място в съвет на държавно/общинско
/// предприятие не се брои: в КПК това обикновено е същата фирма, не друга публична длъжност.
pub fn post_on(d: &str) -> String {
    format!(
        "p.start != '' AND p.start <= {d} AND (p.end IS NULL OR p.end = '' OR p.end >= {d})
         AND p.post NOT LIKE '%предприятия' AND p.post NOT LIKE '%дъщерни дружества'"
    )
}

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

    fn link(&self, eid: &str) -> Result<String> {
        Ok(link(eid, &self.name(eid)?))
    }

    fn why(&self, a: &str, b: &str) -> Result<String> {
        let mut reasons = vec![];
        if let (Some(ra), Some(rb)) = (self.ring.get(a), self.ring.get(b)) {
            if *ra != 0 && ra == rb {
                reasons.push(link(&format!("ring:{ra}"), &format!("в един обръч #{ra}")));
            }
        }
        let empty = HashSet::new();
        let (pa, pb) = (self.people.get(a).unwrap_or(&empty), self.people.get(b).unwrap_or(&empty));
        let shared: Vec<&String> = pa.intersection(pb).collect();
        if !shared.is_empty() {
            let mut names = shared.iter().map(|p| self.link(p)).collect::<Result<Vec<_>>>()?;
            names.sort();
            names.truncate(3);
            reasons.push(format!("свързани са чрез общо лице {}", names.join(" и ")));
        } else if pa.iter().any(|x| pb.iter().any(|y| self.family.contains(&if x <= y { (x.clone(), y.clone()) } else { (y.clone(), x.clone()) }))) {
            reasons.push("собствениците или управителите им са възможни роднини".into());
        }
        if let (Some(x), Some(y)) = (self.addr.get(a), self.addr.get(b)) {
            if !x.is_empty() && x == y {
                reasons.push("имат общ адрес на управление".into());
            }
        }
        Ok(reasons.join(", "))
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
                add(conn, x, "collusion", &format!("участва срещу {} в {n} процедури, {why}", rel.link(y)?), 4)?;
            }
        } else if n >= 3 && f(&p, "wa") != 0.0 && f(&p, "wb") != 0.0 {
            for (x, y) in [(a, b), (b, a)] {
                let won = if x == a { py(p.get("wa")) } else { py(p.get("wb")) };
                add(conn, x, "bid_rotation", &format!("редува победите с {} в {n} общи процедури, от които печели {won}", rel.link(y)?), 2)?;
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
            add(conn, bidder, "cover_bidder", &format!("{} участия без победа, в {k} от тях печели {}", py(r.get("n")), rel.link(s(t, "bidder_id"))?), 2)?;
            add(conn, s(t, "bidder_id"), "cover_bidder", &format!("постоянен губещ съперник е {} ({k} процедури)", rel.link(bidder)?), 2)?;
        }
    }
    // 3) концентрация при възложител и повтарящи се двойки с една оферта – спрямо сектора и възложителя
    crate::baselines::buyer_pairs(conn)?;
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
                "{} дарява на {} ({}), след това {} поръчки за {} €, кой контролира възложителя не се проверява автоматично",
                py(r.get("donor_name")),
                py(r.get("party")),
                py(r.get("date")),
                py(r.get("n")),
                money(f(&r, "v"))
            ),
            2,
        )?;
    }
    // 5) анекси: крайната стойност на договора е с над 20% над първоначалната (ЦАИС ЕОП) – спрямо всички и възложителя
    crate::baselines::overrun(conn)?;
    // 6) към датата на договора собственик/управител е бил и длъжностно лице (и двата периода с известно начало);
    // CROSS JOIN: от длъжностите към връзките, иначе SQLite обхожда всички връзки; повторените вписвания на
    // същата роля (няколко `since`) броят договора веднъж
    for r in rows(
        conn,
        &format!(
            "WITH hit AS (SELECT l.dst cid, l.src pid, l.role, p.post, c.id k, c.date, c.value, min(l.since) since FROM {}
               CROSS JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%' AND {HELD_ROLE} AND l.since != ''
               CROSS JOIN public_contracts c ON c.winner_id = l.dst AND c.date != '' AND c.date >= l.since AND (l.until IS NULL OR c.date < l.until)
               WHERE {} GROUP BY l.dst, l.src, l.role, p.post, c.id)
             SELECT h.cid, h.pid, e.name, h.role, min(h.since) since, h.post, count(*) n, sum(h.value) v, min(h.date) d0, max(h.date) d1
             FROM hit h JOIN entities e ON e.id = h.pid GROUP BY h.cid, h.pid, h.role, h.post",
            posts("CROSS JOIN"),
            post_on("c.date")
        ),
        [],
    )? {
        add(
            conn,
            s(&r, "cid"),
            "official_owner_at_contract",
            &format!(
                "{} ({} от {}) е {} при {} поръчки за {} € между {} и {}",
                link(s(&r, "pid"), s(&r, "name")),
                s(&r, "role"),
                s(&r, "since"),
                s(&r, "post").replace(", ", " в ").replace(',', " "),
                py(r.get("n")),
                money(f(&r, "v")),
                s(&r, "d0"),
                s(&r, "d1")
            ),
            3,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_owner_only_when_dates_overlap() {
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name) VALUES('c:1','company','А'),('p:1','person','Иван Петров'),('p:2','person','Петър Иванов'),
               ('kpk:1','person','Иван Петров');
             INSERT INTO links(src, dst, role, since, until, source, confidence) VALUES
               ('p:1','c:1','управител','2020-01-01','2023-01-01','ТР',NULL),('p:2','c:1','съдружник','',NULL,'ТР',NULL),
               ('kpk:1','p:1','≈ възможно същото лице','',NULL,'анализ',95),('kpk:1','p:2','≈ възможно същото лице','',NULL,'анализ',95);
             INSERT INTO positions VALUES('kpk:1','кмет, Община Х','2021-01-01',NULL,'КПК');
             INSERT INTO contracts(id, winner_id, value, date) VALUES('a','c:1',1000,'2022-05-01'),('b','c:1',2000,'2019-01-01'),
               ('c','c:1',4000,'2024-01-01'),('d','c:1',8000,'2020-06-01'),('e','c:1',16000,'');",
        )
        .unwrap();
        crate::baselines::build(&c).unwrap();
        run(&c).unwrap();
        let got: Vec<String> = c.prepare("SELECT detail FROM flags WHERE code='official_owner_at_contract'").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(got, ["[[p:1|Иван Петров]] (управител от 2020-01-01) е кмет в Община Х при 1 поръчки за 1 000 € между 2022-05-01 и 2022-05-01"]);
    }
}

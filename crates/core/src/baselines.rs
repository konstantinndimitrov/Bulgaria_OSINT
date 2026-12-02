//! База за флаговете-проценти: същият дял за сектора (CPV раздел) и за възложителя. Флагът се вдига само ако обектът
//! е ясно над сектора, защото напр. една оферта е обичайна при лекарствата, а не при строителството.
//! CPV има само при поръчките от TED; без CPV базата е средното за всички поръчки.
use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::analysis::add;
use crate::labels::LABELS;
use crate::util::{f, link, money, py, s};
use crate::rows;

const MIN_N: f64 = 3.0; // поръчки на обекта, под които процентът не казва нищо
const MIN_BUYER_CONTRACTS: i64 = 5;
const MIN_BUYER_VALUE: f64 = 100_000.0;
const CONCENTRATION: f64 = 0.5;

/// Ясно над базата: поне 2 пъти или с 30 пункта (при висока база двойното е невъзможно).
pub fn clearly_above(rate: f64, base: f64) -> bool {
    rate >= (2.0 * base).min(base + 0.3)
}

/// „строителство (CPV 45)“; празен раздел: всички поръчки.
pub fn cpv_label(d: &str) -> String {
    match LABELS["CPV_DIVISIONS"].get(d).and_then(|v| v.as_str()) {
        Some(n) => format!("{} (CPV {d})", n.replace(", ", " / ")),
        None if d.is_empty() => "всички поръчки".into(),
        None => format!("CPV {d}"),
    }
}

fn pct(x: f64) -> String {
    format!("{:.0}%", 100.0 * x)
}

/// Базите се смятат наново при всяко пускане на флаговете (set-based, секунди).
pub fn build(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DELETE FROM flag_baselines; DELETE FROM flag_rates; DROP TABLE IF EXISTS temp.top_share; DROP TABLE IF EXISTS temp.buyer_cpv;
         INSERT INTO flag_baselines SELECT 'single_bid', 'all', '', avg(bids = 1), count(*) FROM public_contracts WHERE bids IS NOT NULL;
         INSERT INTO flag_baselines SELECT 'single_bid', 'cpv', substr(cpv, 1, 2), avg(bids = 1), count(*) FROM public_contracts
           WHERE bids IS NOT NULL AND cpv IS NOT NULL GROUP BY 3 HAVING count(*) >= 20;
         INSERT INTO flag_baselines SELECT 'single_bid', 'buyer', buyer_id, avg(bids = 1), count(*) FROM public_contracts
           WHERE bids IS NOT NULL AND buyer_id IS NOT NULL GROUP BY 3 HAVING count(*) >= 20;
         INSERT INTO flag_baselines SELECT 'contract_overrun', 'all', '', avg(final > 1.2 * original), count(*) FROM contract_annexes WHERE original > 0;
         INSERT INTO flag_baselines SELECT 'contract_overrun', 'buyer', buyer_id, avg(final > 1.2 * original), count(*) FROM contract_annexes
           WHERE original > 0 AND buyer_id IS NOT NULL GROUP BY 3 HAVING count(*) >= 20;
         -- концентрация: дял на най-големия изпълнител в парите на възложителя; секторът на възложителя е най-честият му CPV раздел
         CREATE TEMP TABLE top_share AS
           SELECT buyer_id, max(v) / sum(v) top FROM (SELECT buyer_id, sum(value) v, count(*) n FROM public_contracts
             WHERE buyer_id IS NOT NULL GROUP BY buyer_id, winner_id) GROUP BY buyer_id HAVING sum(n) >= 5 AND sum(v) >= 100000;
         CREATE TEMP TABLE buyer_cpv AS
           SELECT buyer_id, d FROM (SELECT buyer_id, substr(cpv, 1, 2) d, row_number() OVER (PARTITION BY buyer_id ORDER BY count(*) DESC, substr(cpv, 1, 2)) k
             FROM public_contracts WHERE cpv IS NOT NULL AND buyer_id IS NOT NULL GROUP BY buyer_id, d) WHERE k = 1;
         INSERT INTO flag_baselines SELECT 'concentration', 'all', '', avg(top), count(*) FROM top_share;
         INSERT INTO flag_baselines SELECT 'concentration', 'cpv', d, avg(top), count(*) FROM top_share JOIN buyer_cpv USING(buyer_id)
           GROUP BY d HAVING count(*) >= 20;",
    )?;
    Ok(())
}

fn bases(conn: &Connection) -> Result<HashMap<(String, String, String), f64>> {
    Ok(rows(conn, "SELECT * FROM flag_baselines", [])?
        .iter()
        .map(|r| ((s(r, "code").into(), s(r, "scope").into(), s(r, "key").into()), f(r, "rate")))
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn rate_row(conn: &Connection, eid: &str, code: &str, rate: f64, n: f64, sector: &str, sector_rate: f64, buyer: &str, buyer_rate: Option<f64>) -> Result<()> {
    conn.execute("INSERT OR IGNORE INTO flag_rates VALUES(?, ?, ?, ?, ?, ?, ?, ?)", params![eid, code, rate, n as i64, sector, sector_rate, buyer, buyer_rate])?;
    Ok(())
}

/// Секторът на поръчките с известен брой оферти: най-честият CPV раздел, ако е поне половината от тях.
fn sector(conn: &Connection, winner: &str, buyer: Option<&str>, n: f64) -> Result<String> {
    let top = rows(
        conn,
        "SELECT substr(cpv, 1, 2) d, count(*) k FROM public_contracts WHERE winner_id = ?1 AND (?2 IS NULL OR buyer_id = ?2)
           AND cpv IS NOT NULL AND bids IS NOT NULL GROUP BY d ORDER BY k DESC, d LIMIT 1",
        params![winner, buyer],
    )?;
    Ok(match top.first() {
        Some(t) if 2.0 * f(t, "k") >= n => cpv_label(s(t, "d")),
        Some(_) => "сравними поръчки".into(),
        None => cpv_label(""),
    })
}

/// Поръчки с една оферта: дялът на фирмата срещу очаквания за нейните поръчки (по CPV раздел и по възложител).
pub fn single_bid(conn: &Connection) -> Result<()> {
    for r in rows(
        conn,
        "SELECT c.winner_id id, count(*) n, sum(c.bids = 1) k, coalesce(sum(CASE WHEN c.bids = 1 THEN c.value END), 0) v,
           avg(coalesce(d.rate, a.rate)) sector, avg(coalesce(b.rate, a.rate)) buyer
         FROM public_contracts c LEFT JOIN (SELECT rate FROM flag_baselines WHERE code = 'single_bid' AND scope = 'all') a ON 1
         LEFT JOIN flag_baselines d ON d.code = 'single_bid' AND d.scope = 'cpv' AND d.key = substr(c.cpv, 1, 2)
         LEFT JOIN flag_baselines b ON b.code = 'single_bid' AND b.scope = 'buyer' AND b.key = c.buyer_id
         WHERE c.bids IS NOT NULL AND c.winner_id IS NOT NULL GROUP BY c.winner_id HAVING sum(c.bids = 1) >= 2 AND count(*) >= 3",
        [],
    )? {
        let (id, n, k) = (s(&r, "id"), f(&r, "n"), f(&r, "k"));
        let (rate, sec, buy) = (k / n, f(&r, "sector"), f(&r, "buyer"));
        if n < MIN_N || !clearly_above(rate, sec) {
            continue;
        }
        let label = sector(conn, id, None, n)?;
        let detail = format!(
            "{k} от {n} поръчки с една оферта ({}) на стойност {} € при средно {} за {label} и {} при възложителите ѝ",
            pct(rate),
            money(f(&r, "v")),
            pct(sec),
            pct(buy)
        );
        add(conn, id, "single_bid", &detail, 2 + clearly_above(rate, buy) as i64)?;
        rate_row(conn, id, "single_bid", rate, n, &label, sec, "нейните възложители", Some(buy))?;
    }
    Ok(())
}

/// Концентрация при възложител и повтарящи се двойки с една оферта (procurement.py, раздел 3) – спрямо базата.
pub fn buyer_pairs(conn: &Connection) -> Result<()> {
    let base = bases(conn)?;
    let get = |code: &str, scope: &str, key: &str| base.get(&(code.into(), scope.into(), key.into())).copied();
    let all = |code: &str| get(code, "all", "").unwrap_or(0.0);
    let buyer_cpv: HashMap<String, String> =
        rows(conn, "SELECT buyer_id, d FROM temp.buyer_cpv", [])?.iter().map(|r| (s(r, "buyer_id").into(), s(r, "d").into())).collect();
    let totals: HashMap<String, (i64, f64)> =
        rows(conn, "SELECT buyer_id, count(*) n, sum(value) v FROM public_contracts WHERE buyer_id IS NOT NULL GROUP BY buyer_id", [])?
            .iter()
            .map(|r| (s(r, "buyer_id").to_string(), (f(r, "n") as i64, f(r, "v"))))
            .collect();
    for r in rows(
        conn,
        "SELECT c.buyer_id, c.buyer_name, c.winner_id, count(*) n, sum(c.value) v, coalesce(sum(c.bids = 1), 0) single, count(c.bids) nb,
           avg(CASE WHEN c.bids IS NOT NULL THEN coalesce(d.rate, a.rate) END) sector
         FROM public_contracts c LEFT JOIN (SELECT rate FROM flag_baselines WHERE code = 'single_bid' AND scope = 'all') a ON 1
         LEFT JOIN flag_baselines d ON d.code = 'single_bid' AND d.scope = 'cpv' AND d.key = substr(c.cpv, 1, 2)
         WHERE c.buyer_id IS NOT NULL GROUP BY c.buyer_id, c.winner_id",
        [],
    )? {
        let (buyer, winner) = (s(&r, "buyer_id"), s(&r, "winner_id"));
        let blink = link(buyer, &py(r.get("buyer_name")));
        let (n_all, v_all) = totals.get(buyer).copied().unwrap_or((0, 0.0));
        let v = f(&r, "v");
        if n_all >= MIN_BUYER_CONTRACTS && v_all >= MIN_BUYER_VALUE && v / v_all >= CONCENTRATION {
            let d = buyer_cpv.get(buyer).map_or("", String::as_str);
            let (d, sec) = get("concentration", "cpv", d).map_or(("", all("concentration")), |b| (d, b));
            let share = v / v_all;
            if clearly_above(share, sec) {
                let label = cpv_label(d);
                add(
                    conn,
                    winner,
                    "concentration",
                    &format!("{} от поръчките на {blink} ({} € от {} €) при средно {} за най-големия изпълнител при {label}", pct(share), money(v), money(v_all), pct(sec)),
                    2,
                )?;
                rate_row(conn, winner, "concentration", share, n_all as f64, &label, sec, "", None)?;
            }
        }
        let (single, nb) = (f(&r, "single"), f(&r, "nb"));
        if single >= 3.0 {
            let (rate, sec) = (single / nb, f(&r, "sector"));
            let buy = get("single_bid", "buyer", buyer).unwrap_or(all("single_bid"));
            if clearly_above(rate, sec) {
                let label = sector(conn, winner, Some(buyer), nb)?;
                add(
                    conn,
                    winner,
                    "single_bid_pair",
                    &format!("{single} от {nb} поръчки с една оферта от {blink} ({}) при средно {} за {label} и {} при този възложител", pct(rate), pct(sec), pct(buy)),
                    2 + clearly_above(rate, buy) as i64,
                )?;
                rate_row(conn, winner, "single_bid_pair", rate, nb, &label, sec, &blink, Some(buy))?;
            }
        }
    }
    Ok(())
}

/// Анекси: договори с крайна стойност над 20% над първоначалната (ЦАИС ЕОП) – дял от договорите с анекси на фирмата.
pub fn overrun(conn: &Connection) -> Result<()> {
    for r in rows(
        conn,
        "SELECT c.winner_id, count(*) n, sum(c.final > 1.2 * c.original) k, sum(CASE WHEN c.final > 1.2 * c.original THEN c.final - c.original END) extra,
           max(c.final / c.original) top, max(a.rate) base, avg(coalesce(b.rate, a.rate)) buyer
         FROM contract_annexes c LEFT JOIN (SELECT rate FROM flag_baselines WHERE code = 'contract_overrun' AND scope = 'all') a ON 1
         LEFT JOIN flag_baselines b ON b.code = 'contract_overrun' AND b.scope = 'buyer' AND b.key = c.buyer_id
         WHERE c.winner_id IS NOT NULL AND c.original > 0 GROUP BY c.winner_id HAVING k >= 1",
        [],
    )? {
        let (id, n, k) = (s(&r, "winner_id"), f(&r, "n"), f(&r, "k"));
        let (rate, base, buy) = (k / n, f(&r, "base"), f(&r, "buyer"));
        if !clearly_above(rate, base) {
            continue;
        }
        let detail = format!(
            "{k} от {n} договора с анекси ({}) са над първоначалната стойност с повече от 20% при средно {} за всички договори с анекси и {} при възложителите ѝ, общо с {} € над първоначалната стойност, най-много с {:.0}%",
            pct(rate),
            pct(base),
            pct(buy),
            money(f(&r, "extra")),
            100.0 * (f(&r, "top") - 1.0)
        );
        add(conn, id, "contract_overrun", &detail, 2 + (n >= MIN_N && clearly_above(rate, buy)) as i64)?;
        rate_row(conn, id, "contract_overrun", rate, n, "договорите с анекси", base, "нейните възложители", Some(buy))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_and_labels() {
        assert!(clearly_above(0.72, 0.31)); // 72% срещу 31%: над 61%
        assert!(!clearly_above(0.5, 0.31));
        assert!(clearly_above(0.95, 0.6) && !clearly_above(0.85, 0.6)); // висока база: +30 пункта
        assert_eq!(cpv_label("45"), "строителство (CPV 45)");
        assert_eq!(cpv_label(""), "всички поръчки");
    }

    #[test]
    fn single_bid_against_sector() {
        let (_d, c) = crate::db::test_db();
        // CPV 33 (лекарства): една оферта е обичайна – 20 от 25; CPV 45: 5 от 25
        let mut sql = String::new();
        for i in 0..25 {
            let b = |single: bool| if single { 1 } else { 3 };
            sql += &format!("INSERT INTO contracts(id, buyer_id, buyer_name, winner_id, value, bids, cpv) VALUES('m{i}','c:9','Болница','c:{}',100,{},'33600000');", if i < 4 { 1 } else { 3 }, b(i < 20));
            sql += &format!("INSERT INTO contracts(id, buyer_id, buyer_name, winner_id, value, bids, cpv) VALUES('s{i}','c:8','Община','c:{}',100,{},'45000000');", if i < 4 { 2 } else { 3 }, b(i < 5 && i != 3));
        }
        c.execute_batch(&sql).unwrap();
        build(&c).unwrap();
        single_bid(&c).unwrap();
        let flagged: Vec<String> = c.prepare("SELECT entity_id || ' ' || detail FROM flags ORDER BY 1").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        // c:1: 4 от 4 в лекарствата (база 80%) – не; c:2: 3 от 4 в строителството (база 16%) – да
        assert_eq!(flagged.len(), 1, "{flagged:?}");
        assert!(flagged[0].starts_with("c:2 3 от 4 поръчки с една оферта (75%) на стойност 300 € при средно 16% за строителство (CPV 45)"), "{flagged:?}");
        let (rate, sector): (f64, String) = c.query_row("SELECT rate, sector FROM flag_rates WHERE entity_id='c:2'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((rate, sector.as_str()), (0.75, "строителство (CPV 45)"));
    }
}

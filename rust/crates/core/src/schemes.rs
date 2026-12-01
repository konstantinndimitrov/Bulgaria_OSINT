//! Схеми за червени флагове (bgosint/schemes.py). Засега само small_staff: преизчислява се веднага след
//! сваляне на годишен отчет; останалите се пренасят в стъпка 4 (анализът).
use anyhow::Result;
use rusqlite::{params, Connection};

use crate::rows;
use crate::util::{f, is_null, s};

const SMALL_STAFF_MAX: i64 = 2;
const SMALL_STAFF_MONEY: f64 = 100_000.0; // € поръчки в годината на отчета или в следващата

/// Фирма почти без персонал (по годишния отчет), която печели големи поръчки. add(обект, код, подробности, тегло).
pub fn small_staff(conn: &Connection, add: &mut dyn FnMut(&str, &str, &str, i64) -> Result<()>) -> Result<()> {
    for fin in rows(conn, "SELECT * FROM financials WHERE no_activity = 1 OR staff_costs = 0 OR employees <= ?", [SMALL_STAFF_MAX])? {
        let Ok(y) = s(&fin, "year").parse::<i64>() else { continue };
        let (n, v): (i64, Option<f64>) = conn.query_row(
            "SELECT count(*) n, sum(value) v FROM public_contracts WHERE winner_id = ? AND id NOT LIKE 'isun:%' AND date >= ? AND date < ?",
            params![s(&fin, "company_id"), y.to_string(), (y + 2).to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let v = v.unwrap_or(0.0);
        if n == 0 || v < SMALL_STAFF_MONEY {
            continue;
        }
        let employees = fin.get("employees").and_then(|e| e.as_i64());
        let why = if f(&fin, "no_activity") != 0.0 {
            "декларация, че фирмата не е извършвала дейност".to_string()
        } else if !is_null(&fin, "employees") && employees.is_some_and(|e| e <= SMALL_STAFF_MAX) {
            format!("{} служители", employees.unwrap_or(0))
        } else {
            "нула разходи за персонал".to_string()
        };
        add(
            s(&fin, "company_id"),
            "small_staff",
            &format!(
                "годишен отчет за {y}: {why} (извлечено автоматично, проверете документа); {n} поръчки за {} € през {y}–{}",
                crate::util::money(v),
                y + 1
            ),
            3,
        )?;
    }
    Ok(())
}

/// Преизчислява само флага small_staff (зависи само от отчетите).
pub fn refresh_small_staff(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM flags WHERE code = 'small_staff'", [])?;
    small_staff(conn, &mut |e, code, d, w| {
        conn.execute("INSERT INTO flags VALUES(?, ?, ?, ?)", params![e, code, d, w])?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_staff_flag() {
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO financials(company_id, year, staff_costs, employees, no_activity) VALUES('c:333333333', '2024', 0, NULL, 0);
             INSERT INTO contracts(id, winner_id, value, date) VALUES('fs1', 'c:333333333', 250000, '2025-03-01');",
        )
        .unwrap();
        refresh_small_staff(&c).unwrap();
        let d: String = c.query_row("SELECT detail FROM flags WHERE code='small_staff'", [], |r| r.get(0)).unwrap();
        assert_eq!(d, "годишен отчет за 2024: нула разходи за персонал (извлечено автоматично, проверете документа); 1 поръчки за 250 000 € през 2024–2025");
    }
}

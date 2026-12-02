//! Анекси към договорите от отворените данни на ЦАИС ЕОП (storage.eop.bg, CC BY 4.0; сваля ги `eop` в cais_annexes).
//! Тук всеки договор получава изпълнителя и възложителя по ЕИК (от cais_contracts), първата и последната стойност.
use anyhow::Result;
use rusqlite::Connection;

/// Попълва contract_annexes наново; връща броя договори с анекси.
pub fn run(conn: &Connection) -> Result<usize> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM contract_annexes", [])?;
    let n = tx.execute(
        "INSERT OR IGNORE INTO contract_annexes
         SELECT a.unp, a.contract_no,
                CASE WHEN length(k.supplier_eik) IN (9, 13) AND k.supplier_eik NOT GLOB '*[^0-9]*' THEN 'c:' || k.supplier_eik END,
                CASE WHEN length(k.buyer_eik) IN (9, 13) AND k.buyer_eik NOT GLOB '*[^0-9]*' THEN 'c:' || k.buyer_eik END,
                (SELECT before FROM cais_annexes x WHERE x.unp = a.unp AND x.contract_no = a.contract_no AND x.published = a.p0),
                (SELECT after FROM cais_annexes x WHERE x.unp = a.unp AND x.contract_no = a.contract_no AND x.published = a.p1),
                a.n, a.p1
         FROM (SELECT unp, contract_no, count(*) n, min(published) p0, max(published) p1 FROM cais_annexes
               WHERE contract_no != '' GROUP BY unp, contract_no) a
         JOIN (SELECT DISTINCT unp, contract_no, supplier_eik, buyer_eik FROM cais_contracts) k
           ON k.unp = a.unp AND k.contract_no = a.contract_no",
        [],
    )?;
    tx.commit()?;
    Ok(n)
}

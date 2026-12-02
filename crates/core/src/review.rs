//! Проверка на флаговете: извадка за ръчна проверка, решения „вярно / невярно / неясно“ и точност с Wilson интервал.
//! Теглата не се менят автоматично: точността се показва само като препоръка.
use std::collections::HashMap;

use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

use crate::util::{f, s};
use crate::rows;

/// Флаговете, с които започва проверката (`bgosint sample` без аргументи).
pub const FIRST: &[&str] =
    &["single_bid", "single_bid_pair", "concentration", "contract_overrun", "official_owner_at_contract", "pep_money", "phoenix", "owner_before_win"];
pub const RANDOM: usize = 20;
pub const TOP: usize = 5;
pub const SEED: u64 = 2026;
/// „нисък сигнал“: точност под 50% при поне толкова проверени (вярно + невярно)
pub const LOW_MIN: i64 = 15;

/// (код, правило, праг, тегло като текст, най-голямо тегло, сравнява се със сектора и възложителя).
/// Правилата са преразказ на кода в analysis.rs, baselines.rs, procurement.rs, schemes.rs, risk.rs; при промяна там – и тук.
pub const RULES: &[(&str, &str, &str, &str, i64, bool)] = &[
    ("single_bid", "Делът поръчки на фирмата, спечелени с една оферта, е ясно над средния за нейния сектор (CPV раздел).", "поне 3 поръчки с известен брой оферти, от тях поне 2 с една оферта; дял поне 2 пъти (или с 30 пункта) над сектора", "2; 3 ако е ясно над и при възложителите ѝ", 3, true),
    ("single_bid_pair", "Един възложител многократно дава поръчки с една оферта на една и съща фирма.", "поне 3 поръчки с една оферта от един възложител; дял ясно над сектора", "2; 3 ако е ясно над и при този възложител", 3, true),
    ("concentration", "Фирмата взима поне половината от стойността на поръчките на един възложител.", "възложител с поне 5 поръчки и 100 000 €; дял ≥ 50% и ясно над средния дял на най-големия изпълнител в сектора", "2", 2, true),
    ("contract_overrun", "Договори на фирмата, оскъпени с анекси с над 20% (ЦАИС ЕОП), по-често от обичайното.", "поне 1 договор с крайна стойност > 120% от първоначалната; дял ясно над средния за всички договори с анекси", "2; 3 при поне 3 договора и ясно над и при възложителите ѝ", 3, true),
    ("official_owner_at_contract", "Към датата на договора собственик или управител на фирмата заема и длъжност (ПЕП, КПК, депутат, местна власт).", "и двата периода с известно начало; договорът е между началото и края на ролята във фирмата и по време на длъжността; лицето е свързано с ≈ висока сигурност (≥ 90%)", "3", 3, false),
    ("pep_money", "Фирма с флаг „ПЕП“ е получила обществени поръчки или еврофондове.", "флаг „ПЕП“ (≈ висока сигурност или декларация пред КПК) и поне една поръчка или проект", "3", 3, false),
    ("phoenix", "Фирма, получила обществени пари, влиза в ликвидация, а същите хора поемат друга фирма.", "собственик или управител на ликвидираната фирма поема друга фирма от 90 дни преди до 365 дни след ликвидацията", "3", 3, false),
    ("owner_before_win", "Фирмата печели поръчка малко след смяна на собственик.", "договор до 90 дни след вписването на нов собственик", "3", 3, false),
    ("pep", "Политически експонирано лице има действаща роля във фирмата (или е самото лице).", "съвпадение по име с ≈ висока сигурност (≥ 90%) или декларация пред КПК", "4", 4, false),
    ("terror", "Лице от националния списък за финансиране на тероризма има роля във фирмата.", "съвпадение по име с ≈ висока сигурност (≥ 90%)", "6", 6, false),
    ("sanctioned", "Лицето или фирмата е в санкционен списък (ЕС, САЩ, Великобритания, ООН), или съвпадащо лице има действаща роля.", "съвпадение по име с ≈ висока сигурност (≥ 90%)", "6 за самия обект, 5 за фирмите му", 6, false),
    ("offshore", "Офшорен контрол, вписан в ТР, или собственик от офшорна юрисдикция.", "списък от 21 юрисдикции", "4; 3 ако връзката е заличена", 4, false),
    ("offshore_leaks", "Лице от ICIJ Offshore Leaks съвпада по име с лице в ТР.", "≈ висока сигурност (≥ 90%)", "3", 3, false),
    ("mass_address", "Фирмата е на адрес с много регистрирани фирми.", "поне 25 фирми на един нормализиран адрес", "2", 2, false),
    ("many_roles", "Лице с действащи роли в необичайно много фирми.", "поне 20 фирми", "2", 2, false),
    ("owner_churn", "Чести смени на собствеността.", "нов собственик на поне 3 различни дати в рамките на 365 дни", "2", 2, false),
    ("new_winner", "Нова фирма печели поръчка.", "поръчка до 180 дни след вписването", "3", 3, false),
    ("eu_new", "Нова фирма получава еврофондове.", "проект, започнал до 180 дни след вписването", "3", 3, false),
    ("liquidation", "Фирмата е в ликвидация или заличена.", "отбелязано в ТР", "1", 1, false),
    ("donor", "Фирмата или неин собственик/управител е дарил на партия.", "дарител, свързан по име с ≈ висока сигурност (≥ 90%)", "2", 2, false),
    ("donor_money", "Фирма-дарител получава обществени поръчки или еврофондове.", "флаг „дарител“ и поне една поръчка или проект", "3", 3, false),
    ("donation_then_contract", "Поръчка до година след дарение от фирмата или неин собственик/управител.", "поръчка до 365 дни след дарението (≈ по име)", "2", 2, false),
    ("donation_to_ruling", "Дарение за партията на кмета на общината, която после възлага поръчки на фирмата.", "поръчка до 3 години след дарението, при мандата от 2023 г.", "4", 4, false),
    ("family_transfer", "Собственост, прехвърлена между възможни роднини.", "единият излиза, другият влиза до 90 дни; родство по имената (бащино име/фамилия)", "2", 2, false),
    ("pep_family", "Възможен роднина на ПЕП е собственик или управител.", "двойно съвпадение по имена; ПЕП ≈ висока сигурност", "2", 2, false),
    ("collusion", "Свързани фирми участват една срещу друга в процедура с един победител.", "общо лице, възможни роднини или общ адрес на управление", "4", 4, false),
    ("bid_rotation", "Две фирми се редуват да печелят в общи процедури.", "поне 3 общи процедури с един победител, всяка е печелила", "2", 2, false),
    ("cover_bidder", "Участник, който почти винаги губи от една и съща фирма.", "поне 4 участия без победа; поне 75% от тях печели един и същ", "2", 2, false),
    ("own_institution", "Длъжностно лице има дял във фирма, която печели поръчки от неговата институция.", "поръчки, спечелени докато лицето е на поста", "5", 5, false),
    ("parked_ownership", "Дял, прехвърлен на човек със същата фамилия и върнат обратно.", "връщане до 6 години; междувременно поръчки", "3; 4 ако лицето е политик", 4, false),
    ("kpk_stake_relative", "Дял на длъжностно лице (по декларация пред КПК) преминава към човек със същата фамилия.", "по декларациите и ТР", "3", 3, false),
    ("split_threshold", "Поръчки, разбити малко под прага по ЗОП.", "поне 3 отделни поръчки от един възложител за 365 дни, всяка от 85% до прага, и поне половината от всички между двамата", "3", 3, false),
    ("small_staff", "Фирма почти без персонал печели големи поръчки.", "до 2 служители, нула разходи за персонал или без дейност по годишния отчет; поръчки поне 100 000 € в годината или следващата", "3", 3, false),
    ("declared", "Длъжностно лице е декларирало участие във фирмата пред КПК.", "декларация (сигурна връзка, не съвпадение по име)", "3", 3, false),
    ("revolving_door", "Депутат поема собственост или управление по време на мандата или до 2 години след него.", "≈ висока сигурност (≥ 90%)", "3", 3, false),
    ("media_political", "Медия от регистъра на СЕМ с флаг ПЕП, роднина на ПЕП, дарител или декларирано участие.", "", "2", 2, false),
    ("local_politician", "Свързана с кандидат или избран на местни избори (ЦИК).", "съвпадение по име; бивши и неизбрани тежат по-малко", "1–2", 2, false),
    ("local_contract", "Поръчки от общината на свързан местен политик по време на мандата.", "възложителят е същата община; от 2023-11-01", "4 (2 при съвпадение под 60%)", 4, false),
    ("pep_risk", "Поръчка от институцията на свързано длъжностно лице с нетипична процедура.", "R = сила на връзката × точки за процедурата × размер; за проверка R ≥ 2.5, висок риск R ≥ 6", "3; 6 при висок риск", 6, false),
    ("mp_interest", "Депутат с комисия или законопроекти в сектора, от който фирмата му получава пари.", "≈ висока сигурност (≥ 90%)", "4", 4, false),
];

/// Подредба „на случаен принцип“ с фиксирано начало: FNV-1a на (начало, обект) – същата извадка при всяко пускане.
fn shuffle_key(seed: u64, id: &str) -> u64 {
    format!("{seed}:{id}").bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// Нова извадка за всеки флаг: `top` с най-висок риск (сбор от теглата) + `random` случайни от останалите.
/// Решенията остават; извадката на флага се заменя. Връща (код, брой в извадката).
pub fn sample(conn: &Connection, codes: &[&str], random: usize, top: usize, seed: u64) -> Result<Vec<(String, usize)>> {
    let tx = conn.unchecked_transaction()?;
    let mut out = vec![];
    for code in codes {
        let ids: Vec<String> = rows(
            &tx,
            "SELECT f.entity_id id FROM flags f WHERE f.code = ?
             ORDER BY (SELECT sum(weight) FROM flags g WHERE g.entity_id = f.entity_id) DESC, f.entity_id",
            [code],
        )?
        .iter()
        .map(|r| s(r, "id").to_string())
        .collect();
        let (best, rest) = ids.split_at(top.min(ids.len()));
        let mut rest = rest.to_vec();
        rest.sort_by_key(|id| shuffle_key(seed, id));
        tx.execute("DELETE FROM flag_samples WHERE code = ?", [code])?;
        for (id, kind) in best.iter().map(|x| (x, "top")).chain(rest.iter().take(random).map(|x| (x, "random"))) {
            tx.execute("INSERT INTO flag_samples VALUES(?, ?, ?)", params![code, id, kind])?;
        }
        out.push((code.to_string(), best.len() + rest.len().min(random)));
    }
    tx.commit()?;
    Ok(out)
}

/// Решение за един случай; важи последното.
pub fn review(conn: &Connection, eid: &str, code: &str, verdict: &str, note: &str, user: &str, at: &str) -> Result<()> {
    if !["true", "false", "unclear"].contains(&verdict) {
        bail!("невалидно решение {verdict}");
    }
    conn.execute("INSERT OR REPLACE INTO flag_reviews VALUES(?, ?, ?, ?, ?, ?)", params![eid, code, verdict, note, user, at])?;
    Ok(())
}

/// Wilson интервал при 95% за k успеха от n; (0, 0) при n = 0.
pub fn wilson(k: f64, n: f64) -> (f64, f64) {
    if n <= 0.0 {
        return (0.0, 0.0);
    }
    let z = 1.96_f64;
    let p = k / n;
    let d = 1.0 + z * z / n;
    let c = (p + z * z / (2.0 * n)) / d;
    let h = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / d;
    ((c - h).max(0.0), (c + h).min(1.0))
}

/// По флаг: извадка, проверени, вярно/невярно/неясно, точност, интервал, „нисък сигнал“ и препоръчано тегло.
pub fn stats(conn: &Connection) -> Result<HashMap<String, Value>> {
    let max_w: HashMap<&str, i64> = RULES.iter().map(|r| (r.0, r.4)).collect();
    let mut out = HashMap::new();
    for r in rows(
        conn,
        "SELECT code, sum(sampled) sampled, sum(done) done, sum(verdict = 'true') t, sum(verdict = 'false') f, sum(verdict = 'unclear') u, max(at) at
         FROM (SELECT s.code, 1 sampled, r.verdict IS NOT NULL done, r.verdict, r.at FROM flag_samples s
                 LEFT JOIN flag_reviews r ON r.entity_id = s.entity_id AND r.code = s.code
               UNION ALL SELECT r.code, 0, 1, r.verdict, r.at FROM flag_reviews r
                 WHERE NOT EXISTS (SELECT 1 FROM flag_samples s WHERE s.entity_id = r.entity_id AND s.code = r.code))
         GROUP BY code",
        [],
    )? {
        let (t, fl) = (f(&r, "t"), f(&r, "f"));
        let n = t + fl;
        let (lo, hi) = wilson(t, n);
        let p = if n > 0.0 { Some(t / n) } else { None };
        let low = n >= LOW_MIN as f64 && p.is_some_and(|p| p < 0.5);
        let w = max_w.get(s(&r, "code")).copied();
        let rec = match (p, w) {
            (Some(p), Some(w)) if n >= LOW_MIN as f64 => Some(((w as f64 * p).round() as i64).max(1)),
            _ => None,
        };
        out.insert(
            s(&r, "code").to_string(),
            json!({"sampled": f(&r, "sampled"), "done": f(&r, "done"), "t": t, "f": fl, "u": f(&r, "u"), "n": n,
                   "p": p, "lo": lo, "hi": hi, "low": low, "weight": w, "rec": rec, "at": r.get("at")}),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_matches_known_values() {
        let (lo, hi) = wilson(8.0, 10.0);
        assert!((lo - 0.4902).abs() < 1e-3 && (hi - 0.9433).abs() < 1e-3, "{lo} {hi}");
        assert_eq!(wilson(0.0, 0.0), (0.0, 0.0));
        let (lo, hi) = wilson(15.0, 15.0);
        assert!(lo > 0.79 && hi == 1.0);
    }

    #[test]
    fn sample_is_fixed_and_top_first_then_stats() {
        let c = Connection::open_in_memory().unwrap();
        crate::db::configure(&c).unwrap();
        for i in 0..40 {
            c.execute("INSERT INTO flags VALUES(?, 'phoenix', '', 3)", [format!("c:{i}")]).unwrap();
        }
        c.execute("INSERT INTO flags VALUES('c:39', 'pep', '', 4)", []).unwrap(); // най-висок риск
        let got = sample(&c, &["phoenix", "nothing"], RANDOM, TOP, SEED).unwrap();
        assert_eq!(got, vec![("phoenix".into(), 25), ("nothing".into(), 0)]);
        let pick = |c: &Connection| rows(c, "SELECT entity_id, kind FROM flag_samples ORDER BY entity_id", []).unwrap();
        let first = pick(&c);
        assert!(first.iter().any(|r| s(r, "entity_id") == "c:39" && s(r, "kind") == "top"));
        sample(&c, &["phoenix"], RANDOM, TOP, SEED).unwrap();
        assert_eq!(first, pick(&c), "същото начало, същата извадка");

        let ids: Vec<String> = first.iter().map(|r| s(r, "entity_id").to_string()).collect();
        for (i, id) in ids.iter().enumerate().take(16) {
            review(&c, id, "phoenix", if i < 5 { "true" } else { "false" }, "", "ана", "2026-12-02").unwrap();
        }
        review(&c, &ids[20], "phoenix", "unclear", "", "ана", "2026-12-02").unwrap();
        assert!(review(&c, &ids[0], "phoenix", "може", "", "ана", "").is_err());
        let st = &stats(&c).unwrap()["phoenix"];
        assert_eq!((st["sampled"].as_f64(), st["done"].as_f64(), st["n"].as_f64()), (Some(25.0), Some(17.0), Some(16.0)));
        assert_eq!(st["low"], true); // 5/16 < 50% при 16 ≥ 15
        assert_eq!(st["rec"], 1); // round(3 × 0.31)
    }
}

//! Червени флагове (bgosint/analysis.py). Флаговете са сигнал за проверка, не доказателство.
//! Заявките и редът на записа са същите като в Python: подробностите на един флаг се събират с group_concat
//! в реда на записа, затова редът има значение.
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use rusqlite::{params, params_from_iter, Connection};

use crate::labels::{flag_name, level_name, CONTRACT_ROLE, MATCH_ROLE, OFFSHORE_COUNTRIES, OWNER_ROLES, STRONG};
use crate::leads::{PARENT_ROLE, SIBLING_ROLE};
use crate::names::{core_name, norm};
use crate::util::{f, py, s, take};
use crate::{baselines, matching, procurement, risk, rows, schemes};

const MASS_ADDRESS: i64 = 25; // фирми на един адрес
const MANY_ROLES: i64 = 20; // действащи роли на едно лице

// (думи в комисия/законопроект, колко получава фирмата от този сектор, вид пари)
// shortcut: секторите са по ключови думи; надграждане, ако дават много фалшиви сигнали
const MP_SECTORS: [(&str, &str, &str); 3] = [
    (r"(?i)земедел|храни|селските|горите|рибарство", "SELECT sum(eu_budget) FROM eu_projects WHERE beneficiary_id=? AND id LIKE 'dfz:%'", "земеделски субсидии"),
    (r"(?i)европейските фондове|еврофонд|кохезион", "SELECT sum(eu_budget) FROM eu_projects WHERE beneficiary_id=? AND id NOT LIKE 'dfz:%'", "от еврофондове"),
    (
        r"(?i)обществените поръчки|регионалн|благоустройство|устройство на територията|пътищата|строителството",
        "SELECT sum(value) FROM public_contracts WHERE winner_id=?",
        "от обществени поръчки",
    ),
];

/// Записва един флаг (add в Python).
pub fn add(conn: &Connection, eid: &str, code: &str, detail: &str, w: i64) -> Result<()> {
    conn.execute("INSERT INTO flags VALUES(?, ?, ?, ?)", params![eid, code, detail, w])?;
    Ok(())
}

/// Слабо съвпадение тежи по-малко: под 60% теглото пада с 2.
fn conf_weight(base: i64, c: f64) -> i64 {
    if c >= 60.0 { base } else { (base - 2).max(1) }
}

fn owner_roles() -> String {
    OWNER_ROLES.iter().map(|x| format!("'{x}'")).collect::<Vec<_>>().join(",")
}

/// Възложител по ИСУН, който е търговец или сдружение и никога не е възлагал по ЗОП, е частен бенефициент.
/// shortcut: публичен орган, възлагал само през ИСУН и вписан с правна форма (напр. общинско ЕООД), ще мине за частен;
/// при нужда – списъкът на възложителите по чл. 5 ЗОП от АОП.
pub fn private_buyers(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM private_buyers", [])?;
    conn.execute(
        "INSERT INTO private_buyers
           SELECT DISTINCT c.buyer_id FROM contracts c JOIN entities e ON e.id = c.buyer_id
           WHERE c.id LIKE 'isun:%' AND e.legal_form IS NOT NULL
             AND c.buyer_id NOT IN (SELECT buyer_id FROM contracts WHERE id NOT LIKE 'isun:%' AND buyer_id IS NOT NULL)
             AND substr(c.buyer_id, 3) NOT IN (SELECT buyer_eik FROM cais_contracts WHERE buyer_eik IS NOT NULL)",
        [],
    )?;
    Ok(())
}

static YEAR_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\(\d{4}\)$").unwrap());
static LOCAL_POST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)съветник|кмет|общински съвет").unwrap());

/// Python: s.split(" ", 1)[-1]
fn after_first_space(s: &str) -> &str {
    s.split_once(' ').map_or(s, |(_, b)| b)
}

pub fn compute_flags(conn: &Connection) -> Result<()> {
    matching::reassess(conn)?; // флаговете стъпват само на „потвърдено“ и „много вероятно“
    private_buyers(conn)?;
    conn.execute("DELETE FROM flags", [])?;
    let conf = |r: &crate::Row| f(r, "c");

    // ПЕП и списъци: фирми, в които възможно съвпадащо лице има действаща роля
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT l2.dst cid, t.tag, t.detail, e.name, m.confidence c FROM tags t
             JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
             JOIN links l2 ON l2.src = m.dst AND l2.until IS NULL AND l2.role != '{CONTRACT_ROLE}' AND l2.role NOT LIKE '≈%'
             JOIN entities e ON e.id = t.entity_id
             WHERE t.tag IN ('ПЕП', 'списък за финансиране на тероризма')"
        ),
        [],
    )? {
        if s(&r, "tag") == "ПЕП" {
            add(conn, s(&r, "cid"), "pep", &format!("{} ({}), съвпадение по име ({})", py(r.get("name")), py(r.get("detail")), level_name(conf(&r))), conf_weight(4, conf(&r)))?;
        } else {
            add(conn, s(&r, "cid"), "terror", &format!("{}, съвпадение по име ({})", py(r.get("name")), level_name(conf(&r))), conf_weight(6, conf(&r)))?;
        }
    }
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT m.dst, t.tag, t.detail, m.confidence c FROM tags t JOIN links m ON m.src = t.entity_id
             AND m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} WHERE t.tag IN ('ПЕП', 'списък за финансиране на тероризма')"
        ),
        [],
    )? {
        let pep = s(&r, "tag") == "ПЕП";
        add(
            conn,
            s(&r, "dst"),
            if pep { "pep" } else { "terror" },
            &format!("{}, съвпадение по име ({})", py(r.get("detail")), level_name(conf(&r))),
            conf_weight(if pep { 4 } else { 6 }, conf(&r)),
        )?;
    }
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT m.dst, e.name, m.confidence c FROM links m JOIN entities e ON e.id = m.src
             WHERE m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} AND m.src LIKE 'icij:%'"
        ),
        [],
    )? {
        add(conn, s(&r, "dst"), "offshore_leaks", &format!("{}, съвпадение по име ({})", py(r.get("name")), level_name(conf(&r))), conf_weight(3, conf(&r)))?;
    }
    // санкции: самото лице/фирма в ТР и фирмите, в които съвпадащото лице има действаща роля
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT m.dst tid, e.name, t.detail, m.confidence c FROM tags t
             JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
             JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'санкции'"
        ),
        [],
    )? {
        let detail = format!("{} ({}), съвпадение по име ({})", py(r.get("name")), take(s(&r, "detail"), 160), level_name(conf(&r)));
        add(conn, s(&r, "tid"), "sanctioned", &detail, conf_weight(6, conf(&r)))?;
        for l in rows(conn, "SELECT dst FROM links WHERE src=? AND until IS NULL AND dst LIKE 'c:%' AND role NOT LIKE '≈%'", [s(&r, "tid")])? {
            add(conn, s(&l, "dst"), "sanctioned", &detail, conf_weight(5, conf(&r)))?;
        }
    }
    for r in rows(conn, "SELECT entity_id, detail FROM tags WHERE tag = 'санкции' AND entity_id LIKE 'c:%'", [])? {
        add(conn, s(&r, "entity_id"), "sanctioned", take(s(&r, "detail"), 200), 6)?;
    }
    local_politicians(conn)?;
    mp_interest(conn)?;
    // декларирани от самите длъжностни лица участия (КПК): сигурна връзка, не съвпадение по име
    for r in rows(
        conn,
        "SELECT DISTINCT l.dst cid, h.name holder, coalesce(o.name, h.name) official, l.role,
           (SELECT group_concat(DISTINCT detail) FROM tags t WHERE t.entity_id = coalesce(o.id, h.id) AND t.tag = 'ПЕП') pos
         FROM links l JOIN entities h ON h.id = l.src
         LEFT JOIN links r ON r.src = l.src AND r.role = 'декларира участие на'
         LEFT JOIN entities o ON o.id = r.dst
         WHERE l.role IN ('декларирани дялове (КПК)', 'декларирани акции (КПК)', 'прехвърлени дялове (КПК)') AND l.src LIKE 'kpk:%'",
        [],
    )? {
        let (holder, official) = (py(r.get("holder")), py(r.get("official")));
        let who = if holder == official { holder } else { format!("{holder} (свързано лице на {official})") };
        add(conn, s(&r, "cid"), "declared", &format!("{who}, {}, {}", s(&r, "role"), take(s(&r, "pos"), 120)), 3)?;
        add(conn, s(&r, "cid"), "pep", &format!("{official} декларира участие (КПК), потвърдено"), 4)?;
    }
    let owner_roles = owner_roles();
    // роднини: собственост, прехвърлена между роднини (единият излиза, другият влиза до 90 дни)
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT a.dst cid, ea.name an, eb.name bn, a.until, b.since FROM links f
             JOIN links a ON a.src IN (f.src, f.dst) AND a.role IN ({owner_roles}) AND a.until IS NOT NULL
             JOIN links b ON b.dst = a.dst AND b.src IN (f.src, f.dst) AND b.src != a.src AND b.role IN ({owner_roles})
                  AND b.since BETWEEN date(a.until, '-90 days') AND date(a.until, '+90 days')
             JOIN entities ea ON ea.id = a.src JOIN entities eb ON eb.id = b.src
             WHERE f.role IN ('{PARENT_ROLE}', '{SIBLING_ROLE}')"
        ),
        [],
    )? {
        add(
            conn,
            s(&r, "cid"),
            "family_transfer",
            &format!("{} излиза ({}), {} влиза ({}), възможни роднини по имената", py(r.get("an")), py(r.get("until")), py(r.get("bn")), py(r.get("since"))),
            2,
        )?;
    }
    // роднина на ПЕП с действаща роля на собственик или управител
    let fam = format!("f.role IN ('{PARENT_ROLE}', '{SIBLING_ROLE}')");
    for r in rows(
        conn,
        &format!(
            "WITH pm AS (SELECT DISTINCT t.entity_id pep, m.dst p FROM tags t
                         CROSS JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} WHERE t.tag = 'ПЕП'),
                  rel AS (SELECT pm.pep, f.dst r FROM pm CROSS JOIN links f ON f.src = pm.p AND {fam}
                          UNION SELECT pm.pep, f.src FROM pm CROSS JOIN links f ON f.dst = pm.p AND {fam})
             SELECT DISTINCT l.dst cid, pep.name pn, e.name rn FROM rel
             CROSS JOIN entities pep ON pep.id = rel.pep CROSS JOIN entities e ON e.id = rel.r
             CROSS JOIN links l ON l.src = rel.r AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role IN ({owner_roles}, 'управител')"
        ),
        [],
    )? {
        add(conn, s(&r, "cid"), "pep_family", &format!("{} е възможен роднина на {} (ПЕП), двойно съвпадение по имена", py(r.get("rn")), py(r.get("pn"))), 2)?;
    }
    // офшорен контрол или собственик от офшорна юрисдикция
    for r in rows(conn, "SELECT entity_id FROM tags WHERE tag='офшорен контрол'", [])? {
        add(conn, s(&r, "entity_id"), "offshore", "вписана офшорна фирма с контрол", 4)?;
    }
    let qm = vec!["?"; OFFSHORE_COUNTRIES.len()].join(",");
    for r in rows(
        conn,
        &format!("SELECT l.dst, l.until, e.name, e.country FROM links l JOIN entities e ON e.id = l.src WHERE upper(e.country) IN ({qm})"),
        params_from_iter(OFFSHORE_COUNTRIES),
    )? {
        let past = if s(&r, "until").is_empty() { String::new() } else { format!(" (връзката е заличена на {})", s(&r, "until")) };
        add(conn, s(&r, "dst"), "offshore", &format!("{} от {}{past}", py(r.get("name")), py(r.get("country"))), if past.is_empty() { 4 } else { 3 })?;
    }
    // адрес за масова регистрация
    for r in rows(
        conn,
        &format!("SELECT address_key, count(*) n FROM entities WHERE kind='company' AND address_key IS NOT NULL GROUP BY address_key HAVING n >= {MASS_ADDRESS}"),
        [],
    )? {
        conn.execute(
            "INSERT INTO flags SELECT id, 'mass_address', ?, 2 FROM entities WHERE kind='company' AND address_key=?",
            params![format!("{} фирми на същия адрес", py(r.get("n"))), s(&r, "address_key")],
        )?;
    }
    // лице с много действащи роли
    for r in rows(
        conn,
        &format!("SELECT src, count(DISTINCT dst) n FROM links WHERE until IS NULL AND src LIKE 'p:%' AND role NOT LIKE '≈%' GROUP BY src HAVING n >= {MANY_ROLES}"),
        [],
    )? {
        add(conn, s(&r, "src"), "many_roles", &format!("действащи роли в {} фирми", py(r.get("n"))), 2)?;
    }
    // чести смени на собствеността: 3+ различни дати с нов собственик в рамките на 365 дни
    for r in rows(
        conn,
        &format!(
            "SELECT a.dst, count(DISTINCT b.since) n FROM links a JOIN links b ON b.dst = a.dst
               AND b.role IN ({owner_roles}) AND b.since BETWEEN a.since AND date(a.since, '+365 days')
             WHERE a.role IN ({owner_roles}) AND a.since != '' GROUP BY a.dst, a.since HAVING n >= 3"
        ),
        [],
    )? {
        add(conn, s(&r, "dst"), "owner_churn", &format!("нов собственик на {} различни дати в рамките на година", py(r.get("n"))), 2)?;
    }
    // поръчки
    baselines::build(conn)?;
    baselines::single_bid(conn)?;
    for r in rows(
        conn,
        "SELECT c.winner_id, min(c.date) d, e.registered FROM public_contracts c JOIN entities e ON e.id = c.winner_id
         WHERE e.registered IS NOT NULL AND c.date BETWEEN e.registered AND date(e.registered, '+180 days') GROUP BY c.winner_id",
        [],
    )? {
        add(conn, s(&r, "winner_id"), "new_winner", &format!("вписана на {}, поръчка на {}", py(r.get("registered")), py(r.get("d"))), 3)?;
    }
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT c.winner_id, l.since, c.date FROM public_contracts c
             JOIN links l ON l.dst = c.winner_id AND l.role IN ({owner_roles})
             WHERE l.since != '' AND c.date BETWEEN l.since AND date(l.since, '+90 days')"
        ),
        [],
    )? {
        add(conn, s(&r, "winner_id"), "owner_before_win", &format!("нов собственик от {}, поръчка на {}", py(r.get("since")), py(r.get("date"))), 3)?;
    }
    for r in rows(conn, "SELECT entity_id, tag FROM tags WHERE tag IN ('ликвидация', 'заличен търговец')", [])? {
        add(conn, s(&r, "entity_id"), "liquidation", s(&r, "tag"), 1)?;
    }
    donors_and_money(conn, &owner_roles)?;
    for r in rows(
        conn,
        "SELECT p.beneficiary_id, min(p.start) s, e.registered FROM eu_projects p JOIN entities e ON e.id = p.beneficiary_id
         WHERE e.registered IS NOT NULL AND p.start BETWEEN e.registered AND date(e.registered, '+180 days') GROUP BY p.beneficiary_id",
        [],
    )? {
        add(conn, s(&r, "beneficiary_id"), "eu_new", &format!("вписана на {}, проект от {}", py(r.get("registered")), py(r.get("s"))), 3)?;
    }
    // въртяща се врата: депутат (≈ лице от ТР) поема собственост/управление по време на мандата или до 2 г. след него
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT l.dst cid, pep.name, p.start, p.end, l.since, l.role, m.confidence c FROM positions p
             JOIN entities pep ON pep.id = p.entity_id
             JOIN links m ON m.src = p.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
             JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%' AND l.role IN ({owner_roles}, 'управител') AND l.since != ''
             WHERE l.since BETWEEN p.start AND date(coalesce(p.end, '9999-12-31'), '+730 days')"
        ),
        [],
    )? {
        let end = s(&r, "end");
        let when = if end.is_empty() || s(&r, "since") <= end { "по време на мандата".to_string() } else { format!("след мандата (до {end})") };
        add(
            conn,
            s(&r, "cid"),
            "revolving_door",
            &format!("{} става {} на {}, {when}, съвпадение по име ({})", py(r.get("name")), s(&r, "role"), s(&r, "since"), level_name(conf(&r))),
            conf_weight(3, conf(&r)),
        )?;
    }
    // фирма „феникс“: фирма с пари влиза в ликвидация, а същите хора до година откриват/поемат друга
    for r in rows(
        conn,
        &format!(
            "WITH liq AS (SELECT dst cid, min(since) d FROM links WHERE role IN ('ликвидатор', 'синдик') AND since != '' GROUP BY dst),
                  paid AS (SELECT winner_id cid FROM public_contracts UNION SELECT beneficiary_id FROM eu_projects)
             SELECT DISTINCT liq.cid old, n.dst new, e.name person, liq.d, n.since FROM liq
             JOIN paid ON paid.cid = liq.cid
             JOIN links o ON o.dst = liq.cid AND o.src LIKE 'p:%' AND o.role IN ({owner_roles}, 'управител')
             JOIN links n ON n.src = o.src AND n.dst != liq.cid AND n.dst LIKE 'c:%' AND n.role IN ({owner_roles}, 'управител')
                  AND n.since BETWEEN date(liq.d, '-90 days') AND date(liq.d, '+365 days')
             JOIN entities e ON e.id = o.src"
        ),
        [],
    )? {
        let (person, d) = (py(r.get("person")), py(r.get("d")));
        add(conn, s(&r, "old"), "phoenix", &format!("в ликвидация от {d}, {person} поема друга фирма на {}", py(r.get("since"))), 3)?;
        add(conn, s(&r, "new"), "phoenix", &format!("{person} идва от фирма в ликвидация (от {d})"), 3)?;
    }
    collapse_flags(conn)?;
    // медия, чийто собственик/управител е политик, роднина на политик или дарител
    for r in rows(
        conn,
        "SELECT DISTINCT t.entity_id, group_concat(DISTINCT f.code) codes FROM tags t
         JOIN flags f ON f.entity_id = t.entity_id AND f.code IN ('pep', 'pep_family', 'donor', 'declared')
         WHERE t.tag = 'медия (СЕМ)' GROUP BY t.entity_id",
        [],
    )? {
        let names: Vec<String> = s(&r, "codes").split(',').map(flag_name).collect();
        add(conn, s(&r, "entity_id"), "media_political", &format!("медия в регистъра на СЕМ, {}", names.join(", ")), 2)?;
    }
    collapse_flags(conn)
}

/// Кандидати на местните избори (ЦИК, ≈ по пълно име): фирми, в които имат действаща роля; поръчки от същата община.
/// Действащ е само избраният: в ЦИК няма списък на избраните, затова избран е кандидатът с декларация пред КПК за
/// общинска длъжност в същата община, или избран кмет на община.
fn local_politicians(conn: &Connection) -> Result<()> {
    let mut elected: HashSet<(String, String)> = HashSet::new();
    for t in rows(conn, "SELECT e.name, t.detail FROM tags t JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'ПЕП' AND t.source = 'КПК'", [])? {
        let head = YEAR_SUFFIX.replace(s(&t, "detail"), "").to_string();
        let (pos, place) = head.split_once(", ").unwrap_or((&head, ""));
        if LOCAL_POST.is_match(pos) {
            elected.insert((norm(s(&t, "name")), norm(place)));
        }
    }
    // подал декларация при напускане: вече не е на поста
    let mut left: HashMap<(String, String), String> = HashMap::new();
    for t in rows(conn, "SELECT e.name, p.post, p.end FROM positions p JOIN entities e ON e.id = p.entity_id WHERE p.source = 'КПК' AND p.end IS NOT NULL", [])? {
        let place = s(&t, "post").split_once(", ").map_or("", |(_, b)| b);
        left.insert((norm(s(&t, "name")), norm(place)), py(t.get("end")));
    }
    for t in rows(conn, "SELECT name, municipality FROM mayors", [])? {
        elected.insert((norm(s(&t, "name")), norm(s(&t, "municipality"))));
    }
    // CROSS JOIN: от кандидатите към връзките; иначе SQLite обхожда всички връзки
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT l.dst cid, e.name, e.address mun, t.detail, m.confidence c FROM tags t
             CROSS JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
             CROSS JOIN links l ON l.src = m.dst AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%'
                  AND l.role != '{CONTRACT_ROLE}'
             JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'кандидат (местни избори)'"
        ),
        [],
    )? {
        let c = f(&r, "c");
        let mun = core_name(s(&r, "mun")); // „община банско“
        let key = (norm(s(&r, "name")), norm(after_first_space(&mun)));
        let base = format!("{} ({})", py(r.get("name")), py(r.get("detail")));
        if let Some(end) = left.get(&key) {
            add(conn, s(&r, "cid"), "local_politician", &format!("{base}, бивш (напуснал {end}), съвпадение по име ({})", level_name(c)), 1)?;
            continue;
        }
        if !elected.contains(&key) {
            add(conn, s(&r, "cid"), "local_politician", &format!("{base}, неизбран кандидат, съвпадение по име ({})", level_name(c)), 1)?;
            continue;
        }
        let who = format!("{base}, избран (декларация пред КПК), съвпадение по име ({})", level_name(c));
        add(conn, s(&r, "cid"), "local_politician", &who, conf_weight(2, c))?;
        let own = [mun.clone(), format!("{} община", after_first_space(&mun))]; // „Столична община“
        for k in rows(
            conn,
            "SELECT buyer_name, count(*) n, sum(value) v FROM public_contracts WHERE winner_id = ? AND date >= ? GROUP BY buyer_name",
            params![s(&r, "cid"), schemes::TERM_START],
        )? {
            // преди мандата не е конфликт
            if own.contains(&core_name(s(&k, "buyer_name"))) {
                add(
                    conn,
                    s(&r, "cid"),
                    "local_contract",
                    &format!("{} поръчки за {} € от {}, {who}", py(k.get("n")), crate::util::money(f(&k, "v")), py(k.get("buyer_name"))),
                    conf_weight(4, c),
                )?;
            }
        }
    }
    Ok(())
}

/// Депутат (≈) с комисия или внесени законопроекти в сектора, от който фирмата му получава пари.
fn mp_interest(conn: &Connection) -> Result<()> {
    let sectors: Vec<(Regex, &str, &str)> = MP_SECTORS.iter().map(|(w, sql, k)| (Regex::new(w).unwrap(), *sql, *k)).collect();
    for r in rows(
        conn,
        &format!(
            "SELECT DISTINCT l.dst cid, e.id mp, e.name, m.confidence c FROM entities e
             CROSS JOIN links m ON m.src = e.id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
             CROSS JOIN links l ON l.src = m.dst AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%'
                  AND l.role != '{CONTRACT_ROLE}'
             WHERE e.id LIKE 'ns:%'"
        ),
        [],
    )? {
        let mut work: Vec<String> =
            rows(conn, "SELECT detail FROM tags WHERE entity_id=? AND tag='комисия (НС)'", [s(&r, "mp")])?.iter().map(|t| s(t, "detail").to_string()).collect();
        work.extend(rows(conn, "SELECT text FROM events WHERE entity_id=? AND kind='bill'", [s(&r, "mp")])?.iter().map(|t| s(t, "text").to_string()));
        for (rx, sql, kind) in &sectors {
            let hits: Vec<&String> = work.iter().filter(|w| rx.is_match(w)).collect();
            if hits.is_empty() {
                continue;
            }
            let v: Option<f64> = conn.query_row(sql, [s(&r, "cid")], |x| x.get(0))?;
            let Some(v) = v.filter(|v| *v != 0.0) else { continue };
            let more = if hits.len() > 1 { format!(" и още {}", hits.len() - 1) } else { String::new() };
            add(
                conn,
                s(&r, "cid"),
                "mp_interest",
                &format!("{} ({}{more}), фирмата получава {} € {kind}, съвпадение по име ({})", py(r.get("name")), take(hits[0], 150), crate::util::money(v), level_name(f(&r, "c"))),
                conf_weight(4, f(&r, "c")),
            )?;
        }
    }
    Ok(())
}

/// Дарители (фирмата или неин собственик/управител, ≈ по име) и обществените пари на ПЕП-свързаните фирми.
fn donors_and_money(conn: &Connection, owner_roles: &str) -> Result<()> {
    let donor_firms = rows(
        conn,
        &format!(
            "SELECT DISTINCT m.dst cid, d.donor_name, d.party, sum(d.amount + d.value) total FROM donations d
             JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} AND m.dst LIKE 'c:%' GROUP BY m.dst, d.party
             UNION
             SELECT DISTINCT l.dst cid, d.donor_name, d.party, sum(d.amount + d.value) total FROM donations d
             JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
             JOIN links l ON l.src = m.dst AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role IN ({owner_roles}, 'управител')
             GROUP BY l.dst, d.party"
        ),
        [],
    )?;
    let mut money: HashMap<String, (String, f64)> = HashMap::new();
    for r in rows(conn, "SELECT winner_id id, sum(value) v FROM public_contracts GROUP BY winner_id", [])? {
        money.insert(py(r.get("id")), ("поръчки".into(), f(&r, "v")));
    }
    for r in rows(conn, "SELECT beneficiary_id id, sum(eu_budget) v FROM eu_projects GROUP BY beneficiary_id", [])? {
        let e = money.entry(py(r.get("id"))).or_insert((String::new(), 0.0));
        e.0 = format!("{} и еврофондове", e.0).trim_matches(|c| c == ' ' || c == 'и').to_string();
        e.1 += f(&r, "v");
    }
    for r in &donor_firms {
        let detail = format!("{} дарява на {} ({} €), съвпадение по име", py(r.get("donor_name")), py(r.get("party")), crate::util::money(f(r, "total")));
        add(conn, s(r, "cid"), "donor", &detail, 2)?;
        if let Some((kind, v)) = money.get(s(r, "cid")) {
            add(conn, s(r, "cid"), "donor_money", &format!("{detail}, {kind} за {} €", crate::util::money(*v)), 3)?;
        }
    }
    for r in rows(conn, "SELECT DISTINCT entity_id FROM flags WHERE code='pep'", [])? {
        if let Some((kind, v)) = money.get(s(&r, "entity_id")) {
            add(conn, s(&r, "entity_id"), "pep_money", &format!("{kind} за {} €", crate::util::money(*v)), 3)?;
        }
    }
    Ok(())
}

/// Един ред на флаг за обект: подробностите се събират, теглото се брои веднъж.
pub fn collapse_flags(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE f2 AS SELECT entity_id, code, group_concat(DISTINCT detail) detail, max(weight) weight FROM flags GROUP BY entity_id, code;
         DELETE FROM flags; INSERT INTO flags SELECT * FROM f2; DROP TABLE f2;",
    )?;
    Ok(())
}

pub fn procurement_flags(conn: &Connection) -> Result<()> {
    procurement::run(conn)?;
    collapse_flags(conn)
}

/// Сигнали за схеми: след поръчките, защото ползват същите данни; рискът е последен (ползва флаговете на фирмата).
pub fn scheme_flags(conn: &Connection) -> Result<()> {
    schemes::run(conn)?;
    risk::run(conn)?;
    collapse_flags(conn)
}

/// След решение на журналист: само флаговете, без обръчите (по-бързо).
pub fn refresh_flags(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    compute_flags(conn)?;
    procurement_flags(conn)?;
    scheme_flags(conn)?;
    tx.commit()?;
    Ok(())
}

/// Целият анализ: роднини, флагове, обръчи (с посредниците), поръчки, схеми и риск – в реда на Python.
pub fn run(conn: &Connection, log: &dyn Fn(&str)) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    log(&format!("роднини: {} възможни връзки", crate::family::run(conn)?));
    compute_flags(conn)?;
    let (rings, hubs) = crate::rings::run(conn)?;
    log(&format!("обръчи: {rings}; изключени хъбове: {hubs}"));
    procurement_flags(conn)?;
    scheme_flags(conn)?;
    tx.commit()?;
    Ok(())
}

/// Индексът за търсене наново (db.reindex).
pub fn reindex(conn: &Connection) -> Result<()> {
    conn.execute_batch("DELETE FROM search; INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities;")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_run_and_refresh() {
        let (_d, c) = crate::db::test_db();
        c.execute_batch(
            "INSERT INTO entities(id, kind, name, name_norm, registered) VALUES('c:1','company','А','а','2024-01-01'),('c:2','company','Б','б',NULL),
               ('c:3','company','В','в',NULL),('p:1','person','Йордан Димитров Узунов','йордан димитров узунов',NULL),
               ('p:2','person','Димитър Йорданов Узунов','димитър йорданов узунов',NULL);
             INSERT INTO links(src, dst, role, since, source) VALUES('p:1','c:1','управител','2024-01-01','ТР'),('p:2','c:1','съдружник','2024-01-01','ТР'),
               ('p:1','c:2','управител','','ТР'),('p:2','c:3','управител','','ТР');
             INSERT INTO contracts(id, buyer_name, winner_id, value, date, bids) VALUES('t1','Община','c:1',90000,'2024-03-01',1);",
        )
        .unwrap();
        run(&c, &|_| {}).unwrap();
        refresh_flags(&c).unwrap();
        let codes: Vec<String> = c.prepare("SELECT code FROM flags WHERE entity_id='c:1' ORDER BY code").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(codes, ["new_winner", "owner_before_win"]); // една поръчка с една оферта не е дял: под 3 поръчки няма single_bid
        let rel: i64 = c.query_row("SELECT count(*) FROM links WHERE source='анализ на имената'", [], |r| r.get(0)).unwrap();
        assert_eq!(rel, 1);
        let rings: i64 = c.query_row("SELECT count(*) FROM ring_info", [], |r| r.get(0)).unwrap();
        assert_eq!(rings, 1);
    }
}

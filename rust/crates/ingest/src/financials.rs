//! Годишен финансов отчет на ЕДНА фирма от портала на Агенцията по вписванията, само при поискване
//! (bgosint/financials.py). Приходите и броят служители се извличат автоматично от текста (или OCR) и са ориентир,
//! не факт: до всяка стойност пазим реда от документа и връзката към него, за да се провери на място.
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use fancy_regex::Regex as Fancy;
use regex::Regex;
use rusqlite::{params, Connection};
use serde_json::Value;

const DOC: &str = "https://portal.registryagency.bg/CR/api/Documents/";
const FIELD: &str = "10019B"; // „Годишен финансов отчет“ в обявените актове
const BGN: f64 = 1.95583;
const MAX_DOCS: usize = 3; // документи от последната година (баланс, ОПР, приложение…)
const MAX_OCR_PAGES: usize = 12; // сканиран отчет: само първите страници (баланс и ОПР са в началото)
const SKIP: [&str; 3] = ["одитор", "консолид", "декларация по чл. 100н"];

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

static NUM: LazyLock<Fancy> = LazyLock::new(|| Fancy::new(r"\d{1,3}(?:[ \u{a0}.]\d{3})+(?:,\d+)?(?!\d)|\d+(?:,\d+)?").unwrap());
static SUM12: LazyLock<Fancy> = LazyLock::new(|| Fancy::new(r"(?<!\d)1\s*\+\s*2(?!\d)").unwrap());
static YEAR: LazyLock<Regex> = LazyLock::new(|| re(r"^(19|20)\d\d$"));
static TOTAL_INCOME: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)общо\s+приходи\b"));
static NET_SALES: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)нетни\s+приходи\s+от\s+продажби"));
static STAFF_COSTS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)разходи\s+за\s+персо-?\s*нала|разходи\s+за\s+възнаграждения"));
static STAFF: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)(?:средно)?списъч\w*\s+(?:брой|численост)[^\n\d]{0,80}?(\d{1,5})\b",
        r"(?i)(?:брой|численост)\s+(?:на\s+)?(?:наетия\s+|заетия\s+)?(?:персонала?|служителите|работниците|наетите\s+лица|заетите)[^\n\d]{0,60}?(\d{1,5})\b",
        r"(?i)(\d{1,5})\s+(?:души|служители|работници|наети\s+лица)\b",
    ]
    .iter()
    .map(|p| re(p))
    .collect()
});
static NO_ACTIVITY: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)чл\.?\s*38,?\s*ал\.?\s*9|не\s+(?:е\s+)?(?:осъществявал|извършвал|развивал)\w*\s+(?:търговска\s+)?дейност")
});
static BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<p class='field-text'>(.*?)</p>"));
static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)href='DocumentAccess/([^']+)'.*?</i>(.*?)</a>"));
static TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]+>"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"\s+"));
static ANNOUNCED: LazyLock<Regex> = LazyLock::new(|| re(r"обявяване:\s*(\d\d)\.(\d\d)\.(\d{4})"));
static YEAR_FIELD: LazyLock<Regex> = LazyLock::new(|| re(r"Година:\s*(\d{4})"));
static YEAR_TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"(20\d\d)\s*г"));

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub year: String,
    pub title: String,
    pub token: String,
    pub announced: String,
}

/// Документите на годишните отчети, най-новите първи.
pub fn statements(data: Option<&Value>) -> Vec<Statement> {
    let arr = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out = vec![];
    let Some(data) = data else { return out };
    for s in arr(data, "sections") {
        for sd in arr(&s, "subDeeds") {
            for g in arr(&sd, "groups") {
                for f in arr(&g, "fields").iter().filter(|f| f["fieldIdent"] == FIELD) {
                    for blk in BLOCK.captures_iter(f["htmlData"].as_str().unwrap_or("")) {
                        let blk = &blk[1];
                        let Some(m) = LINK.captures(blk) else { continue };
                        let title = SPACES.replace_all(&TAG.replace_all(&m[2], " "), " ").trim().to_string();
                        let announced = ANNOUNCED.captures(blk).map_or(String::new(), |a| format!("{}-{}-{}", &a[3], &a[2], &a[1]));
                        let year = YEAR_FIELD
                            .captures(blk)
                            .or_else(|| YEAR_TITLE.captures(&title))
                            .map(|y| y[1].to_string())
                            .or_else(|| announced.get(..4).and_then(|a| a.parse::<i64>().ok()).map(|a| (a - 1).to_string()))
                            .unwrap_or_default();
                        out.push(Statement { year, title, token: m[1].to_string(), announced });
                    }
                }
            }
        }
    }
    // стабилно, като sorted(key=(година, обявяване), reverse=True)
    out.sort_by(|a, b| (&b.year, &b.announced).cmp(&(&a.year, &a.announced)));
    out
}

/// Документите от последната година, без одиторски доклади и консолидирани отчети.
pub fn latest(docs: Vec<Statement>) -> Vec<Statement> {
    let docs: Vec<Statement> = docs.into_iter().filter(|d| !d.year.is_empty() && !SKIP.iter().any(|w| d.title.to_lowercase().contains(w))).collect();
    let Some(first) = docs.first().map(|d| d.year.clone()) else { return vec![] };
    docs.into_iter().filter(|d| d.year == first).take(MAX_DOCS).collect()
}

fn number(s: &str) -> Option<f64> {
    let s = s.replace('\u{a0}', " ");
    let s = s.trim();
    let s = if re(r"^\d{1,3}(?:\.\d{3})+$").is_match(s) { s.replace('.', "") } else { s.to_string() };
    s.replace(' ', "").replace(',', ".").parse().ok()
}

fn char_slice(t: &str, from_byte: usize, chars: usize) -> &str {
    let rest = &t[from_byte..];
    &rest[..rest.char_indices().nth(chars).map_or(rest.len(), |(i, _)| i)]
}

/// Първото число след етикета: на същия ред, или на следващия (табличните формуляри след OCR).
/// В съкратените формуляри сумата е след „1+2“ (номерата на редовете, не стойности).
fn after(t: &str, end: usize, skip_sum: bool) -> Option<f64> {
    let mut rest = char_slice(t, end, 160);
    if skip_sum {
        if let Ok(Some(k)) = SUM12.find(rest) {
            if rest[..k.start()].chars().count() < 80 {
                rest = &rest[k.end()..];
            }
        }
    }
    for ln in rest.split('\n').take(2) {
        if let Ok(Some(n)) = NUM.find(ln) {
            if !YEAR.is_match(n.as_str()) {
                return number(n.as_str());
            }
        }
    }
    None
}

/// (множител, в евро ли е): „хил.“ се посочва в заглавката на формуляра; без нея мерната единица е неизвестна.
fn units(text: &str) -> (Option<f64>, bool) {
    let low = text.to_lowercase();
    let euro = re(r"\b(?:в|във)\s+(?:хил\.?\s*)?(?:евро|eur)\b|\(евро\)|хил\.?\s*(?:евро|eur)").is_match(&low);
    if re(r"хил\.?\s*(?:лв|лева|евро|eur|bgn)").is_match(&low) {
        return (Some(1000.0), euro);
    }
    if re(r"\(\s*(?:лв|лева|евро)\.?\s*\)|\bв\s+(?:лв|лева|евро)\b").is_match(&low) {
        return (Some(1.0), euro);
    }
    (None, euro)
}

fn line_of(t: &str, i: usize) -> String {
    let a = t[..i].rfind('\n').map_or(0, |x| x + 1);
    let b = t[i..].find('\n').map(|x| x + i).filter(|b| *b > 0).unwrap_or(t.len());
    bgosint_core::util::take(SPACES.replace_all(&t[a..b], " ").trim(), 200).to_string()
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub revenue: Option<f64>,
    pub revenue_eur: Option<f64>,
    pub staff_costs: Option<f64>,
    pub employees: Option<i64>,
    pub no_activity: bool,
    pub unit: String,
    pub evidence: Vec<String>,
}

/// Стойностите от текста на отчета; revenue_eur е само когато мерната единица е ясна.
pub fn parse(text: &str) -> Parsed {
    let t = text.replace('\u{a0}', " ");
    let (mult, euro) = units(&t);
    let mut out = Parsed {
        no_activity: NO_ACTIVITY.is_match(&t),
        unit: format!("{}{}", if mult == Some(1000.0) { "хил. " } else if mult.is_some() { "" } else { "? " }, if euro { "евро" } else { "лв." }),
        ..Default::default()
    };
    for (rx, skip) in [(&*TOTAL_INCOME, true), (&*NET_SALES, false)] {
        if let Some(m) = rx.find_iter(&t).find(|m| after(&t, m.end(), skip).is_some()) {
            let v = after(&t, m.end(), skip);
            out.revenue = v;
            out.evidence.push(line_of(&t, m.start()));
            if let (Some(mult), Some(v)) = (mult, v) {
                let x = v * mult;
                let eur = if euro { x } else { x / BGN };
                out.revenue_eur = format!("{eur:.2}").parse().ok(); // round(…, 2)
            }
            break;
        }
    }
    if let Some(m) = STAFF_COSTS.find(&t) {
        out.staff_costs = after(&t, m.end(), false);
        out.evidence.push(line_of(&t, m.start()));
    }
    for p in STAFF.iter() {
        if let Some(c) = p.captures(&t) {
            if !YEAR.is_match(&c[1]) {
                out.employees = c[1].parse().ok();
                out.evidence.push(line_of(&t, c.get(0).map_or(0, |m| m.start())));
                break;
            }
        }
    }
    if out.no_activity {
        if let Some(m) = NO_ACTIVITY.find(&t) {
            out.evidence.push(line_of(&t, m.start()));
        }
    }
    out
}

fn download(token: &str) -> Result<(String, Vec<u8>)> {
    let (body, disposition) = crate::net::get_with_header(&format!("{DOC}{token}"), Duration::from_secs(120), "content-disposition")?;
    let name = re(r#"filename="?([^";]+)"#).captures(&disposition.unwrap_or_default()).map_or("doc.pdf".into(), |m| m[1].to_string());
    Ok((name, body))
}

/// Сваля последния годишен отчет на фирмата и записва извлечените стойности. None, ако няма отчет.
pub fn fetch(conn: &Connection, uic: &str) -> Result<Option<Parsed>> {
    let data = crate::tr_portal::fetch(uic)?;
    let docs = latest(statements(data.as_ref()));
    if docs.is_empty() {
        return Ok(None);
    }
    let (mut texts, mut notes) = (vec![], vec![]);
    for d in &docs {
        let (name, body) = download(&d.token)?;
        let (text, note) = crate::ocr::extract(&name, &body, MAX_OCR_PAGES, Some("6"))?; // 6: таблица като един блок
        texts.push(text);
        if !note.is_empty() {
            notes.push(format!("{}: {note}", d.title));
        }
    }
    let r = parse(&texts.join("\n"));
    store(conn, &format!("c:{uic}"), &docs[0].year, &r, &docs, &notes.join("; "))?;
    Ok(Some(r))
}

pub fn store(conn: &Connection, cid: &str, year: &str, r: &Parsed, docs: &[Statement], note: &str) -> Result<()> {
    let docs = docs.iter().map(|d| format!("{}\t{}", d.title, d.token)).collect::<Vec<_>>().join("\n");
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    conn.execute(
        "INSERT OR REPLACE INTO financials(company_id, year, revenue, unit, revenue_eur, staff_costs, employees,
           no_activity, evidence, docs, note, fetched) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![cid, year, r.revenue, r.unit, r.revenue_eur, r.staff_costs, r.employees, r.no_activity as i64, r.evidence.join("\n"), docs, note, today],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // същите случаи като test_financial_statement_on_demand в tests/test_core.py
    #[test]
    fn statement_list_and_values() {
        let blk = |y: i32, a: i32, kind: &str| {
            format!("<div><p class='field-text'>Годишен финансов отчет<br/>Година: {y}г.<br /><a href='DocumentAccess/TOK{y}' target='_blank'><i class='x'></i>{kind}</a><br/>Дата на обявяване: 01.07.{a} г. 10:00:00</p></div>")
        };
        let html = blk(2023, 2024, "Годишен финансов отчет") + &blk(2024, 2025, "Годишен финансов отчет") + &blk(2024, 2025, "Одиторски доклад");
        let deeds = json!({"sections": [{"subDeeds": [{"groups": [{"fields": [{"fieldIdent": "10019B", "htmlData": html}]}]}]}]});
        let docs = latest(statements(Some(&deeds)));
        assert_eq!(docs.iter().map(|d| (d.year.as_str(), d.token.as_str())).collect::<Vec<_>>(), [("2024", "TOK2024")]);
        let text = "ОТЧЕТ ЗА ПРИХОДИТЕ И РАЗХОДИТЕ (хил. лв.)\n4. Разходи за персо-\nнала 0\nОбщо разходи: Общо приходи:\n3+4 + 5 +6 814 1+2 1516\n";
        let r = parse(text);
        assert_eq!((r.revenue, r.staff_costs, r.unit.as_str()), (Some(1516.0), Some(0.0), "хил. лв."));
        assert_eq!(r.revenue_eur.map(f64::round), Some(775118.0));
        assert_eq!(parse("Средносписъчен брой на персонала: 2 души").employees, Some(2));
        assert!(parse("Декларация по чл. 38, ал. 9, т. 2 от Закона за счетоводството").no_activity);
        assert_eq!(number("1.234.567"), Some(1234567.0));
        assert_eq!(number("12 345,5"), Some(12345.5));
    }
}

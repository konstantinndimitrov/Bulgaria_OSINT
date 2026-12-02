//! Първичните източници: от текста в колона `source` до име, връзка към записа и дата на данните.
use bgosint_core::Row;
use bgosint_core::util::s;
use chrono::NaiveDate;
use serde_json::{json, Value as J};

/// (начало на `source`, име, ключ в meta с датата на последното внасяне, начална страница, пряка връзка).
/// В пряката връзка {eik} е ЕИК на фирмата, {id} – втората дума на `source`; ако липсва, се показва началната страница.
const SOURCES: &[(&str, &str, &str, &str, &str)] = &[
    ("ТР портал", "ТР портал", "", "https://portal.registryagency.bg/", "https://portal.registryagency.bg/CR/Reports/ActiveConditionTabResult?uic={eik}"),
    ("ТР", "ТР", "tr_last_file", "https://portal.registryagency.bg/", "https://portal.registryagency.bg/CR/Reports/ActiveConditionTabResult?uic={eik}"),
    ("TED", "TED", "ted_last", "https://ted.europa.eu/", "https://ted.europa.eu/en/notice/-/detail/{id}"),
    ("ЦАИС ЕОП", "ЦАИС ЕОП", "eop_last", "https://app.eop.bg/today", ""),
    ("РОП", "РОП (АОП)", "", "https://www.aop.bg/", ""),
    ("ИСУН", "ИСУН 2020", "isun_last", "https://2020.eufunds.bg/bg/0/0/OpenData", ""),
    ("Kohesio", "Kohesio", "eufunds_last", "https://kohesio.ec.europa.eu/", ""),
    ("ЕРИК", "ЕРИК, Сметна палата", "donations_last", "https://erik.bulnao.government.bg/", ""),
    ("ЦИК", "ЦИК", "cik_last", "https://results.cik.bg/mi2023/", ""),
    ("КПК", "КПК, декларации", "", "https://register.cacbg.bg/", ""),
    ("parliament.bg", "Народно събрание", "parliament_last", "https://www.parliament.bg", ""),
    ("OpenSanctions bg_parliament", "OpenSanctions: НС", "opensanctions_last", "https://www.opensanctions.org/datasets/bg_parliament/", ""),
    ("OpenSanctions bg_jud_declarations", "OpenSanctions: магистрати", "opensanctions_last", "https://www.opensanctions.org/datasets/bg_jud_declarations/", ""),
    ("OpenSanctions bg_mft_national", "OpenSanctions: тероризъм", "opensanctions_last", "https://www.opensanctions.org/datasets/bg_mft_national/", ""),
    ("OpenSanctions", "OpenSanctions: санкции", "opensanctions_last", "https://www.opensanctions.org/datasets/sanctions/", ""),
    ("ICIJ", "ICIJ Offshore Leaks", "icij_last", "https://offshoreleaks.icij.org/", ""),
    ("ДФ", "ДФ „Земеделие“", "subsidies_last", "https://seu.dfz.bg/seu/f?p=727:8110", ""),
    ("анализ на имената", "Анализ на имената (≈)", "", "", ""),
];

/// Първата дата във вида ГГГГ-ММ-ДД в текста.
fn date_in(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c == ',').find(|t| NaiveDate::parse_from_str(t, "%Y-%m-%d").is_ok()).map(String::from)
}

/// Име, връзка, дата и подсказка за един запис; `eik` е ЕИК на фирмата, за чийто запис става дума ("" ако няма).
pub fn info(source: &str, eik: &str, meta: &Row) -> J {
    let Some(&(_, name, key, home, deep)) = SOURCES.iter().find(|x| source == x.0 || source.starts_with(&format!("{} ", x.0)) || source.starts_with(&format!("{},", x.0)) || source.starts_with(&format!("{}:", x.0))) else {
        return json!({"name": source, "url": "", "date": null, "tip": ""});
    };
    let id = source.split_whitespace().nth(1).filter(|t| t.contains('-') && t.chars().next().is_some_and(|c| c.is_ascii_digit())).unwrap_or("");
    let deep_ok = !deep.is_empty() && (!deep.contains("{eik}") || !eik.is_empty()) && (!deep.contains("{id}") || !id.is_empty());
    let url = if deep_ok { deep.replace("{eik}", eik).replace("{id}", id) } else { home.to_string() };
    let date = date_in(source).or_else(|| s(meta, key).to_string().into()).filter(|d| !d.is_empty());
    let tip = match (url.is_empty(), deep_ok) {
        (true, _) => format!("{source}. Няма връзка към първичен източник, защото записът е изведен от други записи."),
        (_, true) => format!("{source}. Връзката води към записа в първичния източник."),
        _ => format!("{source}. Връзката води към началната страница, защото регистърът няма постоянна връзка към този запис."),
    };
    json!({"name": name, "url": url, "date": date, "tip": tip})
}

/// Слага `si` на всеки запис от списъка; `eik` взема ЕИК на фирмата от записа.
pub fn annotate(list: &mut J, meta: &Row, eik: impl Fn(&Row) -> String) {
    for r in list.as_array_mut().into_iter().flatten().filter_map(J::as_object_mut) {
        let i = info(&s(r, "source"), &eik(r), meta);
        r.insert("si".into(), i);
    }
}

/// ЕИК от идентификатор вида c:123456789, иначе "".
pub fn eik_of(id: &str) -> String {
    id.strip_prefix("c:").unwrap_or("").to_string()
}

/// Свежест по източници: последно обновяване, възраст в дни, остарял (над 30 дни).
pub fn freshness(meta: &Row, today: NaiveDate) -> Vec<J> {
    let mut seen = std::collections::HashSet::new();
    SOURCES
        .iter()
        .filter(|x| !x.2.is_empty() && seen.insert(x.2))
        .filter_map(|&(_, name, key, home, _)| {
            let last = s(meta, key).to_string();
            let age = NaiveDate::parse_from_str(&last, "%Y-%m-%d").ok().map(|d| (today - d).num_days());
            Some(json!({"name": name, "last": last, "age": age, "stale": age.is_none_or(|a| a > 30), "url": home}))
        })
        .collect()
}

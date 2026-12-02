//! Имена и константи, общи за анализа и шаблоните (analysis.FLAG_NAMES, match.LEVELS, graph.GROUPS...).
use std::sync::LazyLock;

use serde_json::Value;

/// labels.json е изнесен от Python модулите (FLAG_NAMES, STATUSES, CLAIM_STATUSES, SOURCE_KINDS, STORIES,
/// EVIDENCE, LEVELS, GROUPS), за да са едни и същи в двете версии до превключването.
pub static LABELS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("labels.json")).expect("labels.json е валиден JSON"));

pub const MATCH_ROLE: &str = "≈ възможно същото лице";
pub const CONTRACT_ROLE: &str = "изпълнител по поръчка";
/// match.STRONG: флаговете и следите ползват само „потвърдено“ и „много вероятно“
pub const STRONG: f64 = 90.0;
/// ingest_tr.OWNER_ROLES
pub const OWNER_ROLES: &[&str] =
    &["съдружник", "едноличен собственик", "действителен собственик", "едноличен търговец", "неограничено отговорен съдружник", "придобил дял"];
/// declarations.ROLES["11"]
pub const KPK_MOVED: &str = "прехвърлени дялове (КПК)";

/// analysis.OFFSHORE_COUNTRIES
pub const OFFSHORE_COUNTRIES: &[&str] = &[
    "БРИТАНСКИ ВИРДЖИНСКИ ОСТРОВИ", "СЕЙШЕЛСКИ ОСТРОВИ", "БЕЛИЗ", "ПАНАМА", "МАРШАЛОВИ ОСТРОВИ", "КАЙМАНОВИ ОСТРОВИ",
    "БАХАМСКИ ОСТРОВИ", "НЕВИС", "СЕНТ КИТС И НЕВИС", "ГИБРАЛТАР", "ОСТРОВ МАН", "ДЖЪРСИ", "ГЪРНЗИ", "ЛИХТЕНЩАЙН",
    "МОНАКО", "АНДОРА", "БЕРМУДСКИ ОСТРОВИ", "ВАНУАТУ", "САМОА", "ОАЕ", "ОБЕДИНЕНИ АРАБСКИ ЕМИРСТВА",
];
/// declarations.ROLES
pub const KPK_ROLES: &[&str] = &["декларирани дялове (КПК)", "декларирани акции (КПК)", "прехвърлени дялове (КПК)"];

pub fn flag_name(code: &str) -> String {
    LABELS["FLAG_NAMES"].get(code).and_then(Value::as_str).unwrap_or(code).to_string()
}

/// Колко сигурна е връзката: (клас, етикет, основание). Без ≈ в ролята връзката е по регистров номер (ЕИК) или документ;
/// ≈ е по име: основанието е в бележката („ниво: ✓ същото име; ✓ същия град…“), без бележка – само името.
pub fn link_cert(role: &str, conf: Option<f64>, note: &str) -> (&'static str, &'static str, String) {
    if !role.starts_with('≈') {
        return ("exact", "точно", "по регистров номер (ЕИК) или документ".into());
    }
    let c = conf.unwrap_or(0.0);
    let basis = note.split_once(": ").map_or(note, |x| x.1).trim();
    let basis = if basis.is_empty() { "само име: няма друг признак за сравнение".to_string() } else { basis.to_string() };
    if c >= 100.0 {
        ("confirmed", "точно (потвърдено)", format!("потвърдено от журналист или документ. {basis}"))
    } else if c >= STRONG {
        ("high", "≈ висока", basis)
    } else if c >= 40.0 {
        ("mid", "≈ средна", basis)
    } else {
        ("low", "≈ ниска", basis)
    }
}

/// match.level_name
pub fn level_name(c: f64) -> &'static str {
    if c >= 100.0 {
        "потвърдено"
    } else if c >= STRONG {
        "много вероятно"
    } else if c >= 40.0 {
        "възможно"
    } else if c > 0.0 {
        "съмнително"
    } else {
        "различни лица"
    }
}

#[cfg(test)]
mod cert_tests {
    use super::link_cert;

    #[test]
    fn link_cert_levels() {
        assert_eq!(link_cert("управител", None, "").0, "exact");
        let (k, l, b) = link_cert("≈ възможно същото лице", Some(60.0), "възможно: ✓ същото име; ✓ същия град");
        assert_eq!((k, l), ("mid", "≈ средна"));
        assert_eq!(b, "✓ същото име; ✓ същия град");
        assert_eq!(link_cert("≈ възможно същото лице", Some(30.0), "").2, "само име: няма друг признак за сравнение");
        assert_eq!(link_cert("≈ възможно същото лице", Some(90.0), "x").0, "high");
        assert_eq!(link_cert("≈ възможно същото лице", Some(100.0), "").0, "confirmed");
    }
}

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

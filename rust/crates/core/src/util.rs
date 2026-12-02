//! Достъп до полетата на ред и форматиране като в Python версията.
use serde_json::Value;

use crate::Row;

/// Текстово поле ('' ако липсва или е NULL).
pub fn s<'a>(r: &'a Row, k: &str) -> &'a str {
    r.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Числово поле (0 ако липсва или е NULL), като `v or 0` в Python.
pub fn f(r: &Row, k: &str) -> f64 {
    r.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

pub fn is_null(r: &Row, k: &str) -> bool {
    r.get(k).is_none_or(Value::is_null)
}

/// Стойност, вмъкната в f-string в Python: None -> „None“, 5.0 -> „5.0“.
pub fn py(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.is_f64() => {
            let x = n.as_f64().unwrap_or(0.0);
            if x.fract() == 0.0 && x.abs() < 1e16 { format!("{x:.1}") } else { x.to_string() }
        }
        Some(v) => v.to_string(),
    }
}

/// f"{v or 0:,.0f}" с интервал вместо запетая: 1234567.5 -> „1 234 568“
pub fn money(v: f64) -> String {
    let s = format!("{v:.0}");
    let (sign, digits) = s.strip_prefix('-').map_or(("", s.as_str()), |d| ("-", d));
    let mut out = String::from(sign);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// f"{v:,.0f}": 1234567.5 -> „1,234,568“ (със запетаи, както в подробностите на флаговете)
pub fn commas(v: f64) -> String {
    money(v).replace(' ', ",")
}

/// Първите n знака (не байта).
pub fn take(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn python_formatting() {
        assert_eq!(money(1234567.4), "1 234 567");
        assert_eq!(money(-1000.0), "-1 000");
        assert_eq!(money(2.5), "2"); // закръгляне към четно, като в Python
        assert_eq!(py(Some(&json!(5.0))), "5.0");
        assert_eq!(py(Some(&json!(5))), "5");
        assert_eq!(py(Some(&json!(1234.25))), "1234.25");
        assert_eq!(py(None), "None");
        assert_eq!(take("дарк", 2), "да");
    }
}

/// Препратка в текст на флаг: `[[id|име]]` (запетаята се маха, защото подробностите се делят по нея); `ring:N` е обръч.
pub fn link(id: &str, name: &str) -> String {
    format!("[[{id}|{}]]", name.replace(['|', ',', '[', ']'], " "))
}

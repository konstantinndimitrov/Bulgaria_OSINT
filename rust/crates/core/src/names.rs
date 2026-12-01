//! Нормализиране на имена 1:1 с bgosint/db.py (norm, translit, core_name, search_text).

const PUNCT: &[char] = &['"', '\'', '„', '“', '”', '«', '»', '`', '.', ',', ';', ':', '(', ')', '-', '–', '—', '/', '\\'];

pub const LEGAL_SUFFIXES: &[&str] =
    &["еоод", "оод", "ад", "еад", "ет", "дззд", "кд", "сд", "кда", "ltd", "llc", "gmbh", "sa", "srl", "spa"];

/// Малки букви, без кавички и пунктуация, единични интервали.
pub fn norm(s: &str) -> String {
    let lower: String = s.to_lowercase().chars().map(|c| if PUNCT.contains(&c) { ' ' } else { c }).collect();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn lat(c: char) -> Option<&'static str> {
    Some(match c {
        'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'е' => "e", 'ж' => "zh", 'з' => "z",
        'и' => "i", 'й' => "y", 'к' => "k", 'л' => "l", 'м' => "m", 'н' => "n", 'о' => "o", 'п' => "p",
        'р' => "r", 'с' => "s", 'т' => "t", 'у' => "u", 'ф' => "f", 'х' => "h", 'ц' => "ts", 'ч' => "ch",
        'ш' => "sh", 'щ' => "sht", 'ъ' => "a", 'ь' => "y", 'ю' => "yu", 'я' => "ya",
        _ => return None,
    })
}

/// Официална транслитерация (Закон за транслитерацията), малки букви.
pub fn translit(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        match lat(c) {
            Some(l) => out.push_str(l),
            None => out.push(c),
        }
    }
    out
}

/// Име без правната форма: „СОФАРМА ТРЕЙДИНГ АД“ и „СОФАРМА ТРЕЙДИНГ“ съвпадат.
pub fn core_name(s: &str) -> String {
    norm(s).split(' ').filter(|w| !w.is_empty() && !LEGAL_SUFFIXES.contains(w)).collect::<Vec<_>>().join(" ")
}

pub fn search_text(name: &str) -> String {
    let n = norm(name);
    format!("{n} {}", translit(&n))
}

#[cfg(test)]
mod tests {
    use super::*;

    // стойностите са изведени от Python версията
    #[test]
    fn same_as_python() {
        for (s, n, t, c) in [
            ("„ДАРК ФОРЕСТ“ ЕООД", "дарк форест еоод", "dark forest eood", "дарк форест"),
            ("Иван   Петров-Щерев", "иван петров щерев", "ivan petrov shterev", "иван петров щерев"),
            ("ДИМИТРОВ ШОП ООД", "димитров шоп оод", "dimitrov shop ood", "димитров шоп"),
            ("Ёлка Юлия", "ёлка юлия", "ёlka yuliya", "ёлка юлия"),
        ] {
            assert_eq!(norm(s), n);
            assert_eq!(translit(&norm(s)), t);
            assert_eq!(core_name(s), c);
            assert_eq!(search_text(s), format!("{n} {t}"));
        }
    }
}

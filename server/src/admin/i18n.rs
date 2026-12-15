//! Русские формы слов, даты и числа так, как их показывала админка Django (локаль ru).

use chrono::NaiveDate;

use crate::time::{self, Moment};
use crate::web::templates::django_format;

/// Номер формы множественного числа для русского (nplurals=4, как в каталогах Django).
pub fn plural(n: u64) -> usize {
    let (n10, n100) = (n % 10, n % 100);
    if n10 == 1 && n100 != 11 {
        0
    } else if (2..=4).contains(&n10) && !(12..=14).contains(&n100) {
        1
    } else if n10 == 0 || (5..=9).contains(&n10) || (11..=14).contains(&n100) {
        2
    } else {
        3
    }
}

/// Форма по числу: pick(5, ["результат", "результата", "результатов", "результатов"]).
pub fn pick(n: u64, forms: [&str; 4]) -> &str {
    forms[plural(n)]
}

/// get_text_list: «А, Б и В».
pub fn text_list(items: &[String], last: &str) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., tail] => format!("{} {last} {tail}", head.join(", ")),
    }
}

/// DATETIME_FORMAT локали ru в поясе Ташкента: «14 декабря 2026 г. 15:49».
pub fn datetime(moment: Moment) -> String {
    django_format(&time::local(moment).naive_local(), "j E Y г. G:i")
}

/// DATE_FORMAT локали ru: «14 декабря 2026 г.».
pub fn date(day: NaiveDate) -> String {
    django_format(&day.and_time(chrono::NaiveTime::MIN), "j E Y г.")
}

/// Время из JSON-строки базы для показа.
pub fn datetime_text(value: &str) -> String {
    match time::parse_aware(value) {
        Some(moment) => datetime(moment),
        None => value.to_string(),
    }
}

pub fn date_text(value: &str) -> String {
    match NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        Ok(day) => date(day),
        Err(_) => value.to_string(),
    }
}

/// number_format без разделителя разрядов: «15000,00».
pub fn decimal(value: &str) -> String {
    value.replacen('.', ",", 1)
}

/// Экранирование HTML для текстов, которые вставляются в разметку вручную.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

/// str(obj)[:n] по символам, как срез строки в Python.
pub fn truncate_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// truncatewords: не больше n слов, иначе многоточие.
pub fn truncate_words(text: &str, n: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() <= n { text.to_string() } else { format!("{} …", words[..n].join(" ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_plurals_match_django_catalogs() {
        let forms = ["результат", "результата", "результатов", "результатов"];
        assert_eq!(pick(1, forms), "результат");
        assert_eq!(pick(2, forms), "результата");
        assert_eq!(pick(5, forms), "результатов");
        assert_eq!(pick(11, forms), "результатов");
        assert_eq!(pick(21, forms), "результат");
        assert_eq!(pick(22, forms), "результата");
        assert_eq!(pick(112, forms), "результатов");
    }

    #[test]
    fn lists_and_dates() {
        assert_eq!(text_list(&["Название".into(), "Телефон".into()], "и"), "Название и Телефон");
        assert_eq!(text_list(&["А".into(), "Б".into(), "В".into()], "и"), "А, Б и В");
        assert_eq!(datetime_text("2026-12-14T10:49:00+00:00"), "14 декабря 2026 г. 15:49");
        assert_eq!(date_text("1990-02-01"), "1 февраля 1990 г.");
        assert_eq!(decimal("15000.00"), "15000,00");
        assert_eq!(truncate_words("a b c", 2), "a b …");
    }
}

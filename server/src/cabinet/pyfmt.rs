//! Форматы Python и Django, которые видны снаружи: экранирование HTML, кодирование адресов,
//! json.dumps, csv.writer, date.fromisoformat, проверка адреса возврата после входа.
//!
//! Кабинет повторяет их буквально, чтобы страницы, CSV и JSON совпадали с прежними байт в байт.

use chrono::{NaiveDate, Weekday};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;

/// django.utils.html.escape: & < > " ' (косая черта не трогается, в отличие от MiniJinja).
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

/// Всегда безопасные знаки urllib.parse.quote: буквы, цифры и `_.-~`.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'_').remove(b'.').remove(b'-').remove(b'~');
const UNRESERVED_SLASH: &AsciiSet = &UNRESERVED.remove(b'/');

/// urllib.parse.quote(text, safe="/").
pub fn quote_path(text: &str) -> String {
    utf8_percent_encode(text, UNRESERVED_SLASH).to_string()
}

/// urllib.parse.quote_plus(text): пробел как «+», остальное как quote(safe="").
pub fn quote_plus(text: &str) -> String {
    text.split(' ').map(|part| utf8_percent_encode(part, UNRESERVED).to_string()).collect::<Vec<_>>().join("+")
}

/// QueryDict.urlencode(): пары в своём порядке через «&».
pub fn urlencode(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&")
}

/// json.dumps(value) с настройками по умолчанию: разделители «, » и «: », всё не-ASCII как \uXXXX.
/// script=true дополнительно заменяет < > & (json_script в Django).
pub fn json_dumps(value: &Value, script: bool) -> String {
    let mut out = String::new();
    write_json(&mut out, value, script);
    out
}

fn write_json(out: &mut String, value: &Value, script: bool) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_json_string(out, text, script),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json(out, item, script);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json_string(out, key, script);
                out.push_str(": ");
                write_json(out, item, script);
            }
            out.push('}');
        }
    }
}

fn write_json_string(out: &mut String, text: &str, script: bool) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '<' if script => out.push_str("\\u003C"),
            '>' if script => out.push_str("\\u003E"),
            '&' if script => out.push_str("\\u0026"),
            ' '..='~' => out.push(ch),
            other => {
                let mut units = [0u16; 2];
                for unit in other.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

/// Строка csv.writer(delimiter=";") с QUOTE_MINIMAL и концом строки \r\n.
pub fn csv_row(cells: &[String]) -> String {
    if cells.len() == 1 && cells[0].is_empty() {
        // Единственное пустое поле Python пишет в кавычках, иначе строка была бы пустой.
        return "\"\"\r\n".into();
    }
    let mut line = cells
        .iter()
        .map(
            |cell| {
                if cell.contains([';', '"', '\r', '\n']) { format!("\"{}\"", cell.replace('"', "\"\"")) } else { cell.clone() }
            },
        )
        .collect::<Vec<_>>()
        .join(";");
    line.push_str("\r\n");
    line
}

/// Ячейка, которую Excel выполнил бы как формулу, получает апостроф впереди (csv_text в Django).
pub fn csv_text(value: &str) -> String {
    match value.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{value}"),
        _ => value.to_string(),
    }
}

/// date.fromisoformat из Python 3.13: YYYY-MM-DD, YYYYMMDD и недели ISO (YYYY-Www-D, YYYYWwwD,
/// YYYY-Www, YYYYWww). Разбор буквальный, как в CPython, включая его снисходительность
/// к лишним знакам в конце строки длиной 10.
pub fn fromisoformat(text: &str) -> Option<NaiveDate> {
    let b = text.as_bytes();
    if !matches!(b.len(), 7 | 8 | 10) {
        return None;
    }
    let digits = |at: usize, n: usize| -> Option<u32> {
        let slice = b.get(at..at + n)?;
        if slice.iter().all(u8::is_ascii_digit) { std::str::from_utf8(slice).ok()?.parse().ok() } else { None }
    };
    let year = digits(0, 4)?;
    let mut p = 4;
    let separator = b.get(p) == Some(&b'-');
    if separator {
        p += 1;
    }
    if b.get(p) == Some(&b'W') {
        p += 1;
        let week = digits(p, 2)?;
        p += 2;
        let day = if p < b.len() {
            if separator {
                if b.get(p) != Some(&b'-') {
                    return None;
                }
                p += 1;
            }
            digits(p, 1)?
        } else {
            1
        };
        let weekday = match day {
            1 => Weekday::Mon,
            2 => Weekday::Tue,
            3 => Weekday::Wed,
            4 => Weekday::Thu,
            5 => Weekday::Fri,
            6 => Weekday::Sat,
            7 => Weekday::Sun,
            _ => return None,
        };
        if year == 0 {
            return None;
        }
        return NaiveDate::from_isoywd_opt(year as i32, week, weekday);
    }
    let month = digits(p, 2)?;
    p += 2;
    if separator {
        if b.get(p) != Some(&b'-') {
            return None;
        }
        p += 1;
    }
    let day = digits(p, 2)?;
    if year == 0 {
        return None;
    }
    NaiveDate::from_ymd_opt(year as i32, month, day)
}

/// Управляющие и служебные знаки (категория C в Unicode), с которых не может начинаться адрес.
fn is_other(ch: char) -> bool {
    ch.is_control()
        || matches!(ch as u32,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E | 0x200B..=0x200F
            | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB
            | 0xE000..=0xF8FF | 0xF0000..=0x10FFFF)
}

/// urlsplit(): схема и хост (netloc) адреса.
fn split_url(url: &str) -> Option<(String, String)> {
    // urlsplit убирает ведущие управляющие знаки и пробелы, а табуляцию и переводы строк везде.
    let cleaned: String =
        url.trim_start_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut rest = cleaned.as_str();
    let mut scheme = String::new();
    if let Some(i) = rest.find(':')
        && i > 0
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest[..i].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        scheme = rest[..i].to_ascii_lowercase();
        rest = &rest[i + 1..];
    }
    let mut netloc = String::new();
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = after[..end].to_string();
        if netloc.contains('[') != netloc.contains(']') {
            // Неверный адрес IPv6: urlsplit бросает ValueError.
            return None;
        }
    }
    Some((scheme, netloc))
}

fn allowed_once(url: &str, host: &str, https: bool) -> bool {
    if url.starts_with("///") {
        return false;
    }
    let Some((scheme, netloc)) = split_url(url) else { return false };
    if netloc.is_empty() && !scheme.is_empty() {
        return false;
    }
    if url.chars().next().is_some_and(is_other) {
        return false;
    }
    let scheme = if scheme.is_empty() && !netloc.is_empty() { "http".to_string() } else { scheme };
    let valid = if https { scheme == "https" } else { scheme == "http" || scheme == "https" };
    (netloc.is_empty() || netloc == host) && (scheme.is_empty() || valid)
}

/// url_has_allowed_host_and_scheme(url, allowed_hosts={host}, require_https=https).
pub fn is_safe_redirect(url: &str, host: &str, https: bool) -> bool {
    let url = crate::domain::py::strip(url);
    if url.is_empty() {
        return false;
    }
    allowed_once(url, host, https) && allowed_once(&url.replace('\\', "/"), host, https)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quoting_like_urllib() {
        assert_eq!(quote_path("/stock/?a=1&b=2"), "/stock/%3Fa%3D1%26b%3D2");
        assert_eq!(quote_path("/чай/"), "/%D1%87%D0%B0%D0%B9/");
        assert_eq!(quote_plus("a b*~"), "a+b%2A~");
        assert_eq!(urlencode(&[("q".into(), "чай 1".into()), ("page".into(), "2".into())]), "q=%D1%87%D0%B0%D0%B9+1&page=2");
    }

    #[test]
    fn json_like_python() {
        let value = json!([{"product": "5", "qty": "1,5", "cost": null}, {"name": "Чай <b>&", "whole": true, "n": 3}]);
        assert_eq!(
            json_dumps(&value, false),
            r#"[{"product": "5", "qty": "1,5", "cost": null}, {"name": "\u0427\u0430\u0439 <b>&", "whole": true, "n": 3}]"#
        );
        assert_eq!(json_dumps(&json!("<a>&\u{1F600}\u{7f}"), true), r#""\u003Ca\u003E\u0026\ud83d\ude00\u007f""#);
        assert_eq!(json_dumps(&json!({"products": []}), false), r#"{"products": []}"#);
    }

    #[test]
    fn csv_like_python() {
        let row = ["a;b", "a\"b", "a\nb", "a\rb", " lead", "trail ", "", "x", "'=1", "=1+1", "tab\tx", "a,b"];
        let row: Vec<String> = row.iter().map(|s| s.to_string()).collect();
        assert_eq!(csv_row(&row), "\"a;b\";\"a\"\"b\";\"a\nb\";\"a\rb\"; lead;trail ;;x;'=1;=1+1;tab\tx;a,b\r\n");
        assert_eq!(csv_row(&["".to_string()]), "\"\"\r\n");
        assert_eq!(csv_row(&["".to_string(), "".to_string()]), ";\r\n");
        assert_eq!(csv_text("=1+1"), "'=1+1");
        assert_eq!(csv_text("-5"), "'-5");
        assert_eq!(csv_text("Чай"), "Чай");
        assert_eq!(csv_text(""), "");
    }

    #[test]
    fn dates_like_python_313() {
        let ok = |s: &str, want: &str| assert_eq!(fromisoformat(s).map(|d| d.to_string()).as_deref(), Some(want), "{s}");
        ok("2026-12-01", "2026-12-01");
        ok("20261201", "2026-12-01");
        ok("2026-W49-1", "2026-11-30");
        ok("2026W491", "2026-11-30");
        ok("2026-W49", "2026-11-30");
        ok("2026W49", "2026-11-30");
        ok("2026-W53-1", "2026-12-28");
        ok("0001-01-01", "0001-01-01");
        ok("2026120199", "2026-12-01");
        ok("2026W49123", "2026-11-30");
        for bad in [
            "2026-12",
            "2026-1-1",
            " 2026-12-01",
            "2026-12-01 ",
            "2026-12-01T00:00",
            "2026-02-30",
            "0000-01-01",
            "2026-W00-1",
            "2026-W01-0",
            "2026-W01-8",
            "2026–12–01",
            "2026-12-1",
            "+2026-12-01",
            "2026W4912",
            "2026-W491",
            "2026-W49-x",
            "2025-W53-1",
            "2025W53",
            "2026-1201",
            "202612-01",
            "2026W49-1",
            "",
        ] {
            assert_eq!(fromisoformat(bad), None, "{bad}");
        }
    }

    #[test]
    fn redirects_like_django() {
        let safe = |url: &str| is_safe_redirect(url, "testserver", false);
        assert!(safe("/stock/"));
        assert!(safe("/stock/?a=1&b=2"));
        assert!(safe("http://testserver/goods/"));
        assert!(safe(" /stock/ "));
        assert!(!safe("https://evil.com/"));
        assert!(!safe("//evil.com"));
        assert!(!safe("///evil.com"));
        assert!(!safe("/\\evil.com"));
        assert!(!safe("\\\\evil.com"));
        assert!(!safe("/\t/evil.com"));
        assert!(!safe("javascript:alert(1)"));
        assert!(!safe("http:///evil.com"));
        assert!(!safe(""));
        assert!(!safe("\u{1}/stock/"));
        assert!(!is_safe_redirect("http://testserver/x", "testserver", true));
        assert!(is_safe_redirect("https://testserver/x", "testserver", true));
    }
}

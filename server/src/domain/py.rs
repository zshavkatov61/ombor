//! Встроенные функции Python для значений из JSON и форм: str(), int(), UUID(), strip(), срезы,
//! истинность.
//!
//! Django принимал данные касс как есть и приводил их этими функциями. Кассы и кабинет живут
//! с их правилами (включая странные: int(True) == 1, UUID с дефисами где угодно), поэтому они
//! повторены здесь, а не заменены похожими функциями Rust.

use serde_json::{Map, Number, Value};
use uuid::Uuid;

static NULL: Value = Value::Null;

/// dict.get(key): отсутствующий ключ даёт None, как в Python.
pub fn get<'a>(map: &'a Map<String, Value>, key: &str) -> &'a Value {
    map.get(key).unwrap_or(&NULL)
}

/// bool(value).
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|f| f != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// str.isspace(): пробелы Unicode и ещё разделители \x1c–\x1f.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// str.strip() без аргументов.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// text[:n]: Python режет по символам, а не по байтам.
pub fn cut(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// str(value) для значения из JSON: строка как есть, остальное как repr().
pub fn str_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => repr(other),
    }
}

/// repr(value): None, True, числа, строки в кавычках, списки и словари.
///
/// Порядок ключей словаря тот, что хранит serde_json::Map.
pub fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(number) => number_repr(number),
        Value::String(text) => string_repr(text),
        Value::Array(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => {
            let pairs: Vec<String> = map.iter().map(|(key, value)| format!("{}: {}", string_repr(key), repr(value))).collect();
            format!("{{{}}}", pairs.join(", "))
        }
    }
}

fn number_repr(number: &Number) -> String {
    if number.is_i64() || number.is_u64() {
        return number.to_string();
    }
    number.as_f64().map(float_repr).unwrap_or_else(|| number.to_string())
}

/// repr(float): кратчайшие цифры, которые читаются обратно в то же число; без порядка,
/// если точка в пределах 16 знаков (1e+16, 1e-05, 0.0001, 100.0).
pub fn float_repr(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    if !value.is_finite() {
        return if value.is_nan() {
            "nan".into()
        } else if value > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    // Rust печатает {:e} тоже кратчайшими цифрами: 1.2345e3, 5e-324.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((scientific.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    // Позиция точки относительно первой цифры.
    let point = exponent + 1;
    let sign = if value < 0.0 { "-" } else { "" };
    let body = if (-3..=0).contains(&point) {
        format!("0.{}{}", "0".repeat(point.unsigned_abs() as usize), digits)
    } else if (1..=16).contains(&point) {
        let point = point.unsigned_abs() as usize;
        if point >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point - digits.len()))
        } else {
            format!("{}.{}", &digits[..point], &digits[point..])
        }
    } else {
        let mut text = digits[..1].to_string();
        if digits.len() > 1 {
            text.push('.');
            text.push_str(&digits[1..]);
        }
        format!("{text}e{}{:02}", if exponent < 0 { '-' } else { '+' }, exponent.abs())
    };
    format!("{sign}{body}")
}

/// repr(str): одинарные кавычки, двойные — если внутри есть только одинарные.
fn string_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if !printable(c) => {
                let code = c as u32;
                if code < 0x100 {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code < 0x10000 {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// str.isprintable() для одного знака: управляющие, форматные, разделители (кроме пробела)
/// и частные знаки Python экранирует.
fn printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    !matches!(c as u32,
        0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD
        | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F
        | 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD
        | 0xFDD0..=0xFDEF | 0xFFFE..=0xFFFF)
}

/// Целое из строки, как int(text, base) для оснований 10 и 16: пробелы по краям, знак,
/// префикс 0x для 16, одиночные подчёркивания между цифрами. Возвращает знак и модуль;
/// модуль больше u128 насыщается (такого id всё равно нет).
pub fn parse_int(text: &str, radix: u32) -> Option<(bool, u128)> {
    // int() отбрасывает пробелы Unicode, но не \x1c–\x1f: это ровно char::is_whitespace.
    let text = text.trim_matches(char::is_whitespace);
    let (negative, mut rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if radix == 16
        && let Some(after) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"))
    {
        // После префикса Python разрешает одно подчёркивание: 0x_ff.
        rest = after.strip_prefix('_').unwrap_or(after);
    }
    let mut value: u128 = 0;
    let mut any = false;
    let mut after_underscore = false;
    for c in rest.chars() {
        if c == '_' {
            if !any || after_underscore {
                return None;
            }
            after_underscore = true;
            continue;
        }
        let digit = c.to_digit(radix)?;
        value = value.saturating_mul(u128::from(radix)).saturating_add(u128::from(digit));
        any = true;
        after_underscore = false;
    }
    if !any || after_underscore {
        return None;
    }
    Some((negative, value))
}

/// int(value) для значения из JSON. None — ValueError или TypeError у Python.
/// Целые, которые не помещаются в i64, насыщаются: такого товара в базе нет.
pub fn int_of(value: &Value) -> Option<i64> {
    let saturate = |negative: bool, magnitude: u128| -> i64 {
        if negative {
            i64::try_from(magnitude).map(|v| -v).unwrap_or(i64::MIN)
        } else {
            i64::try_from(magnitude).unwrap_or(i64::MAX)
        }
    };
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => {
            if let Some(v) = number.as_i64() {
                Some(v)
            } else if number.is_u64() {
                Some(i64::MAX)
            } else {
                // int(1.9) == 1: дробная часть отбрасывается, as насыщает огромные значения.
                number.as_f64().map(|f| f.trunc() as i64)
            }
        }
        Value::String(text) => parse_int(text, 10).map(|(negative, magnitude)| saturate(negative, magnitude)),
        _ => None,
    }
}

/// uuid.UUID(text): «urn:» и «uuid:» где угодно, фигурные скобки по краям и любые дефисы
/// убираются, остаётся 32 знака для int(text, 16).
pub fn uuid_of(text: &str) -> Option<Uuid> {
    let text = text.replace("urn:", "").replace("uuid:", "");
    let text = text.trim_matches(|c| c == '{' || c == '}').replace('-', "");
    if text.chars().count() != 32 {
        return None;
    }
    // Минуса здесь уже нет (убран вместе с дефисами), 32 шестнадцатеричные цифры помещаются в u128.
    parse_int(&text, 16).map(|(_, value)| Uuid::from_u128(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn str_like_python() {
        // Ожидания сняты с Python 3.13 в контейнере Django.
        assert_eq!(str_of(&json!(null)), "None");
        assert_eq!(str_of(&json!(true)), "True");
        assert_eq!(str_of(&json!(false)), "False");
        assert_eq!(str_of(&json!(12)), "12");
        assert_eq!(str_of(&json!(-7)), "-7");
        assert_eq!(str_of(&json!("текст")), "текст");
        let floats = [
            (1.0, "1.0"),
            (1.5, "1.5"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (123456789012345.6, "123456789012345.6"),
            (1234567890123456.0, "1234567890123456.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (1e100, "1e+100"),
            (-0.0, "-0.0"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e22, "1e+22"),
            (12345.678, "12345.678"),
            (9999999999999998.0, "9999999999999998.0"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (-2.5, "-2.5"),
        ];
        for (value, expected) in floats {
            assert_eq!(float_repr(value), expected, "{value}");
            assert_eq!(str_of(&json!(value)), expected, "{value}");
        }
        assert_eq!(
            str_of(&json!([1, 2.5, null, true, "x'y", "q\"z", "a'b\"c"])),
            r#"[1, 2.5, None, True, "x'y", 'q"z', 'a\'b"c']"#
        );
        assert_eq!(
            str_of(&json!(["\n", "\t", "\\", "\u{0}", "é", "\u{200b}", "\u{7f}", "\u{80}"])),
            "['\\n', '\\t', '\\\\', '\\x00', 'é', '\\u200b', '\\x7f', '\\x80']"
        );
        assert_eq!(str_of(&json!({"a": {"b": []}})), "{'a': {'b': []}}");
    }

    #[test]
    fn int_like_python() {
        let cases = [
            (json!(" 12 "), Some(12)),
            (json!("+12"), Some(12)),
            (json!("-5"), Some(-5)),
            (json!("1_2"), Some(12)),
            (json!("1__2"), None),
            (json!("_12"), None),
            (json!("12_"), None),
            (json!("12.0"), None),
            (json!(""), None),
            (json!("0x10"), None),
            (json!("\t7\n"), Some(7)),
            (json!("\u{1c}7\u{1f}"), None),
            (json!("\u{2003}7"), Some(7)),
            (json!("\u{a0}7"), Some(7)),
            (json!("1e3"), None),
            (json!(true), Some(1)),
            (json!(false), Some(0)),
            (json!(1.9), Some(1)),
            (json!(-1.9), Some(-1)),
            (json!(null), None),
            (json!([1]), None),
            (json!({"a": 1}), None),
            (json!("00012"), Some(12)),
            (json!("+_1"), None),
            (json!("+ 1"), None),
            (json!("99999999999999999999"), Some(i64::MAX)),
            (json!(18446744073709551615u64), Some(i64::MAX)),
            (json!(1e300), Some(i64::MAX)),
        ];
        for (value, expected) in cases {
            assert_eq!(int_of(&value), expected, "{value}");
        }
    }

    #[test]
    fn uuid_like_python() {
        let u = "12345678-1234-5678-1234-567812345678";
        let plain = u.replace('-', "");
        let cases = [
            (u.to_string(), Some(u)),
            (u.to_uppercase(), Some(u)),
            (format!("{{{u}}}"), Some(u)),
            (format!("urn:uuid:{u}"), Some(u)),
            (plain.clone(), Some(u)),
            (format!(" {}", &plain[1..]), Some("02345678-1234-5678-1234-567812345678")),
            (format!("+{}", &plain[1..]), Some("02345678-1234-5678-1234-567812345678")),
            (format!("0x{}", &plain[2..]), Some("00345678-1234-5678-1234-567812345678")),
            (format!("1234_678{}", &plain[8..]), Some("01234678-1234-5678-1234-567812345678")),
            (format!("--{u}--"), Some(u)),
            (format!("{{{{{u}}}}}"), Some(u)),
            (format!("uuid:{u}"), Some(u)),
            (format!("urn:{u}"), Some(u)),
            ("None".to_string(), None),
            ("12".to_string(), None),
            (format!("{plain} "), None),
            ("ffffffffffffffffffffffffffffffff".to_string(), Some("ffffffff-ffff-ffff-ffff-ffffffffffff")),
            ("0x_fffffffffffffffffffffffffffff".to_string(), Some("000fffff-ffff-ffff-ffff-ffffffffffff")),
            ("g2345678123456781234567812345678".to_string(), None),
        ];
        for (text, expected) in cases {
            assert_eq!(uuid_of(&text).map(|u| u.to_string()), expected.map(str::to_string), "{text}");
        }
    }

    #[test]
    fn strip_cut_and_truth() {
        assert_eq!(strip("\u{1c} текст \u{3000}\n"), "текст");
        assert_eq!(cut("приход", 3), "при");
        assert_eq!(cut("ab", 10), "ab");
        for falsy in [json!(null), json!(false), json!(0), json!(0.0), json!(""), json!([]), json!({})] {
            assert!(!truthy(&falsy), "{falsy}");
        }
        for value in [json!(true), json!(1), json!(-0.5), json!("0"), json!([0]), json!({"a": null})] {
            assert!(truthy(&value), "{value}");
        }
    }
}

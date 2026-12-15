//! Деньги и количества так же, как их считал Python Decimal в Django.
//!
//! Важно для совместимости с кассой: строки вида "16000.00" и "12.500" приходят из базы
//! с тем же числом знаков, что задано в столбце; округление денег банковское (half-even),
//! как Decimal.quantize по умолчанию.

use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;

pub const QTY_DP: u32 = 3;
pub const MONEY_DP: u32 = 2;

pub fn max_qty() -> Decimal {
    Decimal::from(9_999_999)
}

pub fn max_money() -> Decimal {
    Decimal::from(99_999_999_999i64)
}

/// Чем кончился разбор числа.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Parsed {
    Number(Decimal),
    /// Число записано верно, но по модулю больше, чем помещается (больше 10^20).
    TooBig {
        negative: bool,
    },
    /// Знаков после запятой больше, чем помещается, и среди отброшенных есть не нули.
    /// Значение обрезано, для количества это ошибка «больше трёх знаков».
    Inexact(Decimal),
    Invalid,
}

/// str(value) в Python для значения из JSON: строки как есть, числа их записью.
fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Decimal(str(value).replace(",", ".").replace(" ", "").replace("\xa0", "")) и проверка is_finite().
pub fn parse_value(value: &Value) -> Parsed {
    match as_text(value) {
        Some(text) => parse_text(&text),
        None => Parsed::Invalid,
    }
}

pub fn parse_text(text: &str) -> Parsed {
    let cleaned: String = text.replace(',', ".").replace([' ', '\u{a0}'], "");
    parse_python_decimal(cleaned.trim())
}

/// Пределы конструктора decimal.Decimal (maxcontext libmpdec): порядок старшей цифры не
/// больше EMAX, порядок младшей не меньше ETINY. За ними InvalidOperation, в Django «нужно число».
const EMAX: i128 = 999_999_999_999_999_999;
const ETINY: i128 = -1_999_999_999_999_999_997;

/// Строка в формате конструктора decimal.Decimal: знак, цифры с подчёркиваниями между
/// ними, дробная часть, порядок. Infinity и NaN считаются ошибкой (не is_finite).
fn parse_python_decimal(s: &str) -> Parsed {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut negative = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        negative = bytes[i] == b'-';
        i += 1;
    }
    let (int_digits, next) = digits(bytes, i);
    i = next;
    let mut frac_digits = String::new();
    if i < bytes.len() && bytes[i] == b'.' {
        let (frac, next) = digits(bytes, i + 1);
        frac_digits = frac;
        i = next;
    }
    if int_digits.is_empty() && frac_digits.is_empty() {
        return Parsed::Invalid;
    }
    let mut exponent: i128 = 0;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        let mut exp_negative = false;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            exp_negative = bytes[i] == b'-';
            i += 1;
        }
        let (exp_digits, next) = digits(bytes, i);
        if exp_digits.is_empty() {
            return Parsed::Invalid;
        }
        i = next;
        // Порядок длиннее 30 цифр всё равно далеко за пределами Decimal: хватает насыщения.
        let significant = exp_digits.trim_start_matches('0');
        exponent = if significant.len() > 30 { 10i128.pow(30) } else { significant.parse().unwrap_or(0) };
        if exp_negative {
            exponent = -exponent;
        }
    }
    if i != bytes.len() {
        return Parsed::Invalid;
    }
    // Значащие цифры без точки, порядок младшей и старшей из них.
    let all = format!("{int_digits}{frac_digits}");
    let all = all.trim_start_matches('0');
    let last = exponent - frac_digits.len() as i128;
    let adjusted = last + all.len().max(1) as i128 - 1;
    // Проверка раньше нуля: Python не примет и «0e-99999999999999999999».
    if last < ETINY || adjusted > EMAX {
        return Parsed::Invalid;
    }
    if all.is_empty() {
        return Parsed::Number(Decimal::ZERO);
    }
    // Сколько цифр стоит до запятой (ноль и меньше: столько нулей после неё).
    let point = adjusted + 1;
    // Целая часть длиннее 20 цифр: в деньгах и количествах такого не бывает.
    if point > 20 {
        return Parsed::TooBig { negative };
    }
    // Все значащие цифры дальше 28 знаков после запятой: от числа остаётся ноль, а отброшено
    // не ноль. Нули не выписываются: их бывают миллиарды («1e-99999999999»), памяти не хватит.
    if point <= -(Decimal::MAX_SCALE as i128) {
        let mut zero = Decimal::new(0, Decimal::MAX_SCALE);
        zero.set_sign_negative(negative);
        return Parsed::Inexact(zero);
    }
    let (int_part, frac_part) = if point <= 0 {
        (String::new(), format!("{}{}", "0".repeat((-point) as usize), all))
    } else if point as usize >= all.len() {
        (format!("{}{}", all, "0".repeat(point as usize - all.len())), String::new())
    } else {
        (all[..point as usize].to_string(), all[point as usize..].to_string())
    };
    // Не больше 28 значащих цифр: столько точно помещается в Decimal.
    let keep = (Decimal::MAX_SCALE as usize).saturating_sub(int_part.len()).min(frac_part.len());
    let dropped_nonzero = frac_part[keep..].bytes().any(|b| b != b'0');
    let frac_kept = &frac_part[..keep];
    let text = if frac_kept.is_empty() {
        if int_part.is_empty() { "0".to_string() } else { int_part }
    } else {
        format!("{}.{}", if int_part.is_empty() { "0" } else { &int_part }, frac_kept)
    };
    let Ok(mut number) = text.parse::<Decimal>() else {
        return Parsed::Invalid;
    };
    if negative {
        number.set_sign_negative(true);
    }
    if dropped_nonzero { Parsed::Inexact(number) } else { Parsed::Number(number) }
}

/// Цифры с подчёркиваниями только между цифрами, как в Python.
fn digits(bytes: &[u8], start: usize) -> (String, usize) {
    let mut out = String::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => {
                out.push(bytes[i] as char);
                i += 1;
            }
            b'_' if !out.is_empty() && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() => i += 1,
            _ => break,
        }
    }
    (out, i)
}

/// Decimal.quantize(Decimal("0.01")) с округлением ROUND_HALF_EVEN и дополнением нулями.
pub fn quantize(value: Decimal, dp: u32) -> Decimal {
    let mut rounded = value.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    rounded.rescale(dp);
    rounded
}

/// quantize(CENT, ROUND_HALF_UP): так в Django считалась сумма строки чека.
pub fn quantize_half_up(value: Decimal, dp: u32) -> Decimal {
    let mut rounded = value.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero);
    rounded.rescale(dp);
    rounded
}

/// f"{Decimal(qty).normalize():f}": 12.500 → "12.5", 100.000 → "100".
pub fn fmt(value: Decimal) -> String {
    let normalized = value.normalize();
    if normalized.is_zero() { "0".into() } else { normalized.to_string() }
}

/// str(Decimal) для значения из базы: число знаков как в столбце.
pub fn plain(value: Decimal) -> String {
    value.to_string()
}

pub fn is_integral(value: Decimal) -> bool {
    value.fract().is_zero()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::str::FromStr;

    fn d(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn parses_like_python_decimal() {
        assert_eq!(parse_text("12,5"), Parsed::Number(d("12.5")));
        assert_eq!(parse_text("45 000"), Parsed::Number(d("45000")));
        assert_eq!(parse_text("1\u{a0}000.50"), Parsed::Number(d("1000.50")));
        assert_eq!(parse_text(" 7 "), Parsed::Number(d("7")));
        assert_eq!(parse_text("+3"), Parsed::Number(d("3")));
        assert_eq!(parse_text(".5"), Parsed::Number(d("0.5")));
        assert_eq!(parse_text("5."), Parsed::Number(d("5")));
        assert_eq!(parse_text("1_000"), Parsed::Number(d("1000")));
        assert_eq!(parse_text("1e3"), Parsed::Number(d("1000")));
        assert_eq!(parse_text("1E-7"), Parsed::Number(d("0.0000001")));
        assert_eq!(parse_text("-0.25"), Parsed::Number(d("-0.25")));
        for bad in ["", "abc", "1_", "_1", "1__0", "Infinity", "NaN", "-inf", "1e", "1.2.3", "None", "True", "--1", "1e+"] {
            assert_eq!(parse_text(bad), Parsed::Invalid, "{bad}");
        }
        assert_eq!(parse_text("1e40"), Parsed::TooBig { negative: false });
        assert_eq!(parse_text("-123456789012345678901234"), Parsed::TooBig { negative: true });
        assert!(matches!(parse_text("0.0000000000000000000000000000000001"), Parsed::Inexact(_)));
        assert_eq!(parse_text("0.000000000000000000000000000000"), Parsed::Number(Decimal::ZERO));
    }

    #[test]
    fn exponents_like_python_without_writing_zeros_out() {
        let zero_cut = |text: &str, negative: bool| {
            let Parsed::Inexact(cut) = parse_text(text) else { return false };
            cut.is_zero() && cut.is_sign_negative() == negative
        };
        // Python Decimal: за пределами maxcontext InvalidOperation («нужно число» в Django).
        for bad in [
            "1e-99999999999999999999",
            "1e1000000000000000000",
            "0e-99999999999999999999",
            "0e1000000000000000000",
            "12e999999999999999999",
            "1e-1999999999999999998",
            "0e-1999999999999999998",
            "0.1e-1999999999999999997",
            "10e-1999999999999999998",
            "100e999999999999999998",
            "1e-999999999999999999999999999999999999999999",
        ] {
            assert_eq!(parse_text(bad), Parsed::Invalid, "{bad}");
        }
        // В пределах: огромное число, ноль или ноль с отброшенными цифрами (сразу, без памяти).
        assert_eq!(parse_text("12e999999999999999998"), Parsed::TooBig { negative: false });
        assert_eq!(parse_text("-1e999999999999999999"), Parsed::TooBig { negative: true });
        assert_eq!(parse_text("0e-1999999999999999997"), Parsed::Number(Decimal::ZERO));
        assert_eq!(parse_text("0.0e1000000000000000000"), Parsed::Number(Decimal::ZERO));
        assert!(zero_cut("1e-1999999999999999997", false));
        assert!(zero_cut("1e-1000000000000", false));
        assert!(zero_cut("-1e-1000000000000", true));
        assert!(zero_cut("1e-100000000", false));
        assert!(zero_cut("1e-29", false));
        assert!(zero_cut("-1e-30", true));
        assert_eq!(parse_text("1e-28"), Parsed::Number(d("0.0000000000000000000000000001")));
        assert_eq!(parse_text("1e+000000000000000000000000001"), Parsed::Number(d("10")));
        assert_eq!(parse_text("1e-0000000000000000000000000000001"), Parsed::Number(d("0.1")));
    }

    #[test]
    fn json_values() {
        assert_eq!(parse_value(&json!("1.250")), Parsed::Number(d("1.250")));
        assert_eq!(parse_value(&json!(3)), Parsed::Number(d("3")));
        assert_eq!(parse_value(&json!(1.25)), Parsed::Number(d("1.25")));
        assert_eq!(parse_value(&json!(null)), Parsed::Invalid);
        assert_eq!(parse_value(&json!(true)), Parsed::Invalid);
        assert_eq!(parse_value(&json!([1])), Parsed::Invalid);
    }

    #[test]
    fn rounding_and_format() {
        assert_eq!(quantize(d("1.005"), 2).to_string(), "1.00");
        assert_eq!(quantize(d("1.015"), 2).to_string(), "1.02");
        assert_eq!(quantize(d("5"), 2).to_string(), "5.00");
        assert_eq!(quantize_half_up(d("1.005"), 2).to_string(), "1.01");
        assert_eq!(fmt(d("12.500")), "12.5");
        assert_eq!(fmt(d("100.000")), "100");
        assert_eq!(fmt(d("0.000")), "0");
        assert_eq!(fmt(d("-1.250")), "-1.25");
    }
}

//! Деньги в тийинах, количество в тысячных. Никаких чисел с плавающей точкой.

pub const MONEY: u32 = 2;
pub const QTY: u32 = 3;

/// «1 250,5» -> 125050 при places = 2. Лишние знаки после запятой считаются ошибкой.
pub fn parse(text: &str, places: u32) -> Result<i64, String> {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == ',' { '.' } else { c })
        .collect();
    let bad = || format!("«{}»: нужно число", text.trim());
    let (negative, digits) = match clean.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, clean.as_str()),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let fraction = fraction.trim_end_matches('0');
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !all_digits(whole) || !all_digits(fraction) {
        return Err(bad());
    }
    if whole.len() > 12 || fraction.len() > places as usize {
        return Err(bad());
    }
    let whole: i64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| bad())? };
    let scaled = format!("{fraction:0<width$}", width = places as usize);
    let value = whole * 10_i64.pow(places) + scaled.parse::<i64>().map_err(|_| bad())?;
    Ok(if negative { -value } else { value })
}

/// 125050 -> «1250.50», формат сервера.
pub fn plain(value: i64, places: u32) -> String {
    let base = 10_u64.pow(places);
    let sign = if value < 0 { "-" } else { "" };
    let value = value.unsigned_abs();
    format!("{sign}{}.{:0width$}", value / base, value % base, width = places as usize)
}

/// 125050 -> «1 250,5», формат для чека.
pub fn pretty(value: i64, places: u32) -> String {
    let text = plain(value.abs(), places);
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    let fraction = fraction.trim_end_matches('0');
    if !fraction.is_empty() {
        out.push(',');
        out.push_str(fraction);
    }
    if value < 0 { format!("-{out}") } else { out }
}

/// Цена на количество с округлением половины вверх, как на сервере.
pub fn line_total(price: i64, qty: i64) -> i64 {
    ((price as i128 * qty as i128 + 500) / 1000) as i64
}

/// Делит скидку на чек по строкам пропорционально суммам. Сумма частей равна скидке.
pub fn spread_discount(totals: &[i64], discount: i64) -> Vec<i64> {
    let sum: i64 = totals.iter().sum();
    if sum == 0 || discount == 0 {
        return vec![0; totals.len()];
    }
    let mut parts: Vec<i64> = totals
        .iter()
        .map(|t| (*t as i128 * discount as i128 / sum as i128) as i64)
        .collect();
    let mut left = discount - parts.iter().sum::<i64>();
    for (part, total) in parts.iter_mut().zip(totals) {
        let add = left.min(total - *part);
        *part += add;
        left -= add;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_people_type() {
        assert_eq!(parse("1 250,5", MONEY), Ok(125050));
        assert_eq!(parse("12.500", QTY), Ok(12500));
        assert_eq!(parse("0,35", QTY), Ok(350));
        assert_eq!(parse(",5", QTY), Ok(500));
        assert_eq!(parse("-1.25", QTY), Ok(-1250));
        for bad in ["", "-", ".", "1.2.3", "1e5", "abc", "1.2345", "99999999999999"] {
            assert!(parse(bad, QTY).is_err(), "{bad}");
        }
    }

    #[test]
    fn formats() {
        assert_eq!(plain(-1250, QTY), "-1.250");
        assert_eq!(pretty(123456750, MONEY), "1 234 567,5");
        assert_eq!(pretty(100000, MONEY), "1 000");
    }

    #[test]
    fn totals_and_discounts_never_lose_money() {
        assert_eq!(line_total(1_200_000, 1250), 1_500_000);
        assert_eq!(line_total(333, 1500), 500); // 4,995 -> 5,00
        for discount in [0, 1, 99, 100, 777] {
            let totals = [100, 333, 1, 343];
            let parts = spread_discount(&totals, discount);
            assert_eq!(parts.iter().sum::<i64>(), discount);
            assert!(parts.iter().zip(totals).all(|(p, t)| *p >= 0 && *p <= t));
        }
    }
}

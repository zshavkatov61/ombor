//! Деньги в тийинах, количество в тысячных. Копия нужных функций из src-tauri/src/num.rs:
//! в полной версии они будут жить в общем крейте kassa/core.

pub const MONEY: u32 = 2;
pub const QTY: u32 = 3;

/// 125050 -> «1250.50».
pub fn plain(value: i64, places: u32) -> String {
    let base = 10_u64.pow(places);
    let sign = if value < 0 { "-" } else { "" };
    let value = value.unsigned_abs();
    format!("{sign}{}.{:0width$}", value / base, value % base, width = places as usize)
}

/// 125050 -> «1 250,5».
pub fn pretty(value: i64, places: u32) -> String {
    let text = plain(value.abs(), places);
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push('\u{a0}');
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

/// «1 250,5» -> 125050 при places = 2.
pub fn parse(text: &str, places: u32) -> Option<i64> {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == ',' { '.' } else { c })
        .collect();
    if clean.is_empty() {
        return Some(0);
    }
    let (whole, fraction) = clean.split_once('.').unwrap_or((&clean, ""));
    let fraction = fraction.trim_end_matches('0');
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) || whole.len() > 12 || fraction.len() > places as usize {
        return None;
    }
    let whole: i64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    let scaled = format!("{fraction:0<width$}", width = places as usize);
    Some(whole * 10_i64.pow(places) + scaled.parse::<i64>().ok()?)
}

/// Цена на количество с округлением половины вверх.
pub fn line_total(price: i64, qty: i64) -> i64 {
    ((price as i128 * qty as i128 + 500) / 1000) as i64
}

/// Строка сканера: «4780000000014», «3*4780000000014», «0,5*2000000000015».
/// Возвращает (количество в тысячных, код). Пустой код означает «только множитель».
pub fn parse_scan(text: &str) -> Option<(i64, String)> {
    let text = text.trim();
    match text.split_once(['*', '×', 'x', 'х']) {
        Some((qty, code)) => {
            let qty = parse(qty, QTY).filter(|q| *q > 0)?;
            Some((qty, code.trim().to_string()))
        }
        None => Some((1000, text.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_multiplier() {
        assert_eq!(parse_scan("4780000000014"), Some((1000, "4780000000014".into())));
        assert_eq!(parse_scan("3*4780000000014"), Some((3000, "4780000000014".into())));
        assert_eq!(parse_scan("0,5*200"), Some((500, "200".into())));
        assert_eq!(parse_scan("3*"), Some((3000, String::new())));
        assert_eq!(parse_scan("abc*1"), None);
    }

    #[test]
    fn money() {
        assert_eq!(pretty(125050, MONEY), "1\u{a0}250,5");
        assert_eq!(line_total(1_500_00, 2500), 3_750_00);
        assert_eq!(parse("1 250,5", MONEY), Some(125050));
    }
}

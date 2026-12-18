//! Числа и строки экрана так же, как в kassa/ui/app.js: разбор того, что ввёл кассир (parse),
//! суммы и количества для показа (money, qty), строка сканера («3*код»), раскладка (fix_layout),
//! быстрые суммы и расчёт оплаты. Деньги в тийинах, количество в тысячных.
//! Проверки для базы и сервера остаются в kassa/core (kassa::num).

pub const MONEY: u32 = 2;
pub const QTY: u32 = 3;

/// «1 250,5» в целые тийины (places = 2) или тысячные (3). None, если это не число.
/// Как parse в app.js: пробелы убираются, первая запятая становится точкой, до 10 цифр
/// целой части, лишние знаки после запятой (кроме нулей) — не число.
pub fn parse(text: &str, places: u32) -> Option<i64> {
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let clean = clean.replacen(',', ".", 1);
    let (whole, fraction) = match clean.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (clean.as_str(), ""),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.len() > 10 || !digits(whole) || !digits(fraction) || (whole.is_empty() && fraction.is_empty()) {
        return None;
    }
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > places as usize {
        return None;
    }
    let whole: i64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    let fraction: i64 = format!("{fraction:0<width$}", width = places as usize).parse().unwrap_or(0);
    Some(whole * 10_i64.pow(places) + fraction)
}

/// Как Intl.NumberFormat("ru-RU") с maximumFractionDigits: группы по три через неразрывный
/// пробел, дробная часть через запятую без хвостовых нулей.
fn pretty(value: i64, places: u32) -> String {
    let base = 10_u64.pow(places);
    let abs = value.unsigned_abs();
    let whole = (abs / base).to_string();
    let fraction = format!("{:0width$}", abs % base, width = places as usize);
    let mut out = String::new();
    if value < 0 {
        out.push('-');
    }
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    let fraction = fraction.trim_end_matches('0');
    if !fraction.is_empty() {
        out.push(',');
        out.push_str(fraction);
    }
    out
}

/// Тийины для показа: 125050 → «1 250,5».
pub fn money(tiyin: i64) -> String {
    pretty(tiyin, MONEY)
}

/// Тысячные для показа: 1500 → «1,5».
pub fn qty(milli: i64) -> String {
    pretty(milli, QTY)
}

/// Количество с единицей на языке кассы: «1,5 кг», «2 dona» (`${qty(v)} ${unit(u)}` в app.js).
pub fn with_unit(milli: i64, unit: &str) -> String {
    format!("{} {}", qty(milli), kassa::i18n::unit(unit))
}

/// Сумма для поля ввода, как String(tiyin / 100) в app.js: «1500», «1500.5».
pub fn field(tiyin: i64) -> String {
    let text = kassa::num::plain(tiyin, MONEY);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" { "0".into() } else { text.into() }
}

/// Цена на количество с округлением половины вверх, как в core и на сервере.
pub fn line_total(price: i64, amount: i64) -> i64 {
    kassa::num::line_total(price, amount)
}

/// Количество из поля строки чека, окна «Количество» или цифр «Ленты»: больше нуля, у штучного —
/// целое. None — не годится («Нужно целое число больше нуля» / «Нужно число больше нуля»).
pub fn checked_qty(text: &str, whole: bool) -> Option<i64> {
    parse(text, QTY).filter(|value| *value > 0 && !(whole && value % 1000 != 0))
}

/// − и + у строки чека: штучный товар по одной штуке, весовой по 0,1. Меньше шага не бывает:
/// убрать строку — кнопкой (step в drawCart app.js).
pub fn step(qty: i64, whole: bool, sign: i64) -> i64 {
    let by = if whole { 1000 } else { 100 };
    (qty + sign * by).max(by)
}

/// Клавиша на цифрах «Ленты» (drawTape в app.js): «⌫» стирает знак, «,» — одна запятая и только у
/// весового товара (пусто — «0,»), цифра дописывается, ведущий ноль перед цифрой пропадает.
pub fn pad_key(pad: &str, key: &str, whole: bool) -> String {
    match key {
        "⌫" => {
            let mut pad = pad.to_string();
            pad.pop();
            pad
        }
        "," if pad.contains(',') || whole => pad.to_string(),
        "," => format!("{},", if pad.is_empty() { "0" } else { pad }),
        digit => {
            let joined = format!("{pad}{digit}");
            match joined.strip_prefix('0') {
                Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest.to_string(),
                _ => joined,
            }
        }
    }
}

/// Строка сканера: «3*код» добавляет сразу три штуки. (количество, текст); без множителя
/// количества нет (добавится одна штука). Как split() в app.js: число, «*», остальное как есть.
pub fn split_scan(input: &str) -> (Option<i64>, String) {
    let text = input.trim();
    if let Some((number, rest)) = text.split_once('*') {
        let (whole, fraction) = match number.find(['.', ',']) {
            Some(at) => (&number[..at], Some(&number[at + 1..])),
            None => (number, None),
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if digits(whole) && fraction.is_none_or(digits) {
            let amount = parse(number, QTY).filter(|amount| *amount != 0).unwrap_or(1000);
            return (Some(amount), rest.to_string());
        }
    }
    (None, text.to_string())
}

/// Сканер печатает как клавиатура. При русской раскладке буквы кода маркировки приходят
/// кириллицей: возвращаем их на латинские клавиши (fixLayout в app.js).
pub fn fix_layout(code: &str) -> String {
    const RU: &str = "йцукенгшщзхъфывапролджэячсмитьбю.ЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭЯЧСМИТЬБЮ,ёЁ\"№;:?";
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,./QWERTYUIOP{}ASDFGHJKL:\"ZXCVBNM<>?`~@#$^&";
    let marking = code.starts_with("01") && code.chars().skip(2).take(14).filter(char::is_ascii_digit).count() == 14;
    let cyrillic = code.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё' | '№'));
    if !marking || !cyrillic {
        return code.to_string();
    }
    let en: Vec<char> = EN.chars().collect();
    code.chars().map(|c| RU.chars().position(|r| r == c).and_then(|i| en.get(i).copied()).unwrap_or(c)).collect()
}

/// Быстрые суммы наличными: ближайшие купюры 5 000 … 200 000 сум выше суммы чека, до четырёх.
pub fn quick_amounts(due: i64) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for note in [5_000_i64, 10_000, 50_000, 100_000, 200_000] {
        let step = note * 100;
        let value = (due + step - 1).div_euclid(step) * step;
        if value > due && !out.contains(&value) {
            out.push(value);
        }
    }
    out.truncate(4);
    out
}

/// Способ оплаты в окне оплаты.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Cash,
    Card,
    Mixed,
}

/// Сколько картой, сколько наличными по чеку и сколько наличных дал покупатель.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Amounts {
    pub card: i64,
    pub cash: i64,
    pub given: i64,
}

impl Amounts {
    /// Сдача (или, если меньше нуля, сколько не хватает).
    pub fn left(&self) -> i64 {
        self.given - self.cash
    }
}

/// amounts() из окна оплаты в app.js. None: суммы введены неверно.
pub fn amounts(way: Way, due: i64, cash_text: &str, card_text: &str) -> Option<Amounts> {
    let card = match way {
        Way::Card => due,
        Way::Cash => 0,
        Way::Mixed => parse(if card_text.is_empty() { "0" } else { card_text }, MONEY)?,
    };
    if card > due {
        return None;
    }
    let cash = due - card;
    let given = match way {
        Way::Card => 0,
        _ if cash_text.is_empty() => cash,
        _ => parse(cash_text, MONEY)?,
    };
    Some(Amounts { card, cash, given })
}

/// Скидка на чек: в процентах (до сотых) или в сумах. None: неверно или больше суммы чека.
pub fn discount(gross: i64, text: &str, percent: bool) -> Option<i64> {
    let value = parse(if text.is_empty() { "0" } else { text }, MONEY)?;
    let amount = if percent { ((gross as i128 * value as i128 + 5_000) / 10_000) as i64 } else { value };
    (amount <= gross).then_some(amount)
}

/// Время для показа, как time() в app.js: «16.12, 14:05».
pub fn time(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso)
        .map(|t| t.with_timezone(&chrono::Local).format("%d.%m, %H:%M").to_string())
        .unwrap_or_else(|_| iso.to_string())
}

/// Количество с сервера («2.500») в тысячных; пусто или не число считается нулём (milli в app.js).
pub fn milli(text: Option<&str>) -> i64 {
    parse(text.unwrap_or("0"), QTY).unwrap_or(0)
}

/// Количество с сервера для показа: «2.500» → «2,5», пусто остаётся пустым (amount в drawTransfer).
pub fn server_qty(text: Option<&str>) -> String {
    match text {
        None => String::new(),
        Some(text) => parse(text, QTY).map(qty).unwrap_or_else(|| text.to_string()),
    }
}

/// Разница со знаком: «−2 шт», «+0,5 кг» (signed в app.js), единица на языке кассы.
pub fn signed(diff: i64, unit: &str) -> String {
    format!("{}{}", if diff < 0 { "−" } else { "+" }, with_unit(diff.abs(), unit))
}

/// Номер чека из поля поиска, как parseInt в app.js: цифры в начале строки. None — не число или не больше нуля.
pub fn receipt_number(text: &str) -> Option<i64> {
    let text = text.trim_start();
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let number: i64 = digits.parse().ok()?;
    (!negative && number > 0).then_some(number)
}

// Суммы в проверках записаны как 12_300_00: сумы и тийины разделены подчёркиванием.
#[cfg(test)]
#[allow(clippy::inconsistent_digit_grouping)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_keypad_like_the_tauri_screen() {
        // Штучный по одной, весовой по 0,1; меньше шага не бывает.
        assert_eq!(step(3000, true, 1), 4000);
        assert_eq!(step(1000, true, -1), 1000);
        assert_eq!(step(1500, false, -1), 1400);
        assert_eq!(step(100, false, -1), 100);
        assert_eq!(step(50, false, 1), 150);
        // Цифры «Ленты».
        assert_eq!(pad_key("", "0", false), "0");
        assert_eq!(pad_key("0", "5", false), "5");
        assert_eq!(pad_key("", ",", false), "0,");
        assert_eq!(pad_key("1,5", ",", false), "1,5");
        assert_eq!(pad_key("12", ",", true), "12");
        assert_eq!(pad_key("0,", "5", false), "0,5");
        assert_eq!(pad_key("12", "⌫", false), "1");
        assert_eq!(pad_key("", "⌫", false), "");
        // Количество: больше нуля, у штучного целое.
        assert_eq!(checked_qty("2", true), Some(2000));
        assert_eq!(checked_qty("1,5", true), None);
        assert_eq!(checked_qty("1,5", false), Some(1500));
        assert_eq!(checked_qty("0", false), None);
        assert_eq!(checked_qty("", false), None);
    }

    #[test]
    fn parses_like_the_tauri_screen() {
        assert_eq!(parse("1 250,5", MONEY), Some(125050));
        assert_eq!(parse("1\u{a0}250,50", MONEY), Some(125050));
        assert_eq!(parse("0", MONEY), Some(0));
        assert_eq!(parse("5.", MONEY), Some(500));
        assert_eq!(parse(",5", QTY), Some(500));
        assert_eq!(parse("1,250", QTY), Some(1250));
        assert_eq!(parse("2.500", QTY), Some(2500));
        for bad in ["", ".", "abc", "1.234", "-5", "1,5,5", "12345678901", "1e3"] {
            assert_eq!(parse(bad, MONEY), None, "{bad}");
        }
    }

    #[test]
    fn shows_money_and_quantities() {
        assert_eq!(money(125050), "1\u{a0}250,5");
        assert_eq!(money(100_000_00), "100\u{a0}000");
        assert_eq!(money(1500), "15");
        assert_eq!(money(-2500), "-25");
        assert_eq!(qty(1500), "1,5");
        assert_eq!(qty(3000), "3");
        assert_eq!(field(150_000), "1500");
        assert_eq!(field(150_050), "1500.5");
        assert_eq!(field(0), "0");
    }

    #[test]
    fn scanner_line_with_a_multiplier() {
        assert_eq!(split_scan("4780000000014"), (None, "4780000000014".into()));
        assert_eq!(split_scan(" 3*4780000000014 "), (Some(3000), "4780000000014".into()));
        assert_eq!(split_scan("0,5*2000000000015"), (Some(500), "2000000000015".into()));
        assert_eq!(split_scan("3*"), (Some(3000), String::new()));
        assert_eq!(split_scan("0*рис"), (Some(1000), "рис".into()));
        assert_eq!(split_scan("рис*2"), (None, "рис*2".into()));
        assert_eq!(split_scan("2*рис лазер"), (Some(2000), "рис лазер".into()));
    }

    #[test]
    fn marking_codes_typed_in_russian_layout_are_fixed() {
        // 01 + GTIN, дальше латинские буквы, набранные в русской раскладке.
        assert_eq!(fix_layout("0104600000000000215ФИ"), "0104600000000000215AB");
        assert_eq!(fix_layout("0104600000000000215йцу"), "0104600000000000215qwe");
        // Обычный штрихкод и поиск по названию не трогаем.
        assert_eq!(fix_layout("рис"), "рис");
        assert_eq!(fix_layout("4780000000014"), "4780000000014");
    }

    #[test]
    fn quick_cash_amounts() {
        assert_eq!(quick_amounts(12_300_00), vec![15_000_00, 20_000_00, 50_000_00, 100_000_00]);
        // Сумма ровно в купюру: эта купюра не предлагается, как в app.js.
        assert_eq!(quick_amounts(50_000_00), vec![100_000_00, 200_000_00]);
        assert_eq!(quick_amounts(250_000_00), vec![300_000_00, 400_000_00]);
        assert_eq!(quick_amounts(7_250_00), vec![10_000_00, 50_000_00, 100_000_00, 200_000_00]);
    }

    #[test]
    fn payment_amounts() {
        let due = 12_300_00;
        assert_eq!(amounts(Way::Cash, due, "", ""), Some(Amounts { card: 0, cash: due, given: due }));
        let paid = amounts(Way::Cash, due, "20 000", "").unwrap();
        assert_eq!(paid.left(), 7_700_00);
        assert_eq!(amounts(Way::Cash, due, "10000", "").unwrap().left(), -2_300_00);
        assert_eq!(amounts(Way::Card, due, "5", ""), Some(Amounts { card: due, cash: 0, given: 0 }));
        assert_eq!(amounts(Way::Mixed, due, "", "10000"), Some(Amounts { card: 10_000_00, cash: 2_300_00, given: 2_300_00 }));
        assert_eq!(amounts(Way::Mixed, due, "", "13000"), None);
        assert_eq!(amounts(Way::Cash, due, "abc", ""), None);
    }

    #[test]
    fn shipment_quantities_and_words() {
        assert_eq!(milli(Some("2.500")), 2500);
        assert_eq!((milli(None), milli(Some("")), milli(Some("abc"))), (0, 0, 0));
        assert_eq!(server_qty(Some("12.000")), "12");
        assert_eq!(server_qty(Some("0.750")), "0,75");
        assert_eq!(server_qty(None), "");
        assert_eq!(signed(-2000, "шт"), "−2 шт");
        assert_eq!(signed(500, "кг"), "+0,5 кг");
        // Единица — на языке кассы (в этой проверке русский).
        assert_eq!(with_unit(1500, "кг"), "1,5 кг");
        assert_eq!(kassa::i18n::with_locale(kassa::i18n::Locale::En, || signed(-2000, "шт")), "−2 pcs");
    }

    #[test]
    fn receipt_number_like_parse_int() {
        assert_eq!(receipt_number("12"), Some(12));
        assert_eq!(receipt_number(" 7abc"), Some(7));
        assert_eq!(receipt_number("+3"), Some(3));
        for none in ["", "abc", "0", "-5", "  ", "99999999999999999999"] {
            assert_eq!(receipt_number(none), None, "{none}");
        }
    }

    #[test]
    fn discounts() {
        assert_eq!(discount(10_000_00, "10", true), Some(1_000_00));
        assert_eq!(discount(333, "50", true), Some(167));
        assert_eq!(discount(10_000_00, "500", false), Some(500_00));
        assert_eq!(discount(10_000_00, "", false), Some(0));
        assert_eq!(discount(10_000_00, "20000", false), None);
        assert_eq!(discount(10_000_00, "x", true), None);
    }
}

//! Узбекский текст из классической латиницы (uz) в кириллицу (uz-Cyrl) и в латиницу реформы
//! 2026 года (uz-new). Каталоги uz-Cyrl.json и uz-new.json строятся этими функциями из uz.json:
//! переводчик пишет только uz, две другие записи не расходятся с ней.
//!
//! Правила кириллицы (стандартная таблица): a→а, b→б, d→д, e→е (э в начале слова и после гласной),
//! f→ф, g→г, h→ҳ, i→и, j→ж, k→к, l→л, m→м, n→н, o→о, p→п, q→қ, r→р, s→с, t→т, u→у, v→в, x→х,
//! y→й, z→з, oʻ→ў, gʻ→ғ, sh→ш, ch→ч, ng→нг, ʼ→ъ, ya/yo/yu/ye→я/ё/ю/е, ts→ц только в
//! заимствованиях на -tsiya/-tsion и в начале слова, иначе тс. Буква в верхнем регистре даёт
//! заглавную: Sh и SH → Ш.
//!
//! Правила новой латиницы: oʻ→ö, gʻ→ğ, sh→ş, ch→ç (заглавные Ö Ğ Ş Ç), ng остаётся n+g,
//! ʼ остаётся. «sʼh» с ʼ (Isʼhoq) — это s и h, а не ş.
//!
//! Во входе принимаются и привычные неправильные апострофы ' ‘ ’ `: после o и g это ʻ, в
//! остальных местах ʼ. Не трогаются места подстановки {name}, HTML-теги <…> и слова из
//! [`KEEP`] (Excel, сокращения форматов файлов и браузеры).
//!
//! Название сервиса Ombor по-узбекски значит «склад». Поэтому оно остаётся латиницей только
//! там, где это название: в русском ключе есть «Ombor», и слово написано с заглавной
//! ([`cyrillic_entry`]). В остальных строках «ombor» — склад, и в кириллице это «омбор».

/// Название сервиса: в кириллице латиницей, когда речь о нём, а не о складе.
pub const BRAND: &str = "Ombor";

/// Слова, которые пишутся одинаково во всех алфавитах.
pub const KEEP: &[&str] = &[
    "Excel", "CSV", "XLSX", "xlsx", "csv", "xls", "exe", "IP", "CSRF", "JSON", "uuid", "UUID", "Tauri", "GPUI", "Chrome",
    "Firefox", "Safari", "Edge", "Opera", "Windows", "macOS", "Android", "iPhone", "iPad", "Linux", "ChromeOS", "Yandex", "MXIK",
];

/// Знаки, которыми на практике пишут ʻ и ʼ.
fn is_apostrophe(c: char) -> bool {
    matches!(c, '\u{2bb}' | '\u{2bc}' | '\'' | '\u{2018}' | '\u{2019}' | '`')
}

/// ʻ после o и g: правильный U+02BB или любой похожий апостроф. U+02BC (ʼ) — это тутук,
/// а не часть буквы, его в «oʼ» не считаем знаком ў.
fn is_okina(c: char) -> bool {
    matches!(c, '\u{2bb}' | '\'' | '\u{2018}' | '\u{2019}' | '`')
}

fn is_vowel(c: char) -> bool {
    matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u') || matches!(c, 'ў' | 'Ў')
}

/// Делит текст на куски: защищённые (места подстановки, теги) и обычный текст.
fn segments(text: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next = rest.find(['{', '<']);
        let Some(start) = next else {
            out.push((false, rest));
            break;
        };
        let close = if rest[start..].starts_with('{') { '}' } else { '>' };
        let Some(length) = rest[start..].find(close) else {
            out.push((false, rest));
            break;
        };
        if start > 0 {
            out.push((false, &rest[..start]));
        }
        out.push((true, &rest[start..start + length + 1]));
        rest = &rest[start + length + 1..];
    }
    out
}

/// Применяет `word` к каждому слову обычного текста. Слово — буквы с апострофами внутри или
/// после o/g; слова из KEEP и защищённые куски переносятся как есть.
fn map_words(text: &str, keep: &[&str], word: impl Fn(&[char]) -> String) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for (protected, piece) in segments(text) {
        if protected {
            out.push_str(piece);
            continue;
        }
        let chars: Vec<char> = piece.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if !chars[i].is_alphabetic() {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() {
                let c = chars[i];
                let glued = is_apostrophe(c) && i > start && chars.get(i + 1).is_some_and(|n| n.is_alphabetic());
                let after_og = is_okina(c) && i > start && matches!(chars[i - 1], 'o' | 'O' | 'g' | 'G');
                if c.is_alphabetic() || glued || after_og {
                    i += 1;
                } else {
                    break;
                }
            }
            let token = &chars[start..i];
            let text: String = token.iter().collect();
            let kept = KEEP.contains(&text.as_str()) || keep.contains(&text.as_str());
            if kept || !token.iter().all(|c| c.is_ascii() || is_apostrophe(*c)) {
                out.push_str(&text);
            } else {
                out.push_str(&word(token));
            }
        }
    }
    out
}

/// Регистр по исходнику: слово заглавными (SHAHAR, YOʻQ) — всё заглавными, с заглавной
/// буквы (Yoʻq) — заглавная только первая буква сочетания (Йўқ, а не ЙЎқ).
fn cased(first: bool, all: bool, lower: &str) -> String {
    if all {
        lower.to_uppercase()
    } else if first {
        let mut chars = lower.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    } else {
        lower.to_string()
    }
}

/// uz → uz-Cyrl.
pub fn to_cyrillic(text: &str) -> String {
    map_words(text, &[], cyrillic_word)
}

/// Строка словаря uz → uz-Cyrl: название Ombor остаётся латиницей, если оно есть в русском ключе.
pub fn cyrillic_entry(key: &str, uz: &str) -> String {
    let keep: &[&str] = if key.contains(BRAND) { &[BRAND] } else { &[] };
    map_words(uz, keep, cyrillic_word)
}

/// Заимствования, которые кириллица пишет не по буквам латиницы: компьютер с мягким знаком
/// (kompyuter → компютер по правилам). Такая же таблица в kassa/core/src/i18n/translit.rs.
const LOAN_STEMS: &[(&str, &str)] = &[("kompyuter", "компьютер")];

fn cyrillic_word(w: &[char]) -> String {
    let mut out = String::new();
    let lower: Vec<char> = w.iter().map(|c| c.to_ascii_lowercase()).collect();
    let at = |i: usize| lower.get(i).copied().unwrap_or('\0');
    let mut i = 0;
    let text: String = lower.iter().collect();
    if let Some((latin, cyr)) = LOAN_STEMS.iter().find(|(latin, _)| text.starts_with(latin)) {
        let upper = w[0].is_ascii_uppercase();
        let shouting = upper && w.iter().skip(1).find(|c| c.is_ascii_alphabetic()).is_some_and(|c| c.is_ascii_uppercase());
        out.push_str(&cased(upper, shouting, cyr));
        i = latin.chars().count();
    }
    while i < w.len() {
        let upper = w[i].is_ascii_uppercase();
        let shouting = upper && w.iter().skip(i + 1).find(|c| c.is_ascii_alphabetic()).is_some_and(|c| c.is_ascii_uppercase());
        let (cyr, used): (&str, usize) = match (at(i), at(i + 1)) {
            ('o', c) | ('g', c) if is_okina(c) => (if at(i) == 'o' { "ў" } else { "ғ" }, 2),
            ('s', 'h') => ("ш", 2),
            ('c', 'h') => ("ч", 2),
            // sʼh (Isʼhoq): тутук только разделяет буквы, в кириллице его нет.
            ('s', c) if c == '\u{2bc}' && at(i + 2) == 'h' => ("сҳ", 3),
            // yoʻ — это й и ў (yoʻq → йўқ), а не ё.
            ('y', 'o') if is_okina(at(i + 2)) => ("йў", 3),
            ('y', 'a') => ("я", 2),
            ('y', 'o') => ("ё", 2),
            ('y', 'u') => ("ю", 2),
            ('y', 'e') => ("е", 2),
            ('t', 's') if (at(i + 2) == 'i' && (at(i + 3) == 'y' || at(i + 3) == 'o')) || i == 0 => ("ц", 2),
            ('e', _) if i == 0 || is_vowel(at(i - 1)) => ("э", 1),
            (c, _) if is_apostrophe(c) => ("ъ", 1),
            (c, _) => (single(c), 1),
        };
        out.push_str(&cased(upper, shouting, cyr));
        i += used;
    }
    out
}

fn single(c: char) -> &'static str {
    match c {
        'a' => "а",
        'b' => "б",
        'c' => "ц",
        'd' => "д",
        'e' => "е",
        'f' => "ф",
        'g' => "г",
        'h' => "ҳ",
        'i' => "и",
        'j' => "ж",
        'k' => "к",
        'l' => "л",
        'm' => "м",
        'n' => "н",
        'o' => "о",
        'p' => "п",
        'q' => "қ",
        'r' => "р",
        's' => "с",
        't' => "т",
        'u' => "у",
        'v' => "в",
        'w' => "в",
        'x' => "х",
        'y' => "й",
        'z' => "з",
        _ => "",
    }
}

/// uz → uz-new.
pub fn to_new_latin(text: &str) -> String {
    map_words(text, &[], new_latin_word)
}

fn new_latin_word(w: &[char]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < w.len() {
        let (c, next) = (w[i], w.get(i + 1).copied().unwrap_or('\0'));
        let upper = c.is_ascii_uppercase();
        let (letter, used): (&str, usize) = match (c.to_ascii_lowercase(), next.to_ascii_lowercase()) {
            ('o', n) if is_okina(n) => ("ö", 2),
            ('g', n) if is_okina(n) => ("ğ", 2),
            ('s', 'h') => ("ş", 2),
            ('c', 'h') => ("ç", 2),
            (a, _) if is_apostrophe(a) => ("\u{2bc}", 1),
            _ => {
                out.push(c);
                i += 1;
                continue;
            }
        };
        out.push_str(&cased(upper, false, letter));
        i += used;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyrillic_letters_and_digraphs() {
        assert_eq!(to_cyrillic("Oʻzbekcha"), "Ўзбекча");
        assert_eq!(to_cyrillic("doʻkon"), "дўкон");
        assert_eq!(to_cyrillic("gʻalla"), "ғалла");
        assert_eq!(to_cyrillic("Shtrix-kod"), "Штрих-код");
        assert_eq!(to_cyrillic("chegirma"), "чегирма");
        assert_eq!(to_cyrillic("mahsulot qoldigʻi"), "маҳсулот қолдиғи");
        assert_eq!(to_cyrillic("Yetkazib beruvchi"), "Етказиб берувчи");
        assert_eq!(to_cyrillic("yoʻq"), "йўқ");
        assert_eq!(to_cyrillic("Yoʻqotish, YOʻQ"), "Йўқотиш, ЙЎҚ");
        assert_eq!(to_cyrillic("yangi yozuv"), "янги ёзув");
        assert_eq!(to_cyrillic("iyun, iyul"), "июн, июл");
        assert_eq!(to_cyrillic("maʼlumot"), "маълумот");
        assert_eq!(to_cyrillic("Isʼhoq"), "Исҳоқ");
        assert_eq!(to_cyrillic("kompaniya"), "компания");
        assert_eq!(to_cyrillic("operatsiya"), "операция");
        assert_eq!(to_cyrillic("tovar soni"), "товар сони");
        assert_eq!(to_cyrillic("ekran, poeziya"), "экран, поэзия");
        assert_eq!(to_cyrillic("Eslatma"), "Эслатма");
        assert_eq!(to_cyrillic("dengiz"), "денгиз");
        assert_eq!(to_cyrillic("QQS"), "ҚҚС");
        assert_eq!(to_cyrillic("SHAHAR"), "ШАҲАР");
        assert_eq!(to_cyrillic("Chiqish"), "Чиқиш");
    }

    #[test]
    fn wrong_apostrophes_are_accepted() {
        assert_eq!(to_cyrillic("o'zbek"), "ўзбек");
        assert_eq!(to_cyrillic("g‘alaba"), "ғалаба");
        assert_eq!(to_cyrillic("o’rta"), "ўрта");
        assert_eq!(to_new_latin("o'zbek g`alaba"), "özbek ğalaba");
        assert_eq!(to_new_latin("ma'lumot"), "maʼlumot");
    }

    #[test]
    fn new_latin_letters() {
        assert_eq!(to_new_latin("Oʻzbekcha"), "Özbekça");
        assert_eq!(to_new_latin("Gʻisht"), "Ğişt");
        assert_eq!(to_new_latin("SHAHAR"), "ŞAHAR");
        assert_eq!(to_new_latin("Shtrix-kod, chegirma"), "Ştrix-kod, çegirma");
        assert_eq!(to_new_latin("dengiz"), "dengiz");
        assert_eq!(to_new_latin("Isʼhoq"), "Isʼhoq");
        assert_eq!(to_new_latin("maʼlumot"), "maʼlumot");
        assert_eq!(to_new_latin("Chiqish"), "Çiqiş");
    }

    #[test]
    fn placeholders_tags_and_names_stay() {
        assert_eq!(to_cyrillic("«{name}» saqlandi."), "«{name}» сақланди.");
        assert_eq!(
            to_cyrillic("<a href=\"{url}\">ombor</a> Excel (.xlsx) shu yerda"),
            "<a href=\"{url}\">омбор</a> Excel (.xlsx) шу ерда"
        );
        assert_eq!(to_new_latin("{shop} — <b>shu</b> Ombor"), "{shop} — <b>şu</b> Ombor");
        // Ombor — и название, и «склад»: латиницей только название из русского ключа.
        assert_eq!(cyrillic_entry("Склад закрыт.", "Ombor yopilgan."), "Омбор ёпилган.");
        assert_eq!(cyrillic_entry("Вход в Ombor", "Ombor tizimiga kirish"), "Ombor тизимига кириш");
        assert_eq!(cyrillic_entry("программу Ombor этого склада", "Ombor dasturiga shu ombor"), "Ombor дастурига шу омбор");
        assert_eq!(to_cyrillic("MXIK 17 ta raqam"), "MXIK 17 та рақам");
        assert_eq!(to_cyrillic("14-dekabr 2026"), "14-декабр 2026");
    }

    #[test]
    fn russian_and_other_scripts_are_untouched() {
        assert_eq!(to_cyrillic("Склад 1 — sklad"), "Склад 1 — склад");
        assert_eq!(to_new_latin("Ўзбек"), "Ўзбек");
    }
}

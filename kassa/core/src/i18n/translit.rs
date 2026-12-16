//! Узбекская латиница 1995 года (uz) в кириллицу (uz-Cyrl) и в латиницу 2026 года (uz-new), и
//! новая латиница обратно в привычную для печати: в CP866 нет ş ç ğ ö.
//!
//! uz → uz-new: oʻ → ö, gʻ → ğ, sh → ş, ch → ç (и заглавные: Oʻ → Ö, Sh и SH → Ş); ng остаётся
//! двумя буквами, тутук ʼ остаётся. «sʼh» (Isʼhoq) — это s, тутук и h, не ş.
//! uz → uz-Cyrl: обычная таблица (a → а … x → х, h → ҳ, q → қ, oʻ → ў, gʻ → ғ, sh → ш, ch → ч,
//! ya yo yu ye → я ё ю е, ʼ → ъ, sʼh → сҳ); e в начале слова и после гласной — э, иначе е; ts — ц
//! в начале слова и в заимствованиях на -tsiya, -tsion (pozitsiya → позиция), иначе тс.
//! Кириллицу должен вычитать носитель языка.
//! Во входе принимаются и неправильные апострофы: ' ‘ ’ ` после o и g значат oʻ и gʻ.
//!
//! Не трогаются: подстановки {name}, адреса (https://…, ombor.uz, 192.168.1.50), модели и коды с
//! цифрами (CP866, F9, POS-58, RP-326) и названия из KEEP (WebSocket, Windows…). Ombor — название
//! программы и по-узбекски «склад»: латиницей оно остаётся, только если речь о программе, то есть
//! в русском ключе есть «Ombor» (cyrillic_entry), иначе это «омбор».
//! Правила те же, что у сервера (server/src/i18n/translit.rs): кабинет и касса пишут одинаково.
//! Каталоги uz-Cyrl.json и uz-new.json собираются из uz.json этими функциями:
//! cargo run -p kassa-core --example i18n.

/// Название программы: в кириллице латиницей, когда речь о ней, а не о складе.
pub const BRAND: &str = "Ombor";

/// Названия, которые пишутся латиницей на любом языке.
const KEEP: &[&str] = &[
    "WebSocket",
    "HTTP",
    "HTTPS",
    "Windows",
    "Epson",
    "Xprinter",
    "HPRT",
    "Sunmi",
    "Star",
    "Sewoo",
    "Rongta",
    "Netum",
    "USB",
    "COM",
    "ESC",
    "POS",
    "TM",
    "Enter",
    "Esc",
    "Shift",
    "Ctrl",
    "Excel",
];

/// Знак после o и g, который делает из них oʻ и gʻ: правильный ʻ (U+02BB) и частые замены.
fn okina(c: Option<char>) -> bool {
    matches!(c, Some('ʻ' | '\'' | '‘' | '’' | '`'))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, 'ʻ' | 'ʼ' | '\'' | '‘' | '’' | '`')
}

/// Кусок текста без пробелов, который целиком остаётся как есть: адрес, домен, IP, модель
/// с цифрами (RP-326, POS-58, TM-T88V; знаки препинания на концах не мешают).
fn address(chunk: &str) -> bool {
    let chars: Vec<char> = chunk.chars().collect();
    let model = chunk.trim_matches(|c: char| !c.is_alphanumeric());
    chunk.contains("://")
        || chars.windows(3).any(|w| w[0].is_alphanumeric() && matches!(w[1], '.' | '@') && w[2].is_alphanumeric())
        || (model.contains('-')
            && model.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && model.chars().any(|c| c.is_ascii_digit())
            && model.chars().any(|c| c.is_ascii_uppercase()))
}

/// Применяет word к каждому слову текста, кроме того, что трогать нельзя (см. начало модуля).
fn words(text: &str, keep: &[&str], word: impl Fn(&[char]) -> String) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    while !rest.is_empty() {
        // Пробелы как есть.
        let blank = rest.find(|c: char| !c.is_whitespace()).unwrap_or(rest.len());
        out.push_str(&rest[..blank]);
        rest = &rest[blank..];
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (chunk, tail) = rest.split_at(end);
        rest = tail;
        if address(chunk) {
            out.push_str(chunk);
            continue;
        }
        let chars: Vec<char> = chunk.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '{' {
                // Подстановка {name}: до закрывающей скобки.
                let close = chars[i..].iter().position(|c| *c == '}').map_or(chars.len(), |p| i + p + 1);
                out.extend(&chars[i..close]);
                i = close;
            } else if is_word(chars[i]) && chars[i] != '\'' && chars[i] != '`' {
                let start = i;
                while i < chars.len() && is_word(chars[i]) {
                    i += 1;
                }
                let token = &chars[start..i];
                let plain: String = token.iter().collect();
                if KEEP.contains(&plain.as_str()) || keep.contains(&plain.as_str()) || token.iter().any(char::is_ascii_digit) {
                    out.push_str(&plain);
                } else {
                    out.push_str(&word(token));
                }
            } else {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

fn upper(c: char) -> bool {
    c.is_uppercase()
}

/// Заглавная или строчная: lower, если first строчная, иначе upper.
fn cased(first: char, lower: char, upper_form: char) -> char {
    if upper(first) { upper_form } else { lower }
}

/// uz (латиница 1995 года) → uz-new (латиница 2026 года).
pub fn to_new_latin(text: &str) -> String {
    words(text, &[], |w| {
        let mut out = String::with_capacity(w.len());
        let mut i = 0;
        while i < w.len() {
            let (c, next) = (w[i], w.get(i + 1).copied());
            let lower = c.to_lowercase().next().unwrap_or(c);
            let pair = match (lower, next) {
                ('o', n) if okina(n) => Some(cased(c, 'ö', 'Ö')),
                ('g', n) if okina(n) => Some(cased(c, 'ğ', 'Ğ')),
                ('s', Some('h' | 'H')) => Some(cased(c, 'ş', 'Ş')),
                ('c', Some('h' | 'H')) => Some(cased(c, 'ç', 'Ç')),
                _ => None,
            };
            match pair {
                Some(letter) => {
                    out.push(letter);
                    i += 2;
                }
                None => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        out
    })
}

fn vowel(c: char) -> bool {
    matches!(c.to_lowercase().next(), Some('a' | 'e' | 'i' | 'o' | 'u'))
}

/// Одна буква латиницы в кириллицу (без сочетаний: их разбирает to_cyrillic).
fn cyrillic_letter(c: char) -> Option<char> {
    let lower = match c.to_lowercase().next()? {
        'a' => 'а',
        'b' => 'б',
        'c' => 'ц',
        'd' => 'д',
        'e' => 'е',
        'f' => 'ф',
        'g' => 'г',
        'h' => 'ҳ',
        'i' => 'и',
        'j' => 'ж',
        'k' => 'к',
        'l' => 'л',
        'm' => 'м',
        'n' => 'н',
        'o' => 'о',
        'p' => 'п',
        'q' => 'қ',
        'r' => 'р',
        's' => 'с',
        't' => 'т',
        'u' => 'у',
        'v' => 'в',
        'w' => 'в',
        'x' => 'х',
        'y' => 'й',
        'z' => 'з',
        _ => return None,
    };
    Some(if upper(c) { lower.to_uppercase().next().unwrap_or(lower) } else { lower })
}

/// ts в -tsiya, -tsion (pozitsiya, animatsiya, operatsion) и в начале слова: в кириллице ц.
fn loan_ts(rest: &[char], start: bool) -> bool {
    let rest: String = rest.iter().take(5).collect::<String>().to_lowercase();
    start || rest.starts_with("tsiy") || rest.starts_with("tsio")
}

/// uz (латиница 1995 года) → uz-Cyrl. Ombor здесь — склад (омбор); строке каталога — cyrillic_entry.
pub fn to_cyrillic(text: &str) -> String {
    words(text, &[], cyrillic_word)
}

/// Строка каталога uz → uz-Cyrl: название Ombor остаётся латиницей, если оно есть в русском ключе.
pub fn cyrillic_entry(key: &str, uz: &str) -> String {
    let keep: &[&str] = if key.contains(BRAND) { &[BRAND] } else { &[] };
    words(uz, keep, cyrillic_word)
}

/// Заимствования, которые кириллица пишет не по буквам латиницы: компьютер с мягким знаком
/// (kompyuter → компютер по правилам). Такая же таблица в server/src/i18n/translit.rs.
const LOAN_STEMS: &[(&str, &str)] = &[("kompyuter", "компьютер")];

fn cyrillic_word(w: &[char]) -> String {
    let mut out = String::with_capacity(w.len() * 2);
    let mut i = 0;
    let lower: String = w.iter().flat_map(|c| c.to_lowercase()).collect();
    if let Some((latin, cyr)) = LOAN_STEMS.iter().find(|(latin, _)| lower.starts_with(latin)) {
        let mut letters = cyr.chars();
        if let Some(first) = letters.next() {
            out.push(if w[0].is_uppercase() { first.to_uppercase().next().unwrap_or(first) } else { first });
        }
        out.extend(letters);
        i = latin.chars().count();
    }
    // Была ли перед этим местом гласная (для e: после гласной — э). В начале слова — как после гласной.
    let mut after_vowel = true;
    while i < w.len() {
        let (c, next) = (w[i], w.get(i + 1).copied());
        let lower = c.to_lowercase().next().unwrap_or(c);
        let next_lower = next.and_then(|n| n.to_lowercase().next());
        let (letter, taken, vowel_now) = match (lower, next_lower) {
            ('o', _) if okina(next) => (cased(c, 'ў', 'Ў'), 2, true),
            ('g', _) if okina(next) => (cased(c, 'ғ', 'Ғ'), 2, false),
            ('s', Some('h')) => (cased(c, 'ш', 'Ш'), 2, false),
            ('c', Some('h')) => (cased(c, 'ч', 'Ч'), 2, false),
            // Заимствования на -tsiya, -tsion: позиция, операцион.
            ('t', Some('s')) if loan_ts(&w[i..], i == 0) => (cased(c, 'ц', 'Ц'), 2, false),
            // sʼh (Isʼhoq): тутук только разделяет буквы, в кириллице его нет.
            ('s', Some('ʼ')) if matches!(w.get(i + 2), Some('h' | 'H')) => {
                out.push(cased(c, 'с', 'С'));
                (cased(w[i + 2], 'ҳ', 'Ҳ'), 3, false)
            }
            // yoʻ — это й и ў, а не ё.
            ('y', Some('o')) if !okina(w.get(i + 2).copied()) => (cased(c, 'ё', 'Ё'), 2, true),
            ('y', Some('a')) => (cased(c, 'я', 'Я'), 2, true),
            ('y', Some('u')) => (cased(c, 'ю', 'Ю'), 2, true),
            ('y', Some('e')) => (cased(c, 'е', 'Е'), 2, true),
            ('e', _) if after_vowel => (cased(c, 'э', 'Э'), 1, true),
            ('ʼ' | '’' | '\'' | '`' | 'ʻ' | '‘', _) => ('ъ', 1, false),
            _ => match cyrillic_letter(c) {
                Some(letter) => (letter, 1, vowel(c)),
                None => (c, 1, false),
            },
        };
        out.push(letter);
        after_vowel = vowel_now;
        i += taken;
    }
    out
}

/// Текст для чека: новая латиница — привычной (ş → sh, ç → ch, ğ → g', ö → o'), ʻ и ʼ — апострофом.
/// В заглавном слове Ş — SH, в обычном — Sh. Қ, Ғ, Ҳ превращает в К, Г, Х уже кодировка (printer::cp866).
pub fn printable(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        // Заглавное слово: соседняя буква тоже заглавная.
        let shout = || {
            let near = |j: Option<usize>| j.and_then(|j| chars.get(j)).is_some_and(|n| n.is_uppercase());
            near(i.checked_sub(1)) || near(Some(i + 1))
        };
        match c {
            'ş' => out.push_str("sh"),
            'ç' => out.push_str("ch"),
            'ğ' => out.push_str("g'"),
            'ö' => out.push_str("o'"),
            'Ş' => out.push_str(if shout() { "SH" } else { "Sh" }),
            'Ç' => out.push_str(if shout() { "CH" } else { "Ch" }),
            'Ğ' => out.push_str("G'"),
            'Ö' => out.push_str("O'"),
            'ʻ' | 'ʼ' | '‘' | '’' | '`' => out.push('\''),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_latin_letters() {
        for (old, new) in [
            ("Oʻzbekcha", "Özbekça"),
            ("OʻZBEKCHA", "ÖZBEKÇA"),
            ("toʻlov", "tölov"),
            ("ogʻir yuk", "oğir yuk"),
            ("Gʻalla", "Ğalla"),
            ("Shtrix-kod", "Ştrix-kod"),
            ("SHTRIX", "ŞTRIX"),
            ("chek", "çek"),
            ("Chiqish", "Çiqiş"),
            ("CHEK", "ÇEK"),
            ("yangi", "yangi"),
            ("taʼminot", "taʼminot"),
            ("Isʼhoq", "Isʼhoq"),
            ("yoʻq", "yöq"),
        ] {
            assert_eq!(to_new_latin(old), new, "{old}");
        }
    }

    #[test]
    fn wrong_apostrophes_are_understood() {
        assert_eq!(to_new_latin("o'zbek g‘alla o’rta o`n"), "özbek ğalla örta ön");
        assert_eq!(to_cyrillic("o'zbek g‘alla"), "ўзбек ғалла");
    }

    #[test]
    fn cyrillic_letters() {
        for (latin, cyrillic) in [
            ("Oʻzbekcha", "Ўзбекча"),
            ("kassa", "касса"),
            ("chek", "чек"),
            ("smena", "смена"),
            ("ombor", "омбор"),
            ("doʻkon", "дўкон"),
            ("mahsulot", "маҳсулот"),
            ("qoldiq", "қолдиқ"),
            ("kirim", "кирим"),
            ("yetkazib beruvchi", "етказиб берувчи"),
            ("koʻchirish", "кўчириш"),
            ("buyurtma", "буюртма"),
            ("hisobdan chiqarish", "ҳисобдан чиқариш"),
            ("kamomad", "камомад"),
            ("yaroqsiz", "яроқсиз"),
            ("ortiqcha", "ортиқча"),
            ("toʻlov", "тўлов"),
            ("qaytim", "қайтим"),
            ("chegirma", "чегирма"),
            ("naqd", "нақд"),
            ("Shtrix-kod", "Штрих-код"),
            ("yangi", "янги"),
            ("yoki", "ёки"),
            ("yoʻq", "йўқ"),
            ("ayol", "аёл"),
            ("maʼlumot", "маълумот"),
            ("eslatma", "эслатма"),
            ("Ekran", "Экран"),
            ("poezd", "поэзд"),
            ("menejer", "менежер"),
            ("server", "сервер"),
            ("Yuborish", "Юбориш"),
            ("JAMI", "ЖАМИ"),
            ("NOFISKAL CHEK", "НОФИСКАЛ ЧЕК"),
            ("Ogʻirlik", "Оғирлик"),
            ("Pozitsiyalar", "Позициялар"),
            // Заимствование с мягким знаком, как у сервера (LOAN_STEMS).
            ("kompyuterda", "компьютерда"),
            ("Kompyuter", "Компьютер"),
            ("animatsiyalar", "анимациялар"),
            ("operatsion", "операцион"),
            ("tasdiqlatsin", "тасдиқлатсин"),
            ("gʻ", "ғ"),
        ] {
            assert_eq!(to_cyrillic(latin), cyrillic, "{latin}");
        }
    }

    #[test]
    fn placeholders_addresses_and_names_stay() {
        assert_eq!(to_new_latin("{shift} smena: {chek_name}"), "{shift} smena: {chek_name}");
        assert_eq!(to_cyrillic("{shift}-smena {name}"), "{shift}-смена {name}");
        assert_eq!(
            to_cyrillic("Masalan, https://ombor.mintora.uz yoki 192.168.1.50"),
            "Масалан, https://ombor.mintora.uz ёки 192.168.1.50"
        );
        assert_eq!(
            cyrillic_entry("Касса Ombor", "Ombor kassasi, WebSocket orqali, CP866, F9: toʻlash"),
            "Ombor кассаси, WebSocket орқали, CP866, F9: тўлаш"
        );
        assert_eq!(to_cyrillic("COM-port, Windows printeri (USB)"), "COM-порт, Windows принтери (USB)");
        assert_eq!(to_cyrillic("7 — Rongta, ATOL RP-326; xitoy POS-58."), "7 — Rongta, АТОЛ RP-326; хитой POS-58.");
        assert_eq!(to_new_latin("Shift va POS-58 chek"), "Shift va POS-58 çek");
        assert_eq!(to_cyrillic("«Chop etish» — Қ, Ғ"), "«Чоп этиш» — Қ, Ғ");
    }

    /// Ombor — и название программы, и «склад»: латиницей только там, где в русском ключе Ombor.
    #[test]
    fn brand_only_where_the_key_names_it() {
        assert_eq!(cyrillic_entry("Склад", "Ombor"), "Омбор");
        assert_eq!(cyrillic_entry("Склад решит", "Ombor hal qiladi"), "Омбор ҳал қилади");
        assert_eq!(cyrillic_entry("Вход в Ombor", "Ombor tizimiga kirish"), "Ombor тизимига кириш");
        assert_eq!(to_cyrillic("Ombor"), "Омбор");
    }

    /// Те же правила, что у сервера (server/src/i18n/translit.rs).
    #[test]
    fn same_rules_as_the_server() {
        assert_eq!(to_cyrillic("Isʼhoq"), "Исҳоқ");
        assert_eq!(to_cyrillic("tsement"), "цемент");
        assert_eq!(to_cyrillic("Sex"), "Сех");
        assert_eq!(to_cyrillic("klinika"), "клиника");
        assert_eq!(to_cyrillic("YOʻQ"), "ЙЎҚ");
    }

    #[test]
    fn printing_turns_new_latin_into_classic() {
        assert_eq!(printable("Özbekça: tölov, ğalla, şu, çek"), "O'zbekcha: to'lov, g'alla, shu, chek");
        assert_eq!(printable("NOFISKAL ÇEK"), "NOFISKAL CHEK");
        assert_eq!(printable("Ştrix-kod"), "Shtrix-kod");
        assert_eq!(printable("Oʻzbekcha taʼminot"), "O'zbekcha ta'minot");
        assert_eq!(printable(&to_new_latin("Toʻlov: naqd, chegirma, shtrix-kod")), "To'lov: naqd, chegirma, shtrix-kod");
    }
}

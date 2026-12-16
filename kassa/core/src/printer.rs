//! Печать на чековых принтерах ESC/POS: по сети, через COM-порт или через принтер Windows.

use crate::db::{Db, Receipt, Res, Shift};
use crate::i18n::{translit::printable, unit};
use crate::num::{self, MONEY, QTY};
use crate::t;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// none, network, serial или windows
    pub kind: String,
    /// 192.168.1.50:9100, COM3 или имя принтера в Windows
    pub target: String,
    pub baud: u32,
    /// Знаков в строке: 32 для ленты 58 мм, 48 для 80 мм.
    pub width: usize,
    /// Номер кодовой страницы CP866 в принтере, почти всегда 17.
    pub codepage: u8,
    pub auto: bool,
    pub drawer: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { kind: "none".into(), target: String::new(), baud: 9600, width: 48, codepage: 17, auto: true, drawer: false }
    }
}

/// В CP866 есть русские буквы и ў, но нет қ, ғ, ҳ: их заменяем похожими. Новую узбекскую латиницу
/// (ş, ç, ğ, ö) печатаем привычной: sh, ch, g', o' (translit::printable).
fn cp866(text: &str) -> Vec<u8> {
    printable(text)
        .chars()
        .map(|c| match c {
            ' '..='~' => c as u8,
            'А'..='Я' => (c as u32 - 'А' as u32) as u8 + 0x80,
            'а'..='п' => (c as u32 - 'а' as u32) as u8 + 0xA0,
            'р'..='я' => (c as u32 - 'р' as u32) as u8 + 0xE0,
            'Ё' => 0xF0,
            'ё' => 0xF1,
            'Ў' => 0xF6,
            'ў' => 0xF7,
            '№' => 0xFC,
            'Қ' => 0x8A,
            'қ' => 0xAA,
            'Ғ' => 0x83,
            'ғ' => 0xA3,
            'Ҳ' => 0x95,
            'ҳ' => 0xE5,
            'ʻ' | 'ʼ' | '‘' | '’' => b'\'',
            '«' | '»' | '“' | '”' => b'"',
            '–' | '—' | '−' => b'-',
            '²' => b'2',
            '\u{a0}' => b' ',
            _ => b'?',
        })
        .collect()
}

struct Page {
    bytes: Vec<u8>,
    width: usize,
}

impl Page {
    fn new(s: &Settings) -> Page {
        let mut bytes = vec![0x1B, b'@', 0x1B, b't', s.codepage];
        bytes.extend([0x1B, b'a', 0]);
        Page { bytes, width: s.width.clamp(24, 64) }
    }

    fn line(&mut self, text: &str) {
        self.bytes.extend(cp866(text));
        self.bytes.push(b'\n');
    }

    /// Перенос по словам, слишком длинное слово режется.
    fn wrap(&mut self, text: &str) {
        // Ширина считается по тому, что напечатается: ş — это две буквы sh.
        let text = printable(text);
        let mut line = String::new();
        for word in text.split_whitespace() {
            let mut word: Vec<char> = word.chars().collect();
            if !line.is_empty() && line.chars().count() + 1 + word.len() > self.width {
                self.line(&std::mem::take(&mut line));
            }
            while word.len() > self.width {
                let rest = word.split_off(self.width);
                self.line(&word.iter().collect::<String>());
                word = rest;
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.extend(word);
        }
        if !line.is_empty() {
            self.line(&line);
        }
    }

    fn center(&mut self, text: &str) {
        self.bytes.extend([0x1B, b'a', 1]);
        self.wrap(text);
        self.bytes.extend([0x1B, b'a', 0]);
    }

    /// Подпись слева, значение справа.
    fn pair(&mut self, left: &str, right: &str) {
        let (left, right) = (printable(left), printable(right));
        let space = self.width.saturating_sub(left.chars().count() + right.chars().count()).max(1);
        self.line(&format!("{left}{}{right}", " ".repeat(space)));
    }

    fn rule(&mut self) {
        self.line(&"-".repeat(self.width));
    }

    fn big(&mut self, on: bool) {
        // Двойная высота и жирный: ширина строки не меняется.
        self.bytes.extend([0x1D, b'!', if on { 0x01 } else { 0 }, 0x1B, b'E', on as u8]);
    }

    fn qr(&mut self, text: &str) {
        let length = (text.len() + 3) as u16;
        self.bytes.extend([0x1B, b'a', 1]);
        self.bytes.extend([0x1D, b'(', b'k', 4, 0, b'1', b'A', b'2', 0]);
        self.bytes.extend([0x1D, b'(', b'k', 3, 0, b'1', b'C', 8]);
        self.bytes.extend([0x1D, b'(', b'k', length as u8, (length >> 8) as u8, b'1', b'P', b'0']);
        self.bytes.extend(text.as_bytes());
        self.bytes.extend([0x1D, b'(', b'k', 3, 0, b'1', b'Q', b'0']);
        self.bytes.extend([0x1B, b'a', 0]);
    }

    fn finish(mut self) -> Vec<u8> {
        self.bytes.extend(b"\n\n\n\n");
        self.bytes.extend([0x1D, b'V', 1]);
        self.bytes
    }
}

/// «2026-12-08T14:05:00+05:00» -> «08.12.2026 14:05»
fn pretty_time(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso).map_or(iso.into(), |t| t.format("%d.%m.%Y %H:%M").to_string())
}

fn header(page: &mut Page, db: &Db) -> Res<()> {
    for key in ["company", "store", "address"] {
        page.center(&db.text(key)?);
    }
    let tin = db.text("tin")?;
    if !tin.is_empty() {
        page.center(&t!("ИНН {tin}", tin = tin));
    }
    page.rule();
    Ok(())
}

pub fn receipt_bytes(db: &Db, s: &Settings, r: &Receipt) -> Res<Vec<u8>> {
    let mut page = Page::new(s);
    if s.drawer && r.cash > 0 {
        page.bytes.extend([0x1B, b'p', 0, 25, 250]);
    }
    header(&mut page, db)?;
    let sum = |v: i64| num::pretty(v, MONEY);
    let title = if r.kind == "sale" {
        t!("Чек №{number}", number = r.number)
    } else {
        t!("Возврат №{number}", number = r.number)
    };
    page.pair(&title, &pretty_time(&r.sold_at));
    page.pair(&t!("Касса"), &db.text("device")?);
    page.pair(&t!("Кассир"), &r.cashier);
    page.rule();
    for item in &r.items {
        page.wrap(&item.name);
        let count = format!("  {} {} x {}", num::pretty(item.qty, QTY), unit(&item.unit), sum(item.price));
        page.pair(&count, &sum(num::line_total(item.price, item.qty)));
    }
    page.rule();
    if r.discount > 0 {
        page.pair(&t!("Скидка"), &format!("-{}", sum(r.discount)));
    }
    page.big(true);
    page.pair(&if r.kind == "sale" { t!("ИТОГО") } else { t!("ВОЗВРАЩЕНО") }, &sum(r.total));
    page.big(false);
    if r.card > 0 {
        page.pair(&t!("Картой"), &sum(r.card));
    }
    if r.cash > 0 {
        page.pair(&t!("Наличными"), &sum(r.given));
        if r.given > r.cash {
            page.pair(&t!("Сдача"), &sum(r.given - r.cash));
        }
    }
    page.rule();
    match &r.fiscal {
        Some(f) => {
            page.pair(&t!("Терминал"), &f.terminal);
            page.pair(&t!("Фискальный чек"), &f.number);
            page.pair(&t!("Фискальный признак"), &f.sign);
            page.qr(&f.url);
        }
        None => page.center(&t!("НЕФИСКАЛЬНЫЙ ЧЕК")),
    }
    Ok(page.finish())
}

pub fn shift_bytes(db: &Db, s: &Settings, shift: &Shift) -> Res<Vec<u8>> {
    let mut page = Page::new(s);
    header(&mut page, db)?;
    let sum = |v: i64| num::pretty(v, MONEY);
    page.center(&t!("Смена №{number}", number = shift.number));
    page.pair(&t!("Открыта"), &pretty_time(&shift.opened_at));
    if let Some(closed) = &shift.closed_at {
        page.pair(&t!("Закрыта"), &pretty_time(closed));
    }
    page.pair(&t!("Кассир"), &db.text("cashier")?);
    page.rule();
    let (cash, card) = (format!("  {}", t!("наличными")), format!("  {}", t!("картой")));
    page.pair(&t!("Чеков продажи"), &shift.sales.to_string());
    page.pair(&cash, &sum(shift.cash_sales));
    page.pair(&card, &sum(shift.card_sales));
    page.pair(&t!("Чеков возврата"), &shift.returns.to_string());
    page.pair(&cash, &sum(shift.cash_returns));
    page.pair(&card, &sum(shift.card_returns));
    page.rule();
    page.pair(&t!("Было наличных"), &sum(shift.opening_cash));
    page.pair(&t!("Должно быть"), &sum(shift.expected_cash));
    if let Some(cash) = shift.closing_cash {
        page.pair(&t!("Пересчитано"), &sum(cash));
        page.pair(&t!("Разница"), &sum(cash - shift.expected_cash));
    }
    page.rule();
    page.center(&t!("НЕФИСКАЛЬНЫЙ ОТЧЁТ"));
    Ok(page.finish())
}

/// «Проверить печать» в настройках: весь русский алфавит, Ўў и номер кодовой страницы. Буквы ровные —
/// номер подходит; вместо них знаки или иероглифы — нужен другой номер. Қ, Ғ, Ҳ на листке не пишем:
/// в CP866 их нет, они вышли бы как К, Г, Х и только запутали бы. Подписи на языке кассы, буквы
/// для проверки — всегда весь алфавит CP866.
pub fn test_bytes(s: &Settings) -> Vec<u8> {
    let mut page = Page::new(s);
    page.center(&t!("Ombor Касса"));
    page.center(&t!("Проверка печати"));
    page.center(&t!("Кодовая страница {number}", number = s.codepage));
    page.rule();
    page.line("АБВГДЕЁЖЗИЙКЛМНОП");
    page.line("РСТУФХЦЧШЩЪЫЬЭЮЯ");
    page.line("абвгдеёжзийклмноп");
    page.line("рстуфхцчшщъыьэюя");
    page.line("Ўў  №123  1 234,50 сум");
    page.wrap(&t!("Узбекские q, g', h печатаются как К, Г, Х: в CP866 их нет."));
    page.rule();
    page.pair(&t!("Слева"), &t!("Справа"));
    page.rule();
    page.wrap(&t!("Буквы ровные: номер подходит. Вместо букв знаки: выберите в настройках другой номер."));
    page.finish()
}

pub fn send(s: &Settings, bytes: &[u8]) -> Res<()> {
    match s.kind.as_str() {
        "none" => Err(t!("Принтер не настроен")),
        "network" => {
            let target = if s.target.contains(':') { s.target.clone() } else { format!("{}:9100", s.target) };
            let problem = |e: std::io::Error| t!("Принтер {printer} не отвечает ({error})", printer = target, error = e);
            let address = target.to_socket_addrs().map_err(problem)?.next().ok_or_else(|| t!("Неверный адрес принтера"))?;
            let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(problem)?;
            stream.set_write_timeout(Some(Duration::from_secs(5))).map_err(problem)?;
            stream.write_all(bytes).map_err(problem)
        }
        "serial" => {
            let mut port = serialport::new(&s.target, s.baud)
                .timeout(Duration::from_secs(5))
                .open()
                .map_err(|e| t!("Порт {port} не открылся ({error})", port = s.target, error = e))?;
            port.write_all(bytes).and_then(|_| port.flush()).map_err(|e| t!("Принтер не отвечает ({error})", error = e))
        }
        "windows" => spooler::send(&s.target, bytes),
        other => Err(t!("Неизвестный вид принтера: {kind}", kind = other)),
    }
}

/// Имена для списка в настройках.
pub fn available() -> serde_json::Value {
    let ports: Vec<String> = serialport::available_ports().unwrap_or_default().into_iter().map(|p| p.port_name).collect();
    serde_json::json!({"windows": spooler::list(), "serial": ports})
}

#[cfg(windows)]
mod spooler {
    //! Байты ESC/POS уходят в очередь печати Windows без обработки драйвером (RAW).
    use crate::t;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Graphics::Printing::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    pub fn send(name: &str, bytes: &[u8]) -> Result<(), String> {
        let problem = |step: String| {
            let e = std::io::Error::last_os_error();
            t!("Принтер «{printer}»: {step} ({error})", printer = name, step = step, error = e)
        };
        let (printer, title, raw) = (wide(name), wide(&t!("Ombor чек")), wide("RAW"));
        let mut handle = unsafe { std::mem::zeroed() };
        // SAFETY: строки завершены нулём и живут до конца функции, handle закрывается ниже.
        unsafe {
            if OpenPrinterW(printer.as_ptr(), &mut handle, null()) == 0 {
                return Err(problem(t!("не открывается")));
            }
            let info =
                DOC_INFO_1W { pDocName: title.as_ptr() as *mut _, pOutputFile: null_mut(), pDatatype: raw.as_ptr() as *mut _ };
            let mut result = Ok(());
            if StartDocPrinterW(handle, 1, &info) == 0 {
                result = Err(problem(t!("не принимает задание")));
            } else {
                let mut written = 0;
                let ok = StartPagePrinter(handle) != 0
                    && WritePrinter(handle, bytes.as_ptr() as *const _, bytes.len() as u32, &mut written) != 0;
                if !ok || written as usize != bytes.len() {
                    result = Err(problem(t!("не печатает")));
                }
                EndPagePrinter(handle);
                EndDocPrinter(handle);
            }
            ClosePrinter(handle);
            result
        }
    }

    pub fn list() -> Vec<String> {
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let (mut size, mut count) = (0, 0);
        // SAFETY: первый вызов узнаёт размер, второй пишет не больше size байт в выровненный буфер.
        unsafe {
            EnumPrintersW(flags, null(), 4, null_mut(), 0, &mut size, &mut count);
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            if size == 0 || EnumPrintersW(flags, null(), 4, buffer.as_mut_ptr() as *mut u8, size, &mut size, &mut count) == 0 {
                return vec![];
            }
            let rows = std::slice::from_raw_parts(buffer.as_ptr() as *const PRINTER_INFO_4W, count as usize);
            rows.iter()
                .map(|row| {
                    let length = (0..).take_while(|i| *row.pPrinterName.add(*i) != 0).count();
                    String::from_utf16_lossy(std::slice::from_raw_parts(row.pPrinterName, length))
                })
                .collect()
        }
    }
}

#[cfg(not(windows))]
mod spooler {
    pub fn send(_: &str, _: &[u8]) -> Result<(), String> {
        Err(crate::t!("Печать через принтер Windows работает только в Windows"))
    }

    pub fn list() -> Vec<String> {
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_russian_and_uzbek() {
        assert_eq!(cp866("Аяпр№ё"), [0x80, 0xEF, 0xAF, 0xE0, 0xFC, 0xF1]);
        assert_eq!(cp866("ўқ oʻ"), [0xF7, 0xAA, b' ', b'o', b'\'']);
    }

    #[test]
    fn test_page_has_whole_alphabet() {
        let s = Settings { width: 32, codepage: 59, ..Settings::default() };
        let bytes = test_bytes(&s);
        assert_eq!(bytes[..5], [0x1B, b'@', 0x1B, b't', 59]);
        // А–Я, а–п, р–я, Ё ё, Ў ў: все буквы CP866, ни одного «?».
        for b in (0x80..=0xAF).chain(0xE0..=0xF1).chain([0xF6, 0xF7]) {
            assert!(bytes.contains(&b), "нет байта {b:#x}");
        }
        assert!(!bytes.contains(&b'?'));
        // Видимые знаки строки: без ESC @, ESC t n, ESC a n и GS V n.
        let visible = |line: &[u8]| {
            let (mut count, mut i) = (0, 0);
            while i < line.len() {
                match line[i] {
                    0x1B if line.get(i + 1) == Some(&b'@') => i += 2,
                    0x1B | 0x1D => i += 3,
                    _ => (count, i) = (count + 1, i + 1),
                }
            }
            count
        };
        for line in bytes.split(|b| *b == b'\n') {
            assert!(visible(line) <= 32, "{line:?}");
        }
    }

    /// Чек и отчёт смены на языке кассы: продажа «Чай», 2 шт по 15 000, оплата наличными 50 000.
    fn printed(locale: crate::i18n::Locale) -> (String, Vec<u8>) {
        use crate::db::{Cart, CartLine};
        use serde_json::json;
        let mut db = Db::memory().unwrap();
        let goods = json!([{"id": 1, "name": "Choy", "sku": "", "unit": "шт", "whole": true, "price": "15000.00", "barcodes": [], "active": true}]);
        db.save_catalog(goods.as_array().unwrap(), "c1").unwrap();
        db.save_stock(&json!({"store": {"1": "10.000"}, "warehouses": []})).unwrap();
        for (key, value) in [("company", "Ombor MChJ"), ("store", "Chilonzor"), ("device", "Kassa 1"), ("tin", "123456789")] {
            db.set(key, value).unwrap();
        }
        db.open_shift(0).unwrap();
        let cart = Cart {
            lines: vec![CartLine { product: 1, qty: 2000, mark: String::new() }],
            discount: 0,
            card: 0,
            given: 5_000_000,
            expected_total: 3_000_000,
        };
        let receipt = db.sell(&cart, &crate::fiscal::NoFiscal).unwrap();
        let shift = db.close_shift(5_000_000).unwrap();
        let s = Settings { width: 32, ..Settings::default() };
        crate::i18n::with_locale(locale, || {
            let mut bytes = receipt_bytes(&db, &s, &receipt).unwrap();
            bytes.extend(shift_bytes(&db, &s, &shift).unwrap());
            bytes.extend(test_bytes(&s));
            // Только видимые знаки: ESC/GS-команды и их аргументы не текст.
            let text: String = bytes
                .iter()
                .map(|b| match b {
                    0x80..=0xAF => char::from_u32(0x410 + u32::from(*b) - 0x80).unwrap(),
                    0xE0..=0xEF => char::from_u32(0x440 + u32::from(*b) - 0xE0).unwrap(),
                    0xF6 => 'Ў',
                    0xF7 => 'ў',
                    0xFC => '№',
                    b' '..=b'~' | b'\n' => *b as char,
                    _ => '·',
                })
                .collect();
            (text, bytes)
        })
    }

    #[test]
    fn new_latin_prints_as_classic_latin() {
        let (text, bytes) = printed(crate::i18n::Locale::UzNew);
        // Каталог uz-new: Çek, ştrix, töl… — на ленте sh, ch, g', o'.
        assert!(text.contains("NOFISKAL CHEK"), "{text}");
        assert!(text.contains("NOFISKAL HISOBOT"), "{text}");
        assert!(text.contains("2 dona x 15 000"), "{text}");
        assert!(text.contains("Qaytim"), "{text}");
        assert!(text.contains("Chop etishni tekshirish"), "{text}");
        assert!(text.contains("Bo'lishi kerak"), "{text}");
        assert!(text.contains("STIR 123456789"), "{text}");
        assert!(!bytes.contains(&b'?'), "{text}");
    }

    #[test]
    fn uzbek_cyrillic_prints_without_missing_letters() {
        let (text, bytes) = printed(crate::i18n::Locale::UzCyrl);
        assert!(text.contains("НОФИСКАЛ ЧЕК"), "{text}");
        // Ҳ в CP866 нет: ҲИСОБОТ печатается через Х.
        assert!(text.contains("НОФИСКАЛ ХИСОБОТ"), "{text}");
        assert!(text.contains("Кайтим"), "{text}");
        assert!(text.contains("2 дона x 15 000"), "{text}");
        assert!(!bytes.contains(&b'?'), "{text}");
    }

    #[test]
    fn english_receipt() {
        let (text, bytes) = printed(crate::i18n::Locale::En);
        assert!(text.contains("NON-FISCAL RECEIPT") && text.contains("TOTAL") && text.contains("2 pcs x 15 000"), "{text}");
        assert!(!bytes.contains(&b'?'), "{text}");
    }

    #[test]
    fn lines_fit_the_paper() {
        let mut page = Page { bytes: vec![], width: 32 };
        page.wrap("Порошок стиральный автомат для цветного белья Сверхдлинноеназваниебезпробеловвообще, 3 кг");
        page.pair("ИТОГО", "1 234 567");
        for line in page.bytes.split(|b| *b == b'\n') {
            assert!(line.len() <= 32);
        }
    }
}

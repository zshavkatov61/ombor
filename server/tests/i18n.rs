//! Языки: словари против кода (нет лишних ключей, нет непереведённых строк, места
//! подстановки и ссылки на месте), uz-Cyrl и uz-new построены из uz, выбор языка
//! (выбор пользователя, cookie, Accept-Language), кабинет на английском и в новой
//! латинице, ошибки API на языке кассы, админка по-русски.
//!
//! Словари uz-Cyrl.json и uz-new.json после правки uz.json пересобираются так:
//! `I18N_WRITE=1 cargo test --test i18n generated_catalogs_follow_uz`.

#[path = "admin_support/mod.rs"]
mod admin;
#[path = "apikit/mod.rs"]
mod apikit;
mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use common::*;
use diesel::prelude::*;
use ombor::i18n::{self, Locale, translit};
use ombor::schema::*;
use serde_json::{Map, Value, json};
use support::*;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const CATALOGS: [(Locale, &str); 4] =
    [(Locale::En, "en"), (Locale::Uz, "uz"), (Locale::UzCyrl, "uz-Cyrl"), (Locale::UzNew, "uz-new")];

/// Русские строки кода, которые не показываются ни кабинету, ни кассе: подписи только для
/// админки, служебные ошибки шаблонов, описания адресов API, слова, по которым загрузка Excel
/// узнаёт столбцы и значения (их переводы она узнаёт сама).
const NOT_SHOWN: &[&str] = &[
    "Tauri (установщик)",
    "GPUI (один .exe)",
    "Минимальный остаток товара в месте программы. Задаёт менеджер места или руководитель компании.",
    "Убирает товар из касс и складов. Подтверждает менеджер склада или руководитель компании.",
    "date: не время: {text}",
    "нет адреса {name} с аргументами {args:?}",
    "Нет такого файла",
    "наименование",
    "товар",
    "ед.",
    "ед",
    "ед. изм.",
    "единица измерения",
    "цена",
    "цена закупки",
    "закупка",
    "штрихкод",
    "икпу (mxik)",
    "маркированный товар",
    "е",
    "м2",
    "безндс",
    "истина",
    "ложь",
    "наименование товара",
    "кол-во",
    "кол.",
    "кол",
    "факт",
    "Касса выходит: сервер забывает её сессию.",
    "Изменения каталога с прошлого раза. Без cursor отдаёт весь каталог.",
    "Остатки своего места, а магазину ещё и подключённых складов, одним ответом.",
    "Смены и чеки с кассы. Ошибка в одном чеке не мешает принять остальные.",
    "Обновление для updater-а Tauri: 204, если обновлять нечего.\n\nОткрыт без входа: экран входа тоже проверяет обновления. \
     Установщик кассы не секрет,\nа подменить его нельзя: касса проверяет подпись нашим ключом.",
    "Приходы склада. POST проводит приход со сканера; повтор с тем же uuid вернёт уже проведённый.",
    "Новый товар по штрихкоду, которого нет в каталоге. Остальное можно дополнить в кабинете.",
    "Оприходование и списание в программе. Остаток меняет менеджер места: за другого вошедшего он вводит свой логин и \
     пароль. Повтор с тем же uuid вернёт уже проведённое.",
    "Кто вошёл в программу: имя, роль, место, компьютер и когда вошёл.",
    "Смена своего пароля. Остальные сессии программы и кабинета завершаются, эта остаётся.",
];

/// Код, тексты которого не видит ни кабинет, ни касса: админка (она по-русски), команды,
/// настройки, демо-данные, схема, миграции и сам модуль языков.
const NOT_SCANNED: &[&str] = &[
    "src/admin",
    "src/cli.rs",
    "src/config.rs",
    "src/cabinet/seed.rs",
    "src/db.rs",
    "src/events.rs",
    "src/schema.rs",
    "src/i18n",
];

/// Вызовы, строки которых пишутся в журнал или в панику, а не пользователю.
const LOG_CONTEXT: &[&str] = &["tracing::", "anyhow!", "#[error", ".expect(", "panic!", "unreachable!", "assert", "bail!"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn catalog_file(name: &str) -> PathBuf {
    root().join("i18n").join(format!("{name}.json"))
}

fn read_catalog(name: &str) -> Map<String, Value> {
    let text = std::fs::read_to_string(catalog_file(name)).unwrap();
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}.json: {e}"))
}

fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c))
}

/// Строковые литералы Rust с куском оператора перед ними. Тесты (после #[cfg(test)]) и
/// комментарии пропускаются.
fn rust_literals(source: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = source.chars().collect();
    let text = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let mut out = Vec::new();
    let (mut i, mut statement) = (0, 0);
    while i < chars.len() {
        let rest_starts = |s: &str| s.chars().enumerate().all(|(k, c)| chars.get(i + k) == Some(&c));
        let c = chars[i];
        if rest_starts("//") {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if rest_starts("/*") {
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if rest_starts("#[cfg(test)]") {
            break;
        }
        if matches!(c, ';' | '{' | '}') {
            statement = i + 1;
        }
        let ident_before = i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
        if c == 'r' && !ident_before && matches!(chars.get(i + 1), Some('"') | Some('#')) {
            let mut j = i + 1;
            let mut hashes = 0;
            while chars.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if chars.get(j) == Some(&'"') {
                let start = j + 1;
                let mut end = start;
                while end < chars.len() && !(chars[end] == '"' && (0..hashes).all(|k| chars.get(end + 1 + k) == Some(&'#'))) {
                    end += 1;
                }
                out.push((text(start, end), text(statement, i)));
                i = end + 1 + hashes;
                continue;
            }
        }
        if c == '\'' {
            // Символ ('"', '\'', '\u{a0}') или время жизни ('a).
            if chars.get(i + 1) == Some(&'\\') {
                let mut j = i + 2;
                while j < chars.len() && chars[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
            } else if chars.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
            continue;
        }
        if c == '"' {
            let mut j = i + 1;
            let mut value = String::new();
            while j < chars.len() && chars[j] != '"' {
                if chars[j] == '\\' {
                    let next = chars.get(j + 1).copied().unwrap_or_default();
                    match next {
                        '\n' => {
                            j += 2;
                            while j < chars.len() && chars[j].is_whitespace() {
                                j += 1;
                            }
                            continue;
                        }
                        'n' => value.push('\n'),
                        't' => value.push('\t'),
                        '0' => value.push('\0'),
                        '"' | '\\' | '\'' => value.push(next),
                        other => {
                            value.push('\\');
                            value.push(other);
                        }
                    }
                    j += 2;
                    continue;
                }
                value.push(chars[j]);
                j += 1;
            }
            out.push((value, text(statement, i)));
            i = j + 1;
            continue;
        }
        i += 1;
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Русские строки кода, которые видит пользователь кабинета или кассы.
fn code_texts() -> BTreeSet<String> {
    let mut files = Vec::new();
    rust_files(&root().join("src"), &mut files);
    let mut texts = BTreeSet::new();
    for file in files {
        let relative = file.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/");
        if NOT_SCANNED.iter().any(|skip| relative.starts_with(skip)) {
            continue;
        }
        for (literal, context) in rust_literals(&std::fs::read_to_string(&file).unwrap()) {
            if has_cyrillic(&literal) && !LOG_CONTEXT.iter().any(|mark| context.contains(mark)) {
                texts.insert(literal);
            }
        }
    }
    texts
}

/// Ключи шаблонов кабинета: аргументы _("…") и _html('…').
fn template_texts() -> BTreeSet<String> {
    let mut texts = BTreeSet::new();
    for entry in std::fs::read_dir(root().join("templates/cabinet")).unwrap() {
        let source: Vec<char> = std::fs::read_to_string(entry.unwrap().path()).unwrap().chars().collect();
        let mut i = 0;
        while i < source.len() {
            let before_ok = i == 0 || !(source[i - 1].is_alphanumeric() || source[i - 1] == '_');
            let call = ["_(", "_html("].iter().find(|name| name.chars().enumerate().all(|(k, c)| source.get(i + k) == Some(&c)));
            let Some(call) = call.filter(|_| before_ok) else {
                i += 1;
                continue;
            };
            let mut j = i + call.len();
            while source.get(j).is_some_and(|c| c.is_whitespace()) {
                j += 1;
            }
            let Some(&quote) = source.get(j).filter(|c| **c == '"' || **c == '\'') else {
                i += 1;
                continue;
            };
            let mut value = String::new();
            j += 1;
            while j < source.len() && source[j] != quote {
                if source[j] == '\\' {
                    j += 1;
                }
                value.push(source[j]);
                j += 1;
            }
            texts.insert(value);
            i = j + 1;
        }
    }
    texts
}

#[test]
fn catalogs_cover_the_code_and_nothing_else() {
    let templates = template_texts();
    let code = code_texts();
    assert!(templates.len() > 300 && code.len() > 300, "сканер нашёл слишком мало: {} {}", templates.len(), code.len());
    let mut needed: BTreeSet<String> = templates.union(&code).cloned().collect();
    for text in NOT_SHOWN {
        assert!(needed.contains(*text), "NOT_SHOWN устарел, в коде больше нет: {text:?}");
        needed.remove(*text);
    }
    for (_, name) in CATALOGS {
        let catalog = read_catalog(name);
        let missing: Vec<&String> = needed.iter().filter(|text| !catalog.contains_key(*text)).collect();
        assert!(missing.is_empty(), "{name}.json: нет перевода для {} строк:\n{missing:#?}", missing.len());
        let stale: Vec<&String> = catalog.keys().filter(|key| !needed.contains(*key)).collect();
        assert!(stale.is_empty(), "{name}.json: ключей нет в коде (строку поменяли или удалили):\n{stale:#?}");
    }
}

#[test]
fn translations_keep_placeholders_markup_and_script() {
    for (locale, name) in CATALOGS {
        for (key, value) in read_catalog(name) {
            let value = value.as_str().unwrap_or_else(|| panic!("{name}.json: {key:?} не строка"));
            assert!(!value.trim().is_empty(), "{name}.json: пустой перевод {key:?}");
            let mut want = i18n::placeholders(&key);
            let mut got = i18n::placeholders(value);
            want.sort();
            got.sort();
            assert_eq!(want, got, "{name}.json: места подстановки {key:?} → {value:?}");
            for tag in ["<a ", "</a>"] {
                assert_eq!(key.matches(tag).count(), value.matches(tag).count(), "{name}.json: разметка {key:?} → {value:?}");
            }
            // Перевод, а не копия русского: кириллица бывает только в узбекской кириллице.
            if locale != Locale::UzCyrl {
                assert!(!has_cyrillic(value), "{name}.json: кириллица в переводе {key:?} → {value:?}");
            }
            if locale.is_uzbek() {
                assert!(!value.contains('\''), "{name}.json: вместо «'» пишется ʻ или ʼ: {value:?}");
            }
        }
    }
}

#[test]
fn generated_catalogs_follow_uz() {
    let uz = read_catalog("uz");
    let new_latin = |_: &str, uz: &str| translit::to_new_latin(uz);
    for (name, convert) in [("uz-Cyrl", &translit::cyrillic_entry as &dyn Fn(&str, &str) -> String), ("uz-new", &new_latin)] {
        let built: Map<String, Value> = uz
            .iter()
            .map(|(key, value)| (key.clone(), Value::String(convert(key, value.as_str().unwrap_or_default()))))
            .collect();
        let text = format!("{}\n", serde_json::to_string_pretty(&built).unwrap());
        if std::env::var_os("I18N_WRITE").is_some() {
            std::fs::write(catalog_file(name), text).unwrap();
            continue;
        }
        let current = std::fs::read_to_string(catalog_file(name)).unwrap();
        assert!(
            current == text,
            "{name}.json не совпадает с транслитерацией uz.json: I18N_WRITE=1 cargo test --test i18n generated_catalogs_follow_uz"
        );
    }
}

#[test]
fn dates_and_relative_time_per_language() {
    let moment = chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap().and_hms_opt(9, 5, 0).unwrap();
    let format = |locale| i18n::with(locale, || ombor::web::templates::django_format(&moment, "j E Y, H:i"));
    assert_eq!(format(Locale::Ru), "14 декабря 2026, 09:05");
    assert_eq!(format(Locale::En), "14 December 2026, 09:05");
    assert_eq!(format(Locale::Uz), "14 dekabr 2026, 09:05");
    assert_eq!(format(Locale::UzCyrl), "14 декабр 2026, 09:05");
    let now = ombor::time::parse_aware("2026-12-14T09:38:48+00:00").unwrap();
    let ago = ombor::time::parse_aware("2026-12-14T09:33:48+00:00").unwrap();
    let later = ombor::time::parse_aware("2026-12-16T10:38:48+00:00").unwrap();
    let natural = ombor::cabinet::filters::natural_time_in;
    assert_eq!(natural(Locale::Ru, ago, now), "5\u{a0}минут назад");
    assert_eq!(natural(Locale::En, ago, now), "5\u{a0}minutes ago");
    assert_eq!(natural(Locale::Uz, ago, now), "5\u{a0}daqiqa oldin");
    assert_eq!(natural(Locale::UzNew, later, now), "2\u{a0}kun, 1\u{a0}soatdan keyin");
    assert_eq!(natural(Locale::En, now, now), "now");
}

#[test]
fn texts_from_code_are_recognised() {
    let tr = |locale, text: &str| i18n::translate(locale, text).into_owned();
    // Ошибка учёта с вложенным переводом единицы и чужими названиями как есть.
    assert_eq!(tr(Locale::En, "«Чай»: в «Склад 1» есть 2 шт, а нужно 5."), "“Чай”: “Склад 1” has 2 pcs, but 5 is needed.");
    assert_eq!(tr(Locale::Uz, "Документ уже обработан: в пути."), "Hujjat allaqachon koʻrib chiqilgan: yoʻlda.");
    assert_eq!(tr(Locale::UzCyrl, "Склад закрыт."), "Омбор ёпилган.");
    assert_eq!(tr(Locale::En, "Отменить нельзя. Приход уже отменён."), "Cannot cancel. The goods receipt is already canceled.");
    assert_eq!(tr(Locale::En, "Нет единицы «штук». Можно: шт, кг, л."), "There is no unit “штук”. Allowed: pcs, kg, l.");
    assert_eq!(tr(Locale::En, "Неверный номер компьютера."), "Invalid computer number.");
    // Несколько ошибок пароля одной строкой (так их отдаёт смена пароля в программе).
    assert_eq!(
        tr(Locale::En, "Введённый пароль слишком широко распространён. Введённый пароль состоит только из цифр."),
        "The password is too common. The password consists only of digits."
    );
    // Русский — без изменений, незнакомое — как есть.
    assert_eq!(tr(Locale::Ru, "Склад закрыт."), "Склад закрыт.");
    assert_eq!(tr(Locale::En, "Склад 7"), "Склад 7");
}

// --- Выбор языка в кабинете ---------------------------------------------------------

fn browser_with(header: Option<&str>, cookie: Option<&str>) -> Browser {
    let browser = Browser::new();
    if let Some(code) = cookie {
        browser.jar.add_cookie_str(&format!("{}={code}; Path=/", i18n::COOKIE), &server().base.parse().unwrap());
    }
    if let Some(value) = header {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::ACCEPT_LANGUAGE, value.parse().unwrap());
        headers.insert(reqwest::header::USER_AGENT, CHROME.parse().unwrap());
        let http = reqwest::Client::builder()
            .cookie_provider(browser.jar.clone())
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        return Browser { http, jar: browser.jar, csrf: browser.csrf };
    }
    browser
}

fn set_language(user: &ombor::models::User, code: &str) {
    diesel::update(users_user::table.find(user.id)).set(users_user::language.eq(code)).execute(&mut conn()).unwrap();
}

fn language_of(user: &ombor::models::User) -> String {
    users_user::table.find(user.id).select(users_user::language).first(&mut conn()).unwrap()
}

#[tokio::test]
async fn login_page_follows_cookie_then_browser_language() {
    let page = Browser::new().get("/login/").await;
    assert!(page.contains("<html lang=\"ru\">") && page.contains("Вход в Ombor"), "{}", page.text);
    assert_eq!(page.headers["content-language"], "ru");
    let page = browser_with(Some("de-DE,de;q=0.9,en-US;q=0.8"), None).get("/login/").await;
    assert!(page.contains("<html lang=\"en\">") && page.contains("Log in to Ombor"), "{}", page.text);
    assert_eq!(page.headers["content-language"], "en");
    // Cookie выбора важнее языка браузера.
    let page = browser_with(Some("en"), Some("uz-new")).get("/login/").await;
    assert!(page.contains("Hisobingiz yöqmi?"), "{}", page.text);
    let page = browser_with(None, Some("uz-Cyrl")).get("/login/").await;
    assert!(page.contains("<html lang=\"uz-Cyrl\">") && page.contains("Ҳисобингиз йўқми?"), "{}", page.text);
    // Переключатель — свой список кнопок (не <select>): выбранный язык отмечен и виден на «таблетке».
    assert!(page.contains("<span class=\"lang-now\" lang=\"uz-Cyrl\">Ўзбекча</span>"), "{}", page.text);
    assert!(
        page.contains("name=\"language\" value=\"uz-Cyrl\" lang=\"uz-Cyrl\" aria-current=\"true\">Ўзбекча<svg"),
        "{}",
        page.text
    );
    assert!(page.contains("name=\"language\" value=\"en\" lang=\"en\">English<svg"), "{}", page.text);
    // Ошибка формы входа тоже на выбранном языке.
    let page = browser_with(None, Some("uz")).post("/login/", &[("username", "nobody_here"), ("password", "x")]).await;
    assert!(page.contains("Iltimos, toʻgʻri foydalanuvchi nomi va parolni kiriting."), "{}", page.text);
}

#[tokio::test]
async fn switcher_remembers_the_choice() {
    let w = make_world();
    // До входа: только cookie, возврат на безопасный next.
    let guest = Browser::new();
    let page = guest.post("/language/", &[("language", "en"), ("next", "/login/?next=/stock/")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(page.location.as_deref(), Some("/login/?next=/stock/"));
    let cookie = page.headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find(|v| v.starts_with("ombor_lang="));
    assert!(cookie.is_some_and(|c| c.starts_with("ombor_lang=en;") && c.contains("Max-Age=")), "{cookie:?}");
    assert!(guest.get("/login/").await.contains("Log in to Ombor"));
    // Чужой адрес возврата и непонятный язык: на главную, ничего не меняется.
    let page = guest.post("/language/", &[("language", "xx"), ("next", "https://evil.example/")]).await;
    assert_eq!(page.location.as_deref(), Some("/"));
    assert!(guest.get("/login/").await.contains("Log in to Ombor"));
    assert_eq!(guest.get("/language/").await.status, 405);
    // Вошедший: выбор пишется ему и действует в любом браузере, важнее cookie и браузера.
    let boss = Browser::force_login(&w.boss);
    let page = boss.post("/language/", &[("language", "uz-new"), ("next", "/profile/")]).await;
    assert_eq!(page.location.as_deref(), Some("/profile/"));
    assert_eq!(language_of(&w.boss), "uz-new");
    let other = browser_with(Some("en"), Some("ru"));
    other.adopt(&w.boss);
    let profile = other.get("/profile/").await;
    assert!(profile.contains("<html lang=\"uz-Latn\">") && profile.contains("Kabinet tili"), "{}", profile.text);
    assert_eq!(profile.headers["content-language"], "uz-new");
    // Без своего выбора у пользователя — снова cookie.
    set_language(&w.boss, "");
    assert!(other.get("/profile/").await.contains("Язык кабинета"));
}

#[tokio::test]
async fn cabinet_pages_in_english_and_new_latin() {
    let w = make_world();
    fill(&w);
    set_language(&w.boss, "en");
    let boss = Browser::force_login(&w.boss);
    let home = boss.get("/").await;
    assert_eq!(home.status, 200);
    for text in ["<html lang=\"en\">", "Overview", "Warehouses and stores", "Sessions", "Log out", "Sales by day, 30 days"] {
        assert!(home.contains(text), "нет {text:?}: {}", home.text);
    }
    assert!(!home.contains("Обзор") && !home.contains("Выйти"), "{}", home.text);
    // Сообщение после действия: русское в сессии, на странице — перевод.
    let page = boss.post("/places/new/store/", &[("name", "Shop on Navoi")]).await;
    assert_eq!(page.status, 302, "{}", page.text);
    let next = boss.get(page.location.as_deref().unwrap()).await;
    assert!(next.contains("“Shop on Navoi” is created. Now add a login for the staff."), "{}", next.text);
    // Ошибки формы и подписи полей.
    let page = boss.post("/products/new/", &[("name", ""), ("unit", "pcs"), ("sale_price", "x")]).await;
    assert!(page.contains("This field is required.") && page.contains("Enter a number."), "{}", page.text);
    assert!(page.contains(">pcs</option>") && page.contains("Sale price"), "{}", page.text);
    // Подписи из кода в таблицах: состояние перемещения, единицы, месяцы.
    let stock = boss.get("/stock/").await;
    assert!(stock.contains("Stock") && stock.contains("pcs"), "{}", stock.text);
    let receipts = boss.get("/receipts/").await;
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    assert!(months.iter().any(|m| receipts.contains(m)), "{}", receipts.text);

    set_language(&w.boss, "uz-new");
    let home = boss.get("/").await;
    for text in ["Umumiy köriniş", "Omborlar va dökonlar", "Çiqiş", "Seanslar"] {
        assert!(home.contains(text), "нет {text:?}: {}", home.text);
    }
    let products = boss.get("/products/").await;
    assert!(products.contains("Ştrix-kod") && products.contains("Mahsulot qöşiş"), "{}", products.text);
}

#[tokio::test]
async fn excel_export_follows_language_and_import_takes_any() {
    let w = make_world();
    set_language(&w.boss, "uz");
    let boss = Browser::force_login(&w.boss);
    let page = boss.get("/products/excel/").await;
    assert_eq!(page.status, 200);
    let disposition = page.headers["content-disposition"].to_str().unwrap().to_string();
    assert!(disposition.contains("filename*=UTF-8''Mahsulotlar"), "{disposition}");
    // CSV с заголовками по-английски и узбекскими «ha/yoʻq» загружается и у русского кабинета.
    set_language(&w.boss, "ru");
    let csv = "Name;Unit;Sale price;On sale\nYashil choy;dona;12000;yoʻq\n";
    let boundary = "----i18n";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"csrfmiddlewaretoken\"\r\n\r\n{}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"p.csv\"\r\nContent-Type: text/csv\r\n\r\n{csv}\r\n--{boundary}--\r\n",
        boss.csrf_now()
    );
    let page = boss
        .send(
            boss.http
                .post(url("/products/import/"))
                .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                .body(body),
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text);
    let (unit, active): (String, bool) = catalog_product::table
        .filter(catalog_product::company_id.eq(w.company.id))
        .filter(catalog_product::name.eq("Yashil choy"))
        .select((catalog_product::unit, catalog_product::is_active))
        .first(&mut conn())
        .unwrap();
    assert_eq!((unit.as_str(), active), ("pcs", false));
}

// --- API кассы ----------------------------------------------------------------------

#[tokio::test]
async fn api_answers_in_the_kassa_language() {
    let w = make_world();
    let kassa = apikit::Kassa::new();
    let login = |language: Option<&'static str>| {
        let mut request = kassa.request(reqwest::Method::POST, "login");
        if let Some(language) = language {
            request = request.header("Accept-Language", language);
        }
        request.json(&json!({"username": w.shop1_user.username, "password": "wrong", "device_uuid": uuid::Uuid::new_v4()}))
    };
    let response = login(Some("uz")).send().await.unwrap();
    assert_eq!(response.headers()["content-language"], "uz");
    let (status, body) = apikit::read(response).await;
    assert_eq!((status, body), (401, json!({"error": "Login yoki parol notoʻgʻri."})));
    let (_, body) = apikit::read(login(Some("uz-Cyrl")).send().await.unwrap()).await;
    assert_eq!(body, json!({"error": "Логин ёки парол нотўғри."}));
    let (_, body) = apikit::read(login(Some("en-US,en;q=0.9")).send().await.unwrap()).await;
    assert_eq!(body, json!({"error": "Wrong username or password."}));
    // Без заголовка — по-русски, как всегда.
    let response = login(None).send().await.unwrap();
    assert_eq!(response.headers()["content-language"], "ru");
    assert_eq!(apikit::read(response).await.1, json!({"error": "Неверный логин или пароль."}));

    // Ошибка учёта из сервиса, подписи состояний и неверный токен.
    let mut store = apikit::Kassa::enter(&w.shop1_user.username, uuid::Uuid::new_v4()).await;
    store.client = reqwest::Client::builder()
        .default_headers([(reqwest::header::ACCEPT_LANGUAGE, "uz-new".parse().unwrap())].into_iter().collect())
        .build()
        .unwrap();
    let (status, body) =
        store.post_json("adjustments", &json!({"uuid": uuid::Uuid::new_v4(), "kind": "writeoff", "items": []})).await;
    assert_eq!((status, body), (400, json!({"error": "Sababni körsating."})));
    let (status, body) = store.post_json("password", &json!({"old_password": "", "new_password": ""})).await;
    assert_eq!(status, 400);
    assert_eq!(body["detail"], "Eski parolni kiriting. Yangi parolni kiriting.");
    store.token = Some("broken".into());
    let (status, body) = store.get_json("profile").await;
    assert_eq!((status, body), (401, json!({"detail": "Kassa seansi yakunlandi. Qayta kiring."})));

    // Сокет: язык из рукопожатия, и для ответов самого сокета.
    let kassa = apikit::Kassa::enter(&w.shop1_user.username, uuid::Uuid::new_v4()).await;
    let mut request = apikit::socket_url().into_client_request().unwrap();
    request.headers_mut().insert("Authorization", format!("Token {}", kassa.token.unwrap()).parse().unwrap());
    request.headers_mut().insert("Accept-Language", "en".parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let answer = apikit::ask(&mut socket, 1, "GET", "nowhere", None).await;
    assert_eq!(answer["body"], json!({"error": "No such address."}), "{answer}");
    let answer = apikit::ask(&mut socket, 2, "POST", "transfers/999999/receive", Some(json!({}))).await;
    assert!(answer["body"]["detail"].is_string(), "{answer}");
}

// --- Админка ------------------------------------------------------------------------

#[tokio::test]
async fn admin_stays_russian() {
    let w = make_world();
    let root = format!("{}_root", w.prefix);
    let user = admin::staff(&mut conn(), &root, true, &[]);
    set_language(&user, "en");
    let browser = admin::Browser::login(&root).await;
    browser.jar.add_cookie_str(&format!("{}=en; Path=/", i18n::COOKIE), &server().base.parse().unwrap());
    let index = browser.get("/admin/").await;
    assert_eq!(index.status, 200);
    assert!(index.has("Выйти") && !index.has("Log out"), "{}", index.text());
    let users = browser.get(&format!("/admin/users/user/{}/change/", w.shop1_user.id)).await;
    assert!(users.has("Сохранить"), "{}", users.text());
    let months =
        ["January", "February", "March", "April", "June", "July", "August", "September", "October", "November", "December"];
    assert!(!months.iter().any(|m| users.text().contains(m)));
}

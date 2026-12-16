//! Язык кассы в настройках: выбор хранится, тексты кассы сразу на нём. Отдельный процесс: касса
//! здесь запускается целиком (сокет, обмен) и меняет язык всей кассы.

use kassa::i18n::Locale;

/// Язык из настроек кассы: выбор хранится, тексты кассы сразу на нём, неизвестный код — отказ.
#[test]
fn kassa_keeps_the_chosen_language() {
    let dir = std::env::temp_dir().join(format!("kassa-i18n-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let kassa = kassa::app::Kassa::start(&dir, |_| {}, None).unwrap();
    let shown = kassa.set_language("uz").unwrap();
    assert_eq!(shown["locale"], "uz");
    assert_eq!(shown["locales"].as_array().unwrap().len(), 5);
    assert_eq!(shown["catalog"]["Касса"], "Kassa");
    assert_eq!(kassa.update_install().unwrap_err(), "Yangilanishlar yoʻq");
    assert_eq!(kassa.set_language("uz-Latn").unwrap_err(), "Nomaʼlum til: uz-Latn");
    assert_eq!(kassa.language().unwrap()["locale"], "uz");
    drop(kassa);
    let db = kassa::db::Db::open(&dir.join("kassa.db")).unwrap();
    assert_eq!(db.text("language").unwrap(), "uz");
    kassa::i18n::set_locale(Locale::Ru);
    let _ = std::fs::remove_dir_all(dir);
}

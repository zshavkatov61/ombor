//! Обновление кассы: backend/tests/test_releases.py (KassaUpdate, KassaVersionOnSync), плюс
//! версии кассы на GPUI (app=gpui), которых у Django не было.
//!
//! Версии кассы общие для всех компаний, поэтому тесты файла идут по очереди и начинают
//! с пустого списка версий.

mod apikit;
mod common;

use apikit::*;
use common::*;
use diesel::prelude::*;
use ombor::events;
use ombor::models::{KassaRelease, release_app};
use ombor::schema::{companies_device, releases_kassarelease};
use ombor::time;
use serde_json::json;
use tokio::sync::{Mutex, MutexGuard};

static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

async fn alone() -> MutexGuard<'static, ()> {
    let guard = ONE_AT_A_TIME.lock().await;
    diesel::delete(releases_kassarelease::table).execute(&mut conn()).unwrap();
    guard
}

/// Версия, загруженная администратором (post_save сообщает кассам о выпущенной). Версия Tauri
/// вставляется без столбца app, как INSERT Django: значение по умолчанию в базе — tauri.
fn release(version: &str, published: bool) -> KassaRelease {
    insert_release(None, format!("kassa/Ombor_Kassa_{version}_x64-setup.exe"), version, published)
}

/// Версия кассы на GPUI: переносимый .exe вместо установщика.
fn gpui_release(version: &str, published: bool) -> KassaRelease {
    insert_release(Some(release_app::GPUI), format!("kassa/Ombor_Kassa_GPUI_{version}_x64-portable.exe"), version, published)
}

fn insert_release(app: Option<&str>, installer: String, version: &str, published: bool) -> KassaRelease {
    let conn = &mut conn();
    conn.transaction(|conn| {
        let saved = diesel::insert_into(releases_kassarelease::table)
            .values((
                app.map(|app| releases_kassarelease::app.eq(app)),
                releases_kassarelease::version.eq(version),
                releases_kassarelease::installer.eq(installer),
                releases_kassarelease::signature.eq(format!("sig-{version}")),
                releases_kassarelease::notes.eq(format!("Что нового в {version}")),
                releases_kassarelease::is_published.eq(published),
                releases_kassarelease::created_at.eq(time::now()),
            ))
            .returning(KassaRelease::as_returning())
            .get_result(conn)?;
        if published {
            events::notify_release(conn)?;
        }
        diesel::QueryResult::Ok(saved)
    })
    .unwrap()
}

async fn ask(version: &str, target: &str, arch: &str) -> reqwest::Response {
    Kassa::new().get(&format!("kassa/update?version={version}&target={target}&arch={arch}")).await
}

/// Запрос кассы на GPUI (или любой строки app) к kassa/update.
async fn ask_app(app: &str, version: &str) -> reqwest::Response {
    Kassa::new().get(&format!("kassa/update?version={version}&target=windows&arch=x86_64&app={app}")).await
}

#[tokio::test]
async fn nothing_to_update() {
    let _alone = alone().await;
    assert_eq!(ask("0.1.0", "windows", "x86_64").await.status(), 204);
    release("0.1.0", true);
    assert_eq!(ask("0.1.0", "windows", "x86_64").await.status(), 204);
    assert_eq!(ask("0.2.0", "windows", "x86_64").await.status(), 204);
}

#[tokio::test]
async fn newer_version_is_offered_with_signature() {
    let _alone = alone().await;
    let saved = release("0.2.0", true);
    let (status, data) = read(ask("0.1.0", "windows", "x86_64").await).await;
    assert_eq!(status, 200);
    assert_eq!(
        (&data["version"], &data["signature"], &data["notes"]),
        (&json!("0.2.0"), &json!("sig-0.2.0"), &json!("Что нового в 0.2.0"))
    );
    assert!(data["url"].as_str().unwrap().starts_with("http"), "{data}");
    // Формат как у Django: isoformat времени и ссылка хранилища на установщик.
    assert_eq!(data["pub_date"], json!(time::isoformat(saved.created_at)));
    assert_eq!(data["url"], "http://localhost:9000/ombor-bucket/kassa/Ombor_Kassa_0.2.0_x64-setup.exe");
    let keys: Vec<&String> = data.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["version", "notes", "pub_date", "url", "signature"]);
}

#[tokio::test]
async fn versions_compare_as_numbers_and_drafts_are_hidden() {
    let _alone = alone().await;
    release("0.9.0", true);
    release("0.10.0", true);
    release("0.11.0", false);
    let (_, data) = read(ask("0.9.5", "windows", "x86_64").await).await;
    assert_eq!(data["version"], "0.10.0");
}

#[tokio::test]
async fn only_windows_builds() {
    let _alone = alone().await;
    release("0.2.0", true);
    assert_eq!(ask("0.1.0", "darwin", "aarch64").await.status(), 204);
}

#[tokio::test]
async fn bad_token_does_not_block_the_check() {
    let _alone = alone().await;
    release("0.2.0", true);
    let kassa = Kassa { token: Some("stale".into()), ..Kassa::new() };
    let answer = kassa.get("kassa/update?version=0.1.0&target=windows&arch=x86_64").await;
    assert_eq!(answer.status(), 200);
}

#[tokio::test]
async fn stock_tells_latest_version() {
    let _alone = alone().await;
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    assert_eq!(kassa.get_json("stock").await.1["kassa_version"], "");
    release("0.3.0", true);
    assert_eq!(kassa.get_json("stock").await.1["kassa_version"], "0.3.0");
}

#[tokio::test]
async fn kassa_reports_its_version_after_update() {
    let _alone = alone().await;
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    let answer = kassa.request(reqwest::Method::GET, "stock").header("X-Kassa-Version", "0.3.0").send().await.unwrap();
    assert_eq!(answer.status(), 200);
    let version: String =
        companies_device::table.find(w.device.id).select(companies_device::app_version).first(&mut conn()).unwrap();
    assert_eq!(version, "0.3.0");
}

/// Без новой версии 204 без тела и без Content-Type, как Response(status=204) у DRF.
#[tokio::test]
async fn no_update_is_an_empty_204() {
    let _alone = alone().await;
    let answer = ask("0.1.0", "windows", "x86_64").await;
    assert_eq!(answer.status(), 204);
    assert!(answer.headers().get("content-type").is_none());
    assert_eq!(answer.headers()["allow"], "GET, OPTIONS");
    assert_eq!(answer.text().await.unwrap(), "");
    // Параметры строки запроса: побеждает последнее значение, как QueryDict.get.
    release("0.2.0", true);
    let both = Kassa::new().get("kassa/update?version=0.1.0&target=darwin&target=windows&arch=x86_64").await;
    assert_eq!(both.status(), 200);
    let (status, _) = read(Kassa::new().get("kassa/update?version=0.1.0&version=0.2.0&target=windows&arch=x86_64").await).await;
    assert_eq!(status, 204);
}

// ---------------------------------------------------------------- версии кассы на GPUI

#[tokio::test]
async fn tauri_release_is_the_default() {
    let _alone = alone().await;
    let saved = release("0.2.0", true);
    assert_eq!(saved.app, release_app::TAURI, "значение по умолчанию в базе");
}

#[tokio::test]
async fn gpui_gets_only_gpui_releases() {
    let _alone = alone().await;
    release("0.5.0", true);
    let saved = gpui_release("0.2.0", true);
    gpui_release("0.3.0", false);
    // Касса на GPUI: своя версия в том же виде, ссылка на загруженный .exe и его подпись.
    let (status, data) = read(ask_app("gpui", "0.1.0").await).await;
    assert_eq!(status, 200);
    assert_eq!(
        data,
        json!({
            "version": "0.2.0",
            "notes": "Что нового в 0.2.0",
            "pub_date": time::isoformat(saved.created_at),
            "url": "http://localhost:9000/ombor-bucket/kassa/Ombor_Kassa_GPUI_0.2.0_x64-portable.exe",
            "signature": "sig-0.2.0",
        })
    );
    let keys: Vec<&String> = data.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["version", "notes", "pub_date", "url", "signature"]);
    // Более новая версия Tauri кассе на GPUI не предлагается.
    assert_eq!(ask_app("gpui", "0.2.0").await.status(), 204);
    // Без app, с пустым или чужим app — касса на Tauri: только версии Tauri.
    for query in ["", "&app=", "&app=tauri", "&app=GPUI", "&app=other"] {
        let answer = Kassa::new().get(&format!("kassa/update?version=0.1.0&target=windows&arch=x86_64{query}")).await;
        let (status, data) = read(answer).await;
        assert_eq!((status, &data["version"]), (200, &json!("0.5.0")), "{query}");
        assert_eq!(data["url"], "http://localhost:9000/ombor-bucket/kassa/Ombor_Kassa_0.5.0_x64-setup.exe", "{query}");
    }
    // Только для Windows x86_64, как у Tauri.
    let answer = Kassa::new().get("kassa/update?version=0.1.0&target=darwin&arch=aarch64&app=gpui").await;
    assert_eq!(answer.status(), 204);
}

#[tokio::test]
async fn only_gpui_releases_leave_tauri_without_update() {
    let _alone = alone().await;
    gpui_release("0.2.0", true);
    assert_eq!(ask("0.1.0", "windows", "x86_64").await.status(), 204);
    assert_eq!(ask_app("gpui", "0.1.0").await.status(), 200);
}

#[tokio::test]
async fn versions_compare_within_one_app() {
    let _alone = alone().await;
    release("0.9.0", true);
    gpui_release("0.10.0", true);
    gpui_release("0.9.0", true);
    // Номер 0.9.0 есть у обеих программ: уникальность в пределах программы.
    assert_eq!(ask("0.9.5", "windows", "x86_64").await.status(), 204, "0.10.0 у GPUI, а не у Tauri");
    let (_, data) = read(ask_app("gpui", "0.9.5").await).await;
    assert_eq!(data["version"], "0.10.0");
    let (_, data) = read(ask("0.8.0", "windows", "x86_64").await).await;
    assert_eq!(data["version"], "0.9.0");
    assert!(data["url"].as_str().unwrap().ends_with("-setup.exe"), "{data}");
    // Повтор номера внутри одной программы база не пускает.
    let again = diesel::insert_into(releases_kassarelease::table)
        .values((
            releases_kassarelease::app.eq(release_app::GPUI),
            releases_kassarelease::version.eq("0.10.0"),
            releases_kassarelease::installer.eq("kassa/again.exe"),
            releases_kassarelease::signature.eq("sig"),
            releases_kassarelease::notes.eq(""),
            releases_kassarelease::is_published.eq(true),
            releases_kassarelease::created_at.eq(time::now()),
        ))
        .execute(&mut conn())
        .unwrap_err();
    assert!(ombor::db::is_unique_violation(&again), "{again}");
}

#[tokio::test]
async fn stock_tells_latest_version_of_own_app() {
    let _alone = alone().await;
    let w = make_world();
    let kassa = Kassa::enter(&format!("{}_shop1", w.prefix), w.device.uuid).await;
    release("0.3.0", true);
    gpui_release("0.1.0", true);
    assert_eq!(kassa.get_json("stock").await.1["kassa_version"], "0.3.0");
    assert_eq!(kassa.get_json("stock?app=gpui").await.1["kassa_version"], "0.1.0");
    gpui_release("0.4.0", true);
    assert_eq!(kassa.get_json("stock").await.1["kassa_version"], "0.3.0", "версия GPUI кассе на Tauri не видна");
    assert_eq!(kassa.get_json("stock?app=gpui").await.1["kassa_version"], "0.4.0");
}

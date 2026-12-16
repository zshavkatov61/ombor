//! Админка: загрузка версии кассы и фото пользователя в S3 (маленький поддельный S3 внутри
//! теста), правила KassaReleaseForm, событие update кассам (backend/tests/test_releases.py).

mod common;
#[path = "admin_support/mod.rs"]
mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use common::*;
use diesel::prelude::*;
use ombor::config::Config;
use ombor::models::KassaRelease;
use ombor::schema::{releases_kassarelease, users_user};
use support::*;

/// Поддельный S3: объекты в памяти, журнал запросов (метод, путь, подписан ли).
#[derive(Default)]
struct FakeS3 {
    objects: Mutex<HashMap<String, (Vec<u8>, String)>>,
    requests: Mutex<Vec<(String, String, bool)>>,
}

struct Fake {
    url: String,
    store: Arc<FakeS3>,
}

fn fake() -> &'static Fake {
    static FAKE: OnceLock<Fake> = OnceLock::new();
    FAKE.get_or_init(|| {
        let store = Arc::new(FakeS3::default());
        let state = store.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async move {
                let app = Router::new().route("/{*path}", any(handle)).layer(DefaultBodyLimit::disable()).with_state(state);
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                sender.send(listener.local_addr().unwrap()).unwrap();
                axum::serve(listener, app).await.unwrap();
            });
        });
        let address = receiver.recv().unwrap();
        Fake { url: format!("http://{address}"), store }
    })
}

async fn handle(
    State(store): State<Arc<FakeS3>>,
    method: Method,
    Path(path): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let signed = headers.get("authorization").and_then(|v| v.to_str().ok()).is_some_and(|v| {
        v.starts_with("AWS4-HMAC-SHA256 Credential=test/") && v.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date")
    });
    store.requests.lock().unwrap().push((method.to_string(), path.clone(), signed));
    // axum уже раскодировал путь из адреса.
    let Some(key) = path.strip_prefix("ombor-bucket/").map(str::to_string) else { return StatusCode::NOT_FOUND.into_response() };
    let mut objects = store.objects.lock().unwrap();
    match method {
        Method::PUT => {
            let content_type = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            objects.insert(key, (body.to_vec(), content_type));
            StatusCode::OK.into_response()
        }
        Method::HEAD if objects.contains_key(&key) => StatusCode::OK.into_response(),
        Method::HEAD => StatusCode::NOT_FOUND.into_response(),
        Method::DELETE => {
            objects.remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

fn point_s3(config: &mut Config) {
    config.s3.endpoint = fake().url.clone();
}

/// Сервер этого файла ходит в поддельный S3.
fn start() {
    fake();
    configure(point_s3);
    server();
}

fn object(key: &str) -> Option<Vec<u8>> {
    fake().store.objects.lock().unwrap().get(key).map(|(data, _)| data.clone())
}

fn object_type(key: &str) -> Option<String> {
    fake().store.objects.lock().unwrap().get(key).map(|(_, content_type)| content_type.clone())
}

/// PNG 5×4, сохранённый Pillow: его принимает forms.ImageField.
fn png() -> Vec<u8> {
    let text = "89504e470d0a1a0a0000000d4948445200000005000000040802000000c95162170000001849444154789c63fccf8002981818181891c418b1c823030089c3030567bb51530000000049454e44ae426082";
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

async fn root() -> Browser {
    start();
    let p = prefix();
    staff(&mut conn(), &format!("{p}_root"), true, &[]);
    Browser::login(&format!("{p}_root")).await
}

fn release(version: &str) -> Option<KassaRelease> {
    releases_kassarelease::table
        .filter(releases_kassarelease::version.eq(version))
        .select(KassaRelease::as_select())
        .first(&mut conn())
        .optional()
        .unwrap()
}

/// Версия, которой нет у других тестов файла.
fn version() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(1);
    format!("{}.{}.0", std::process::id() % 1000, NEXT.fetch_add(1, Ordering::Relaxed))
}

async fn upload(browser: &Browser, version: &str, name: &str, signature: &[u8]) -> Page {
    upload_for(browser, "tauri", version, name, signature).await
}

async fn upload_for(browser: &Browser, app: &str, version: &str, name: &str, signature: &[u8]) -> Page {
    let sig_name = format!("{name}.sig");
    browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("app", app), ("version", version), ("signature", ""), ("notes", "Исправления"), ("is_published", "on")],
            &[("installer", name, b"MZ installer"), ("signature_file", &sig_name, signature)],
        )
        .await
}

// ---------------------------------------------------------------- ReleaseUpload из test_releases.py

#[tokio::test]
async fn upload_reads_signature_file() {
    let browser = root().await;
    let v = version();
    let page = upload(&browser, &v, "Ombor Kassa_0.4.0_x64-setup.exe", b"dW50cnVzdGVkIGNvbW1lbnQ=").await;
    assert_eq!(page.status, 302, "{}", page.text());
    let saved = release(&v).unwrap();
    assert_eq!((saved.version.as_str(), saved.signature.as_str()), (v.as_str(), "dW50cnVzdGVkIGNvbW1lbnQ="));
}

#[tokio::test]
async fn only_windows_installer() {
    let browser = root().await;
    let v = version();
    let page = upload(&browser, &v, "kassa.dmg", b"dW50cnVzdGVkIGNvbW1lbnQ=").await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Нужен установщик Windows (.exe) из папки dist."));
    assert!(release(&v).is_none());
}

// ---------------------------------------------------------------- подробности загрузки

#[tokio::test]
async fn installer_goes_to_s3_like_file_field() {
    let browser = root().await;
    events_ready().await;
    let mut kassas = server().state.hub.join(vec![ombor::events::group::ALL_KASSAS.to_string()]);
    let v = version();
    let page = upload(&browser, &v, &format!("Ombor Kassa_{v}_x64-setup.exe"), b"  c2lnbmF0dXJl\n").await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/releases/kassarelease/")), "{}", page.text());
    assert_eq!(browser.messages().await, [format!("Версия кассы \"{v}\" был успешно добавлен.")]);
    let saved = release(&v).unwrap();
    // get_valid_filename: пробелы в «_»; ключ хранится в столбце как у FileField.
    assert_eq!(saved.installer, format!("kassa/Ombor_Kassa_{v}_x64-setup.exe"));
    assert_eq!(saved.signature, "c2lnbmF0dXJl", "подпись обрезана как str.strip()");
    assert_eq!(object(&saved.installer).as_deref(), Some(&b"MZ installer"[..]));
    let signed = fake().store.requests.lock().unwrap().iter().filter(|(m, _, _)| m == "PUT").all(|(_, _, signed)| *signed);
    assert!(signed, "запросы подписаны SigV4");
    let got = tokio::time::timeout(Duration::from_secs(3), kassas.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("update"));
    assert_eq!(
        log_entries(&mut conn(), "releases", "kassarelease", &saved.id.to_string()),
        [(1, v.clone(), "[{\"added\": {}}]".to_string())]
    );

    // Тот же файл ещё раз: к основе имени добавляется «_» и 7 случайных знаков.
    let second = version();
    let page = upload(&browser, &second, &format!("Ombor Kassa_{v}_x64-setup.exe"), b"c2ln").await;
    assert_eq!(page.status, 302, "{}", page.text());
    let other = release(&second).unwrap();
    let root_name = format!("kassa/Ombor_Kassa_{}_", v.split('.').next().unwrap());
    assert!(other.installer.starts_with(&root_name), "{}", other.installer);
    assert_ne!(other.installer, saved.installer);
    assert!(other.installer.ends_with("_x64-setup.exe"));
    assert!(object(&other.installer).is_some());

    // Новый установщик при изменении: старый файл удаляется после сохранения (django-cleanup).
    let change = format!("/admin/releases/kassarelease/{}/change/", other.id);
    let form = browser.get(&change).await;
    assert!(form.text().contains("На данный момент:"), "{}", form.text());
    assert!(form.has(&format!("http://localhost:9000/ombor-bucket/{}", other.installer)));
    let page = browser
        .post_multipart(
            &change,
            &[("app", "tauri"), ("version", &second), ("signature", "c2ln"), ("notes", "Исправления"), ("is_published", "on")],
            &[("installer", "new-setup.exe", b"MZ new"), ("signature_file", "new-setup.exe.sig", b"bmV3")],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    let changed = release(&second).unwrap();
    assert_eq!(changed.installer, "kassa/new-setup.exe");
    assert_eq!(changed.signature, "bmV3");
    assert!(object(&other.installer).is_none(), "старый установщик удалён");
    let entries = log_entries(&mut conn(), "releases", "kassarelease", &changed.id.to_string());
    assert_eq!(
        entries[1].2,
        "[{\"changed\": {\"fields\": [\"\\u0423\\u0441\\u0442\\u0430\\u043d\\u043e\\u0432\\u0449\\u0438\\u043a\", \"\\u0424\\u0430\\u0439\\u043b \\u043f\\u043e\\u0434\\u043f\\u0438\\u0441\\u0438 (.sig)\"]}}]"
    );
    // Удаление версии убирает и файл.
    let page = browser.post(&format!("/admin/releases/kassarelease/{}/delete/", changed.id), &[("post", "yes")]).await;
    assert_eq!(page.status, 302);
    assert!(object("kassa/new-setup.exe").is_none());
}

#[tokio::test]
async fn release_form_rules() {
    let browser = root().await;
    let v = version();
    let page = upload(&browser, &v, "setup.exe", "подпись".as_bytes()).await;
    let text = page.text();
    assert!(text.contains("Это не файл подписи Tauri."), "{text}");
    assert!(text.contains("Загрузите файл .sig или вставьте подпись."));
    let page = browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("app", "tauri"), ("version", &v), ("signature", ""), ("notes", ""), ("is_published", "on")],
            &[("installer", "setup.exe", b"MZ")],
        )
        .await;
    assert!(page.text().contains("Загрузите файл .sig или вставьте подпись."));
    let page = browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("app", "tauri"), ("version", "1.2"), ("signature", "c2ln"), ("notes", ""), ("is_published", "on")],
            &[("installer", "setup.exe", b"MZ")],
        )
        .await;
    assert!(page.text().contains("Версия пишется так: 1.2.3"));
    let page = browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("app", "tauri"), ("version", &v), ("signature", "c2ln"), ("notes", "")],
            &[],
        )
        .await;
    assert!(page.text().contains("Обязательное поле."), "без установщика");
    // Подпись из текстового поля; черновик не рассылает update.
    let page = browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("app", "tauri"), ("version", &v), ("signature", "  c2ln  "), ("notes", "")],
            &[("installer", "draft.exe", b"MZ")],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    let saved = release(&v).unwrap();
    assert_eq!((saved.signature.as_str(), saved.is_published), ("c2ln", false));
    let page = browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("app", "tauri"), ("version", &v), ("signature", "c2ln"), ("notes", "")],
            &[("installer", "draft.exe", b"MZ")],
        )
        .await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Такая версия этой программы уже есть."), "{}", page.text());
}

#[tokio::test]
async fn big_installers_fit_the_upload_limit() {
    let browser = root().await;
    let v = version();
    let big = vec![b'M'; 12 * 1024 * 1024];
    let page = browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("app", "tauri"), ("version", &v), ("signature", "c2ln"), ("notes", ""), ("is_published", "on")],
            &[("installer", "big-setup.exe", &big)],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert_eq!(object("kassa/big-setup.exe").map(|d| d.len()), Some(big.len()));
}

// ---------------------------------------------------------------- программа: Tauri или GPUI

#[tokio::test]
async fn program_field_with_tauri_by_default() {
    let browser = root().await;
    let form = browser.get("/admin/releases/kassarelease/add/").await;
    assert_eq!(form.status, 200);
    assert!(form.has("<option value=\"tauri\" selected>Tauri (установщик)</option>"), "{}", form.body);
    assert!(form.has("<option value=\"gpui\">GPUI (один .exe)</option>"), "{}", form.body);
    let text = form.text();
    assert!(text.contains("Программа"), "{text}");
    assert!(text.contains("npx @tauri-apps/cli signer sign -f ~/.tauri/ombor-kassa.key <файл>"), "{text}");
    // Программа выбирается первой: от неё зависит, какой файл загружать.
    let at = |name: &str| form.body.find(&format!("name=\"{name}\"")).unwrap();
    assert!(at("app") < at("version") && at("version") < at("installer"));
    // Без программы форма не сохраняется (поле обязательное, как у Django).
    let v = version();
    let page = browser
        .post_multipart(
            "/admin/releases/kassarelease/add/",
            &[("version", &v), ("signature", "c2ln"), ("notes", "")],
            &[("installer", "setup.exe", b"MZ")],
        )
        .await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Обязательное поле."));
    let page = upload_for(&browser, "mac", &v, "setup.exe", b"c2ln").await;
    assert!(page.text().contains("Выберите корректный вариант. mac нет среди допустимых значений."), "{}", page.text());
    assert!(release(&v).is_none());
}

#[tokio::test]
async fn gpui_release_keeps_portable_exe() {
    let browser = root().await;
    let v = version();
    let page = upload_for(&browser, "gpui", &v, &format!("Ombor Kassa GPUI_{v}_x64-portable.exe"), b"c2lnbmF0dXJl\n").await;
    assert_eq!(page.status, 302, "{}", page.text());
    let saved = release(&v).unwrap();
    assert_eq!(saved.app, "gpui");
    assert_eq!(saved.installer, format!("kassa/Ombor_Kassa_GPUI_{v}_x64-portable.exe"));
    assert_eq!(saved.signature, "c2lnbmF0dXJl");
    assert_eq!(object(&saved.installer).as_deref(), Some(&b"MZ installer"[..]));
    // Тот же номер у Tauri допустим: уникальность в пределах программы.
    let page = upload(&browser, &v, &format!("Ombor Kassa_{v}_x64-setup.exe"), b"c2ln").await;
    assert_eq!(page.status, 302, "{}", page.text());
    let apps: Vec<String> = releases_kassarelease::table
        .filter(releases_kassarelease::version.eq(&v))
        .order(releases_kassarelease::app.asc())
        .select(releases_kassarelease::app)
        .load(&mut conn())
        .unwrap();
    assert_eq!(apps, ["gpui", "tauri"]);
    // А повтор у GPUI — нет.
    let page = upload_for(&browser, "gpui", &v, "again.exe", b"c2ln").await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Такая версия этой программы уже есть."), "{}", page.text());
    // Смена программы у сохранённой версии тоже проверяется: номер уже занят у Tauri.
    let change = format!("/admin/releases/kassarelease/{}/change/", saved.id);
    let form = browser.get(&change).await;
    assert!(form.has("<option value=\"gpui\" selected>GPUI (один .exe)</option>"), "{}", form.body);
    let page = browser
        .post_multipart(
            &change,
            &[("app", "tauri"), ("version", &v), ("signature", "c2ln"), ("notes", ""), ("is_published", "on")],
            &[],
        )
        .await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Такая версия этой программы уже есть."), "{}", page.text());
    // Свободный номер: программа меняется и попадает в журнал, как любое поле.
    let other = version();
    assert_eq!(upload(&browser, &other, "other-setup.exe", b"c2ln").await.status, 302);
    let moved = release(&other).unwrap();
    let page = browser
        .post_multipart(
            &format!("/admin/releases/kassarelease/{}/change/", moved.id),
            &[("app", "gpui"), ("version", &other), ("signature", "c2ln"), ("notes", "Исправления"), ("is_published", "on")],
            &[],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert_eq!(release(&other).unwrap().app, "gpui");
    let entries = log_entries(&mut conn(), "releases", "kassarelease", &moved.id.to_string());
    let changed: serde_json::Value = serde_json::from_str(&entries[1].2).unwrap();
    assert_eq!(changed, serde_json::json!([{"changed": {"fields": ["Программа"]}}]));
}

#[tokio::test]
async fn list_shows_program_and_filters_by_it() {
    let browser = root().await;
    let (tauri, gpui) = (version(), version());
    assert_eq!(upload(&browser, &tauri, "list-setup.exe", b"c2ln").await.status, 302);
    assert_eq!(upload_for(&browser, "gpui", &gpui, "list-portable.exe", b"c2ln").await.status, 302);
    let list = browser.get("/admin/releases/kassarelease/").await;
    assert_eq!(list.status, 200);
    let text = list.text();
    assert!(text.contains("Программа"), "{text}");
    assert!(text.contains("GPUI (один .exe)") && text.contains("Tauri (установщик)"), "{text}");
    assert!(list.has("href=\"?app__exact=gpui\""), "{}", list.body);
    assert!(list.has("href=\"?app__exact=tauri\""), "{}", list.body);
    let only = browser.get("/admin/releases/kassarelease/?app__exact=gpui").await;
    assert_eq!(only.status, 200);
    let text = only.text();
    assert!(text.contains(&gpui), "{text}");
    assert!(!text.contains(&tauri), "{text}");
    let only = browser.get("/admin/releases/kassarelease/?app__exact=tauri").await;
    let text = only.text();
    assert!(text.contains(&tauri) && !text.contains(&gpui), "{text}");
}

#[tokio::test]
async fn user_picture_upload_and_clear() {
    let w = make_world();
    let browser = root().await;
    let path = format!("/admin/users/user/{}/change/", w.boss.id);
    let png = png();
    let png: &[u8] = &png;
    let date_joined =
        |page: &Page| (input_value(&page.body, "date_joined_0").unwrap(), input_value(&page.body, "date_joined_1").unwrap());
    let form = browser.get(&path).await;
    // У Django «No Image»; подписи админки по-русски.
    assert!(form.text().contains("Превью: Нет фото"), "{}", form.text());
    let (day, at) = date_joined(&form);
    let company = w.company.id.to_string();
    let fields = [
        ("username", w.boss.username.as_str()),
        ("company", company.as_str()),
        ("role", "company"),
        ("is_active", "on"),
        ("date_joined_0", day.as_str()),
        ("date_joined_1", at.as_str()),
    ];
    let page = browser.post_multipart(&path, &fields, &[("picture", "photo.txt", b"not an image")]).await;
    assert!(
        page.text()
            .contains("Загрузите правильное изображение. Файл, который вы загрузили, поврежден или не является изображением."),
        "{}",
        page.text()
    );
    let page = browser.post_multipart(&path, &fields, &[("picture", "my photo.png", png)]).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let picture: Option<String> = users_user::table.find(w.boss.id).select(users_user::picture).first(&mut conn()).unwrap();
    let picture = picture.unwrap();
    let today = ombor::time::local(ombor::time::now()).format("users/%Y/%m/%d/").to_string();
    assert_eq!(picture, format!("{today}my_photo.png"));
    assert_eq!(object(&picture).as_deref(), Some(png));
    // Тип в хранилище — из формата картинки (Image.MIME), а не от браузера.
    assert_eq!(object_type(&picture).as_deref(), Some("image/png"));
    let entries = log_entries(&mut conn(), "users", "user", &w.boss.id.to_string());
    assert_eq!(entries[0].2, "[{\"changed\": {\"fields\": [\"Photo\"]}}]");
    let form = browser.get(&path).await;
    assert!(form.has(&format!("<img src=\"http://localhost:9000/ombor-bucket/{picture}\" height=\"200\"")), "{}", form.body);
    // Очистка: пустая строка в столбце, файл удаляется.
    let mut clear = fields.to_vec();
    clear.push(("picture-clear", "on"));
    let page = browser.post_multipart(&path, &clear, &[]).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let cleared: Option<String> = users_user::table.find(w.boss.id).select(users_user::picture).first(&mut conn()).unwrap();
    assert_eq!(cleared.as_deref(), Some(""));
    assert!(object(&picture).is_none());
}

/// POST формы пользователя с одним файлом и заданным браузером типом содержимого.
async fn post_picture(
    browser: &Browser,
    path: &str,
    fields: &[(&str, &str)],
    filename: &str,
    content_type: &str,
    data: &[u8],
) -> Page {
    let boundary = "----ombor-picture";
    let mut body: Vec<u8> = Vec::new();
    let token = browser.csrf_now();
    let mut all: Vec<(&str, &str)> = vec![("csrfmiddlewaretoken", token.as_str())];
    all.extend_from_slice(fields);
    for (name, value) in all {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"picture\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = browser
        .client
        .post(url(path))
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let location = response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
    Page { status, location, body: response.text().await.unwrap_or_default() }
}

#[tokio::test]
async fn user_picture_must_really_be_an_image() {
    let w = make_world();
    let browser = root().await;
    let path = format!("/admin/users/user/{}/change/", w.shop1_user.id);
    let form = browser.get(&path).await;
    let (day, at) = (input_value(&form.body, "date_joined_0").unwrap(), input_value(&form.body, "date_joined_1").unwrap());
    let company = w.company.id.to_string();
    let location = w.shop1.id.to_string();
    let fields = [
        ("username", w.shop1_user.username.as_str()),
        ("company", company.as_str()),
        ("role", "store"),
        ("location", location.as_str()),
        ("is_active", "on"),
        ("date_joined_0", day.as_str()),
        ("date_joined_1", at.as_str()),
    ];
    let picture =
        || -> Option<String> { users_user::table.find(w.shop1_user.id).select(users_user::picture).first(&mut conn()).unwrap() };
    // Другие тесты файла грузят свои фото параллельно, поэтому считаются только эти имена.
    let puts = || {
        let requests = fake().store.requests.lock().unwrap();
        requests.iter().filter(|(m, p, _)| m == "PUT" && (p.ends_with("/photo.html") || p.ends_with("/photo.bmp"))).count()
    };
    // Два байта «BM» и HTML дальше: Pillow не находит заголовка BMP.
    let html = b"BM<html><script>alert(document.domain)</script></html>";
    for name in ["photo.html", "photo.bmp"] {
        let page = post_picture(&browser, &path, &fields, name, "text/html", html).await;
        assert_eq!(page.status, 200, "{name}");
        assert!(
            page.text().contains(
                "Загрузите правильное изображение. Файл, который вы загрузили, поврежден или не является изображением."
            ),
            "{}",
            page.text()
        );
    }
    // Настоящая картинка с расширением не картинки: validate_image_file_extension.
    let page = post_picture(&browser, &path, &fields, "photo.html", "text/html", &png()).await;
    assert_eq!(page.status, 200);
    assert!(
        page.text().contains("Расширение файлов “html” не поддерживается. Разрешенные расширения: avif, avifs, blp, bmp,"),
        "{}",
        page.text()
    );
    assert_eq!(puts(), 0, "в хранилище ничего не ушло");
    assert_eq!(picture().as_deref().unwrap_or_default(), "");
    // Картинка с верным расширением, но браузер назвал её text/html: в S3 тип формата.
    let page = post_picture(&browser, &path, &fields, "photo.png", "text/html", &png()).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let key = picture().unwrap();
    assert!(key.ends_with("photo.png"), "{key}");
    assert_eq!(object_type(&key).as_deref(), Some("image/png"));
}

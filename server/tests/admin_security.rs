//! Админка: защита как в Django и там, где перенос её ослабил: запрещённые фильтры списка
//! (lookup_allowed, секретные столбцы), числа вне диапазона в фильтрах, адрес возврата после
//! входа, never_cache, право добавлять пользователей, предел числа полей формы, новый ключ
//! сессии после смены пароля.

mod common;
#[path = "admin_support/mod.rs"]
mod support;

use common::*;
use diesel::prelude::*;
use ombor::schema::{django_admin_log, django_session, users_user, users_websession};
use support::*;

const NEW_PASSWORD: &str = "Novyi-parol-2027";

// ---------------------------------------------------------------- фильтры списка

#[tokio::test]
async fn password_lookups_are_refused_like_user_admin() {
    let p = prefix();
    let conn = &mut conn();
    let root = staff(conn, &format!("{p}_root"), true, &[]);
    staff(conn, &format!("{p}_viewer"), false, &["users.view_user"]);
    let viewer = Browser::login(&format!("{p}_viewer")).await;
    let base = format!("/admin/users/user/?username={}", root.username);
    let page = viewer.get(&base).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains(&root.username), "{}", page.text());
    // UserAdmin.lookup_allowed: всё, что начинается с password, — DisallowedModelAdminLookup (400).
    for filter in [
        "password=x",
        "password__exact=x",
        "password__gte=a",
        "password__lt=z",
        "password__icontains=a",
        "password__startswith=md5",
        "password__in=a,b",
        "password__isnull=False",
        "passwordx=1",
    ] {
        let page = viewer.get(&format!("{base}&{filter}")).await;
        assert_eq!(page.status, 400, "{filter}: {}", page.text());
        assert!(page.text().contains("Неверный запрос (400)"), "{}", page.text());
    }
    // Действие над выбранными отбирает объекты по тем же фильтрам: тоже 400, а не страница
    // подтверждения со списком совпавших.
    let browser = Browser::login(&root.username).await;
    let id = root.id.to_string();
    let page = browser
        .post(
            &format!("{base}&password__gte=a"),
            &[("action", "delete_selected"), ("index", "0"), ("select_across", "1"), ("_selected_action", &id)],
        )
        .await;
    assert_eq!(page.status, 400, "{}", page.text());
}

#[tokio::test]
async fn session_keys_and_token_hashes_cannot_be_filtered() {
    let p = prefix();
    let conn = &mut conn();
    let root = staff(conn, &format!("{p}_root"), true, &[]);
    let _signed_in = Browser::login(&root.username).await;
    staff(conn, &format!("{p}_support"), false, &["users.view_websession", "users.view_devicetoken"]);
    let support = Browser::login(&format!("{p}_support")).await;
    let key: String = users_websession::table
        .filter(users_websession::user_id.eq(root.id))
        .select(users_websession::session_id)
        .first(conn)
        .unwrap();
    let base = format!("/admin/users/websession/?user__id__exact={}", root.id);
    let page = support.get(&base).await;
    assert_eq!(page.status, 200, "{}", page.text());
    // Иначе ключ живой сессии суперпользователя подбирается посимвольно и годится как cookie.
    for filter in [
        format!("session={key}"),
        format!("session__exact={key}"),
        format!("session__gte={}", &key[..4]),
        format!("session__icontains={}", &key[..6]),
        format!("session__session_key__startswith={}", &key[..4]),
        "session_id__gte=a".to_string(),
    ] {
        let page = support.get(&format!("{base}&{filter}")).await;
        assert_eq!(page.status, 400, "{filter}");
    }
    for filter in ["token_hash=x", "token_hash__gte=a", "token_hash__icontains=a"] {
        let page = support.get(&format!("/admin/users/devicetoken/?{filter}")).await;
        assert_eq!(page.status, 400, "{filter}");
    }
}

#[tokio::test]
async fn relation_lookups_follow_lookup_allowed() {
    let w = make_world();
    let p = prefix();
    staff(&mut conn(), &format!("{p}_root"), true, &[]);
    let browser = Browser::login(&format!("{p}_root")).await;
    // id связанного объекта — своё поле; путь к другим полям связи только из list_filter.
    for allowed in [
        format!("/admin/users/user/?company__id__exact={}", w.company.id),
        format!("/admin/users/user/?company={}", w.company.id),
        "/admin/users/user/?groups__id__exact=1".to_string(),
        format!("/admin/catalog/product/?company__id__exact={}", w.company.id),
    ] {
        let page = browser.get(&allowed).await;
        assert_eq!(page.status, 200, "{allowed}: {}", page.text());
    }
    for refused in [
        "/admin/users/user/?groups__name=x",
        "/admin/users/user/?company__name=x",
        "/admin/users/user/?location__company__id__exact=1",
        "/admin/users/user/?location__company_id=1",
        "/admin/users/websession/?user__password__startswith=pbkdf2",
    ] {
        let page = browser.get(refused).await;
        assert_eq!(page.status, 400, "{refused}");
    }
    // Неизвестное поле, как раньше, — IncorrectLookupParameters (?e=1).
    let page = browser.get("/admin/users/user/?nope=1").await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/users/user/?e=1")));
}

#[tokio::test]
async fn out_of_range_numbers_filter_like_django() {
    let w = make_world();
    let p = prefix();
    let root = staff(&mut conn(), &format!("{p}_root"), true, &[]);
    let browser = Browser::login(&root.username).await;
    let page = browser
        .post(
            &format!("/admin/companies/company/{}/change/", w.company.id),
            &[("name", &format!("{} !", w.company.name)), ("is_approved", "on"), ("is_active", "on")],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    let id: i32 = django_admin_log::table
        .filter(django_admin_log::user_id.eq(root.id))
        .select(django_admin_log::id)
        .first(&mut conn())
        .unwrap();
    let mine = format!("/admin/admin/logentry/?logentry_user={}", root.id);
    let huge = "99999999999999999999";
    // IntegerFieldOverflow: =, >, >= за пределами — пусто, <, <= — всё; IN пропускает такие числа.
    let cases = [
        ("id=99999999999".to_string(), 0),
        ("id__exact=99999999999".to_string(), 0),
        ("action_flag=99999".to_string(), 0),
        ("action_flag__exact=40000".to_string(), 0),
        ("action_flag=-1".to_string(), 0),
        ("content_type__id__exact=99999999999".to_string(), 0),
        ("id__gte=99999999999".to_string(), 0),
        (format!("id__gt={huge}"), 0),
        ("id__lt=99999999999".to_string(), 1),
        (format!("id__lte={huge}"), 1),
        (format!("id__gt=-{huge}"), 1),
        (format!("id__lt=-{huge}"), 0),
        (format!("id={huge}"), 0),
        (format!("id__in={id},99999999999,{huge}"), 1),
        (format!("id__in={huge}"), 0),
        (format!("id={id}"), 1),
    ];
    for (filter, expected) in cases {
        let page = browser.get(&format!("{mine}&{filter}")).await;
        assert_eq!(page.status, 200, "{filter}: {}", page.text());
        let label = if expected == 1 { "1 запись в журнале" } else { "0 записи в журнале" };
        assert!(page.text().contains(label), "{filter}: {}", page.text());
    }
    let page = browser.get(&format!("/admin/admin/logentry/?logentry_user={huge}")).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("0 записи в журнале"), "{}", page.text());
    // Не число — по-прежнему ?e=1.
    let page = browser.get(&format!("{mine}&id=abc")).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/admin/logentry/?e=1")));
}

// ---------------------------------------------------------------- вход и выход

#[tokio::test]
async fn login_next_is_checked_like_url_has_allowed_host_and_scheme() {
    let p = prefix();
    let user = staff(&mut conn(), &format!("{p}_staff"), false, &[]);
    let same_host: String = form_urlencoded::byte_serialize(format!("{}/admin/users/", server().base).as_bytes()).collect();
    let cases = [
        // Табуляцию браузер выбрасывает: «/\t/evil.example» для него «//evil.example».
        ("/%09/evil.example/x".to_string(), "/".to_string()),
        ("/%09%5Cevil.example".to_string(), "/".to_string()),
        ("%09//evil.example/".to_string(), "/".to_string()),
        ("//evil.example/".to_string(), "/".to_string()),
        ("https://evil.example/".to_string(), "/".to_string()),
        ("/%5C%5Cevil.example".to_string(), "/".to_string()),
        ("/admin/users/user/".to_string(), "/admin/users/user/".to_string()),
        // Табуляция внутри своего пути безопасна, но в Location уходит как %09 (iri_to_uri).
        ("/admin/%09x/".to_string(), "/admin/%09x/".to_string()),
        (same_host, format!("{}/admin/users/", server().base)),
    ];
    for (next, expected) in cases {
        let browser = Browser::anonymous().await;
        let page = browser
            .post(&format!("/admin/login/?next={next}"), &[("username", user.username.as_str()), ("password", PASSWORD)])
            .await;
        assert_eq!(page.status, 302, "{next}: {}", page.text());
        assert_eq!(page.location.as_deref(), Some(expected.as_str()), "{next}");
    }
    // next из формы важнее next из адреса.
    let browser = Browser::anonymous().await;
    let page = browser
        .post(
            "/admin/login/?next=/admin/users/",
            &[("username", user.username.as_str()), ("password", PASSWORD), ("next", "/\t/evil.example")],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/"));
}

fn assert_never_cache(response: &reqwest::Response, what: &str) {
    let headers = response.headers();
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("max-age=0, no-cache, no-store, must-revalidate, private"),
        "{what}"
    );
    let expires = headers.get("expires").and_then(|v| v.to_str().ok()).unwrap_or_default();
    assert!(expires.ends_with(" GMT"), "{what}: {expires}");
}

#[tokio::test]
async fn admin_pages_are_never_cached() {
    let anonymous = Browser::anonymous().await;
    let response = anonymous.client.get(url("/admin/login/")).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_never_cache(&response, "вход");
    let response = anonymous.client.get(url("/admin/users/user/")).send().await.unwrap();
    assert_eq!(response.status(), 302);
    assert_never_cache(&response, "переход на вход");

    let p = prefix();
    let root = staff(&mut conn(), &format!("{p}_root"), true, &[]);
    let browser = Browser::login(&root.username).await;
    for path in [
        "/admin/".to_string(),
        "/admin/users/".to_string(),
        "/admin/users/user/".to_string(),
        format!("/admin/users/user/{}/change/", root.id),
        format!("/admin/users/user/{}/password/", root.id),
        format!("/admin/users/user/{}/history/", root.id),
        "/admin/users/user/add/".to_string(),
        format!("/admin/users/user/{}/delete/", root.id),
    ] {
        let response = browser.client.get(url(&path)).send().await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert_never_cache(&response, &path);
    }
    let response = browser
        .client
        .post(url("/admin/logout/"))
        .form(&[("csrfmiddlewaretoken", browser.csrf_now().as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 302);
    assert_never_cache(&response, "выход");
}

// ---------------------------------------------------------------- права

#[tokio::test]
async fn adding_users_needs_change_permission_too() {
    let p = prefix();
    let adder = staff(&mut conn(), &format!("{p}_adder"), false, &["users.add_user", "users.view_user"]);
    let browser = Browser::login(&adder.username).await;
    // UserAdmin._add_view: без права на изменение — PermissionDenied и на форму, и на сохранение.
    assert_eq!(browser.get("/admin/users/user/add/").await.status, 403);
    let name = format!("{p}_created");
    let page = browser
        .post(
            "/admin/users/user/add/",
            &[("username", name.as_str()), ("password1", NEW_PASSWORD), ("password2", NEW_PASSWORD), ("_save", "")],
        )
        .await;
    assert_eq!(page.status, 403, "{}", page.text());
    let created: i64 = users_user::table.filter(users_user::username.eq(&name)).count().get_result(&mut conn()).unwrap();
    assert_eq!(created, 0);
    grant(&mut conn(), adder.id, "users.change_user");
    assert_eq!(browser.get("/admin/users/user/add/").await.status, 200);
}

// ---------------------------------------------------------------- пределы формы

fn multipart(fields: usize, files: usize) -> (String, Vec<u8>) {
    let boundary = "----ombor-limits";
    let mut body = Vec::new();
    for i in 0..fields {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"f{i}\"\r\n\r\nx\r\n").as_bytes());
    }
    for i in 0..files {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"u{i}\"; filename=\"a{i}.txt\"\r\n\r\nx\r\n")
                .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[tokio::test]
async fn too_many_form_fields_are_rejected_before_parsing() {
    let browser = Browser::anonymous().await;
    let send = |content_type: String, body: Vec<u8>| {
        let request = browser.client.post(url("/admin/login/")).header("content-type", content_type).body(body);
        async move { request.send().await.unwrap().status().as_u16() }
    };
    let form = "application/x-www-form-urlencoded".to_string();
    // DATA_UPLOAD_MAX_NUMBER_FIELDS = 1000: ровно 1000 полей разбираются (дальше отказ CSRF),
    // 1001 — 400 до разбора, как TooManyFieldsSent.
    assert_eq!(send(form.clone(), vec!["a"; 1000].join("&").into_bytes()).await, 403);
    assert_eq!(send(form.clone(), vec!["a"; 1001].join("&").into_bytes()).await, 400);
    // 10 МБ «a&a&…» от гостя: тоже 400 без разбора миллионов пар в память.
    let mut huge = "a&".repeat(5 * 1024 * 1024 - 1);
    huge.push('a');
    assert_eq!(send(form, huge.into_bytes()).await, 400);
    // multipart: поля и файлы считаются отдельно (DATA_UPLOAD_MAX_NUMBER_FILES = 100).
    let (content_type, body) = multipart(1000, 100);
    assert_eq!(send(content_type, body).await, 403);
    let (content_type, body) = multipart(1001, 0);
    assert_eq!(send(content_type, body).await, 400);
    let (content_type, body) = multipart(0, 101);
    assert_eq!(send(content_type, body).await, 400);

    // Текстовые поля multipart вместе не больше DATA_UPLOAD_MAX_MEMORY_SIZE даже там, где тело
    // может быть большим из-за файлов.
    let p = prefix();
    let root = staff(&mut conn(), &format!("{p}_root"), true, &[]);
    let browser = Browser::login(&root.username).await;
    let value = "x".repeat(10 * 1024 * 1024);
    let page = browser.post_multipart(&format!("/admin/users/user/{}/change/", root.id), &[("name", value.as_str())], &[]).await;
    assert_eq!(page.status, 400, "{}", page.text());
}

// ---------------------------------------------------------------- ключ сессии после смены пароля

/// Браузер без хранилища cookie: тест видит ключ сессии и может отдать его «вору».
struct Manual {
    client: reqwest::Client,
    csrf: String,
    session: String,
}

fn set_cookie(response: &reqwest::Response, name: &str) -> Option<String> {
    response.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find_map(|v| {
        let pair = v.split(';').next().unwrap_or_default();
        let (key, value) = pair.split_once('=')?;
        (key.trim() == name && !value.is_empty()).then(|| value.to_string())
    })
}

impl Manual {
    async fn login(username: &str) -> Manual {
        let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let page = client.get(url("/admin/login/")).send().await.unwrap();
        let csrf = set_cookie(&page, "csrftoken").unwrap();
        let response = client
            .post(url("/admin/login/?next=/admin/"))
            .header("cookie", format!("csrftoken={csrf}"))
            .form(&[("csrfmiddlewaretoken", csrf.as_str()), ("username", username), ("password", PASSWORD)])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 302);
        let session = set_cookie(&response, "sessionid").unwrap();
        Manual { client, csrf, session }
    }

    async fn get(&self, session: &str, path: &str) -> reqwest::Response {
        self.client.get(url(path)).header("cookie", format!("csrftoken={}; sessionid={session}", self.csrf)).send().await.unwrap()
    }

    async fn post(&self, session: &str, path: &str, pairs: &[(&str, &str)]) -> reqwest::Response {
        let mut all = vec![("csrfmiddlewaretoken", self.csrf.as_str())];
        all.extend_from_slice(pairs);
        self.client
            .post(url(path))
            .header("cookie", format!("csrftoken={}; sessionid={session}", self.csrf))
            .form(&all)
            .send()
            .await
            .unwrap()
    }
}

fn session_rows(key: &str) -> (i64, Option<i64>) {
    let conn = &mut conn();
    let sessions: i64 = django_session::table.filter(django_session::session_key.eq(key)).count().get_result(conn).unwrap();
    let owner: Option<i64> = users_websession::table
        .filter(users_websession::session_id.eq(key))
        .select(users_websession::user_id)
        .first(conn)
        .optional()
        .unwrap();
    (sessions, owner)
}

#[tokio::test]
async fn own_password_change_rotates_session_key() {
    let p = prefix();
    let user = staff(&mut conn(), &format!("{p}_owner"), false, &[]);
    let owner = Manual::login(&user.username).await;
    let stolen = owner.session.clone();
    assert_eq!(owner.get(&stolen, "/admin/").await.status(), 200);
    let response = owner
        .post(
            &stolen,
            "/admin/password_change/",
            &[("old_password", PASSWORD), ("new_password1", NEW_PASSWORD), ("new_password2", NEW_PASSWORD)],
        )
        .await;
    assert_eq!(response.status(), 302);
    assert_eq!(response.headers().get("location").and_then(|v| v.to_str().ok()), Some("/admin/password_change/done/"));
    // update_session_auth_hash делает cycle_key: новый ключ владельцу, старый больше не действует.
    let fresh = set_cookie(&response, "sessionid").expect("новый ключ сессии");
    assert_ne!(fresh, stolen);
    assert_eq!(owner.get(&fresh, "/admin/password_change/done/").await.status(), 200);
    let thief = owner.get(&stolen, "/admin/").await;
    assert_eq!(thief.status(), 302);
    assert_eq!(thief.headers().get("location").and_then(|v| v.to_str().ok()), Some("/admin/login/?next=%2Fadmin%2F"));
    assert_eq!(session_rows(&stolen), (0, None));
    assert_eq!(session_rows(&fresh), (1, Some(user.id)));
}

#[tokio::test]
async fn changing_someone_elses_password_rotates_admins_key() {
    let p = prefix();
    let root = staff(&mut conn(), &format!("{p}_root"), true, &[]);
    let target = staff(&mut conn(), &format!("{p}_target"), false, &[]);
    let admin = Manual::login(&root.username).await;
    let old = admin.session.clone();
    let response = admin
        .post(
            &old,
            &format!("/admin/users/user/{}/password/", target.id),
            &[("password1", NEW_PASSWORD), ("password2", NEW_PASSWORD)],
        )
        .await;
    assert_eq!(response.status(), 302);
    // user_change_password тоже вызывает update_session_auth_hash: ключ меняется всегда.
    let fresh = set_cookie(&response, "sessionid").expect("новый ключ сессии");
    assert_ne!(fresh, old);
    assert_eq!(admin.get(&old, "/admin/").await.status(), 302);
    let page = admin.get(&fresh, &format!("/admin/users/user/{}/change/", target.id)).await;
    assert_eq!(page.status(), 200);
    let body = page.text().await.unwrap();
    assert_eq!(toasts(&body), ["Пароль успешно изменен."]);
    assert_eq!(session_rows(&old), (0, None));
    assert_eq!(session_rows(&fresh), (1, Some(root.id)));
}

/// Ноль-байт в логине или пароле: ошибка у поля, как ProhibitNullCharactersValidator в Django,
/// без проверки пароля и без счёта неудачной попытки.
#[tokio::test]
async fn null_character_in_login_is_a_field_error() {
    let browser = Browser::anonymous().await;
    let page = browser.post("/admin/login/", &[("username", "adm\0in"), ("password", "x")]).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Данные содержат запрещённый символ: ноль-байт"), "{}", page.text());
    assert!(!page.text().contains("Пожалуйста, введите корректные"), "{}", page.text());
    let page = browser.post("/admin/login/", &[("username", "admin"), ("password", "pa\0ss")]).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("ноль-байт"), "{}", page.text());
}

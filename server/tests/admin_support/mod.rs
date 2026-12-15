//! Общее для тестов админки: сотрудники с правами, вход через /admin/login/, запросы с CSRF,
//! разбор ответов. Подключается в tests/admin_*.rs через #[path].

#![allow(dead_code)]

use diesel::prelude::*;
use diesel::sql_types::{BigInt, Integer, Text};
use ombor::models::User;
use ombor::schema::users_user;
use ombor::time;
use uuid::Uuid;

use crate::common::{self, PASSWORD};

/// Ответ сервера: код, адрес перехода, тело.
#[derive(Debug)]
pub struct Page {
    pub status: u16,
    pub location: Option<String>,
    pub body: String,
}

impl Page {
    /// Есть ли кусок разметки (сущности MiniJinja вроде &#x2f; раскрыты).
    pub fn has(&self, text: &str) -> bool {
        decode(&self.body).contains(text)
    }

    /// Текст без тегов и с одиночными пробелами: удобно искать фразы целиком.
    pub fn text(&self) -> String {
        text_of(&self.body)
    }
}

/// Раскрывает сущности, которыми MiniJinja экранирует значения.
pub fn decode(html: &str) -> String {
    html.replace("&#x2f;", "/")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// HTML в простой текст: теги убираются, сущности раскрываются, пробелы схлопываются.
pub fn text_of(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut skip_until: Option<&str> = None;
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(end) = skip_until {
            match rest.find(end) {
                Some(at) => {
                    rest = &rest[at + end.len()..];
                    skip_until = None;
                    continue;
                }
                None => break,
            }
        }
        if rest.starts_with("<script") {
            skip_until = Some("</script>");
            continue;
        }
        if rest.starts_with("<style") {
            skip_until = Some("</style>");
            continue;
        }
        if rest.starts_with("<svg") {
            skip_until = Some("</svg>");
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        rest = &rest[ch.len_utf8()..];
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            other => out.push(other),
        }
    }
    decode(&out).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Значение атрибута value у первого поля с таким name.
pub fn input_value(html: &str, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\"");
    let at = html.find(&marker)?;
    let start = html[..at].rfind('<')?;
    let end = at + html[at..].find('>')?;
    let tag = &html[start..end];
    let value_at = tag.find("value=\"")? + 7;
    let value_end = tag[value_at..].find('"')? + value_at;
    Some(decode(&tag[value_at..value_end]))
}

/// Браузер сотрудника с cookie и токеном CSRF.
pub struct Browser {
    pub client: reqwest::Client,
    pub jar: std::sync::Arc<reqwest::cookie::Jar>,
    pub csrf: String,
}

impl Browser {
    /// Новый браузер без входа (cookie csrftoken берётся со страницы входа).
    pub async fn anonymous() -> Browser {
        let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
        let client =
            reqwest::Client::builder().cookie_provider(jar.clone()).redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let page = client.get(common::url("/admin/login/")).send().await.unwrap();
        let body = page.text().await.unwrap();
        let csrf = input_value(&body, "csrfmiddlewaretoken").expect("на странице входа есть csrf");
        Browser { client, jar, csrf }
    }

    /// Токен из cookie сейчас: после входа сервер выдаёт новый (rotate_token).
    pub fn csrf_now(&self) -> String {
        use reqwest::cookie::CookieStore;
        let base: reqwest::Url = common::server().base.parse().unwrap();
        let cookies = self.jar.cookies(&base).map(|v| v.to_str().unwrap_or_default().to_string()).unwrap_or_default();
        cookies
            .split(';')
            .find_map(|pair| pair.trim().strip_prefix("csrftoken=").map(str::to_string))
            .unwrap_or_else(|| self.csrf.clone())
    }

    /// Вход через форму админки; паника, если не пустили.
    pub async fn login(username: &str) -> Browser {
        let browser = Browser::anonymous().await;
        let page = browser.post("/admin/login/?next=/admin/", &[("username", username), ("password", PASSWORD)]).await;
        assert_eq!(page.status, 302, "вход {username}: {}", page.text());
        assert_eq!(page.location.as_deref(), Some("/admin/"));
        browser
    }

    pub async fn get(&self, path: &str) -> Page {
        let response = self.client.get(common::url(path)).send().await.unwrap();
        page(response).await
    }

    /// POST формы; токен CSRF добавляется сам.
    pub async fn post(&self, path: &str, pairs: &[(&str, &str)]) -> Page {
        let token = self.csrf_now();
        let mut all: Vec<(&str, &str)> = vec![("csrfmiddlewaretoken", token.as_str())];
        all.extend_from_slice(pairs);
        let response = self.client.post(common::url(path)).form(&all).send().await.unwrap();
        page(response).await
    }

    /// POST multipart: поля и файлы (имя поля, имя файла, содержимое).
    pub async fn post_multipart(&self, path: &str, pairs: &[(&str, &str)], files: &[(&str, &str, &[u8])]) -> Page {
        let boundary = format!("----ombor{}", Uuid::new_v4().simple());
        let mut body: Vec<u8> = Vec::new();
        let token = self.csrf_now();
        let mut all: Vec<(&str, &str)> = vec![("csrfmiddlewaretoken", token.as_str())];
        all.extend_from_slice(pairs);
        for (name, value) in all {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
            );
        }
        for (name, filename, data) in files {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(data);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let response = self
            .client
            .post(common::url(path))
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .body(body)
            .send()
            .await
            .unwrap();
        page(response).await
    }

    /// Сообщения (тосты) следующей страницы.
    pub async fn messages(&self) -> Vec<String> {
        let page = self.get("/admin/").await;
        toasts(&page.body)
    }
}

/// Текст без тегов, как есть (для строк, где теги внутри фразы: ссылки в сообщениях).
pub fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            other => out.push(other),
        }
    }
    decode(out.trim())
}

/// Тексты сообщений на странице.
pub fn toasts(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find("class=\"toast-text\">") {
        let from = at + "class=\"toast-text\">".len();
        let end = rest[from..].find("</span>").map(|e| e + from).unwrap_or(rest.len());
        out.push(strip_tags(&rest[from..end]));
        rest = &rest[end..];
    }
    out
}

async fn page(response: reqwest::Response) -> Page {
    let status = response.status().as_u16();
    let location = response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
    let body = response.text().await.unwrap_or_default();
    Page { status, location, body }
}

/// Сотрудник: is_staff, при желании суперпользователь, права по «app.codename».
pub fn staff(conn: &mut PgConnection, username: &str, superuser: bool, perms: &[&str]) -> User {
    let user: User = diesel::insert_into(users_user::table)
        .values((
            users_user::password.eq(ombor::auth::password::make(PASSWORD)),
            users_user::is_superuser.eq(superuser),
            users_user::uid.eq(Uuid::new_v4()),
            users_user::username.eq(username),
            users_user::name.eq(""),
            users_user::gender.eq(""),
            users_user::is_staff.eq(true),
            users_user::is_active.eq(true),
            users_user::date_joined.eq(time::now()),
            users_user::role.eq("company"),
        ))
        .returning(User::as_returning())
        .get_result(conn)
        .unwrap();
    for code in perms {
        grant(conn, user.id, code);
    }
    user
}

/// Право «app_label.codename» пользователю напрямую.
pub fn grant(conn: &mut PgConnection, user_id: i64, code: &str) {
    let (app, codename) = code.split_once('.').unwrap();
    let added = diesel::sql_query(
        "INSERT INTO users_user_user_permissions (user_id, permission_id)
         SELECT $1, p.id FROM auth_permission p JOIN django_content_type ct ON ct.id = p.content_type_id
         WHERE ct.app_label = $2 AND p.codename = $3",
    )
    .bind::<BigInt, _>(user_id)
    .bind::<Text, _>(app)
    .bind::<Text, _>(codename)
    .execute(conn)
    .unwrap();
    assert_eq!(added, 1, "нет права {code}");
}

/// Строки журнала админки по объекту: (флаг, представление, сообщение).
pub fn log_entries(conn: &mut PgConnection, app: &str, model: &str, object_id: &str) -> Vec<(i16, String, String)> {
    #[derive(QueryableByName)]
    struct Entry {
        #[diesel(sql_type = diesel::sql_types::SmallInt)]
        action_flag: i16,
        #[diesel(sql_type = Text)]
        object_repr: String,
        #[diesel(sql_type = Text)]
        change_message: String,
    }
    diesel::sql_query(
        "SELECT l.action_flag, l.object_repr, l.change_message FROM django_admin_log l
         JOIN django_content_type ct ON ct.id = l.content_type_id
         WHERE ct.app_label = $1 AND ct.model = $2 AND l.object_id = $3 ORDER BY l.id",
    )
    .bind::<Text, _>(app)
    .bind::<Text, _>(model)
    .bind::<Text, _>(object_id)
    .load::<Entry>(conn)
    .unwrap()
    .into_iter()
    .map(|e| (e.action_flag, e.object_repr, e.change_message))
    .collect()
}

/// Число строк в таблице по условию «столбец = значение» (только для имён из тестов).
pub fn count_where(conn: &mut PgConnection, table: &str, column: &str, value: i64) -> i64 {
    #[derive(QueryableByName)]
    struct N {
        #[diesel(sql_type = BigInt)]
        n: i64,
    }
    diesel::sql_query(format!("SELECT count(*) AS n FROM {table} WHERE {column} = $1"))
        .bind::<BigInt, _>(value)
        .get_result::<N>(conn)
        .unwrap()
        .n
}

/// id типа содержимого.
pub fn content_type(conn: &mut PgConnection, app: &str, model: &str) -> i32 {
    #[derive(QueryableByName)]
    struct Id {
        #[diesel(sql_type = Integer)]
        id: i32,
    }
    diesel::sql_query("SELECT id FROM django_content_type WHERE app_label = $1 AND model = $2")
        .bind::<Text, _>(app)
        .bind::<Text, _>(model)
        .get_result::<Id>(conn)
        .unwrap()
        .id
}

/// Ждёт, пока поток событий сервера начнёт слушать NOTIFY: иначе первое событие теста
/// может уйти раньше, чем слушатель подключится.
pub async fn events_ready() {
    let state = &common::server().state;
    let group = format!("probe.{}", common::prefix());
    let mut member = state.hub.join(vec![group.clone()]);
    for _ in 0..100 {
        let probe = group.clone();
        state.db.run(move |conn| Ok(ombor::events::notify(conn, &probe, "ping")?)).await.unwrap();
        if tokio::time::timeout(std::time::Duration::from_millis(100), member.events.recv()).await.is_ok() {
            return;
        }
    }
    panic!("слушатель событий не подключился");
}

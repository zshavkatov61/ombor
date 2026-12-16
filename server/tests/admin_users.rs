//! Админка пользователей: форма добавления (логин и два пароля), правила роли и места,
//! смена пароля администратором, вход по логину и подтверждённой почте
//! (backend/tests/test_users.py).

mod common;
#[path = "admin_support/mod.rs"]
mod support;

use common::*;
use diesel::prelude::*;
use ombor::models::User;
use ombor::schema::{users_user, users_useremail};
use support::*;
use uuid::Uuid;

async fn root() -> Browser {
    let p = prefix();
    staff(&mut conn(), &format!("{p}_root"), true, &[]);
    Browser::login(&format!("{p}_root")).await
}

fn user(name: &str) -> User {
    users_user::table.filter(users_user::username.eq(name)).select(User::as_select()).first(&mut conn()).unwrap()
}

fn add_email(conn: &mut PgConnection, user: &User, email: &str, verified: bool) -> diesel::QueryResult<usize> {
    let now = ombor::time::now();
    diesel::insert_into(users_useremail::table)
        .values((
            users_useremail::uid.eq(Uuid::new_v4()),
            users_useremail::created_at.eq(now),
            users_useremail::updated_at.eq(now),
            users_useremail::email.eq(email),
            users_useremail::is_verified.eq(verified),
            users_useremail::user_id.eq(user.id),
        ))
        .execute(conn)
}

/// Поля формы добавления, ожидаемые ошибки по порядку и общая подсказка.
type AddCase<'a> = (Vec<(&'a str, String)>, Vec<&'a str>, &'a str);
/// Изменения формы пользователя и ожидаемые общие ошибки.
type ChangeCase<'a> = (Vec<(&'a str, &'a str)>, Vec<&'a str>);

#[tokio::test]
async fn add_form_checks_username_and_passwords_like_django() {
    let w = make_world();
    let browser = root().await;
    let p = prefix();
    let fresh = format!("{p}new");
    let cases: Vec<AddCase> = vec![
        (
            vec![("username", String::new()), ("password1", String::new()), ("password2", String::new())],
            vec!["Обязательное поле."; 3],
            "Пожалуйста, исправьте ошибки ниже.",
        ),
        (
            vec![("username", "новый".into()), ("password1", PASSWORD.into()), ("password2", PASSWORD.into())],
            vec![
                "Введите правильное имя пользователя. Это значение может содержать только строчные буквы латиницы a-z без умляутов, прописные буквы A-Z, цифры и символы @/./+/-/_.",
            ],
            "Пожалуйста, исправьте ошибку ниже.",
        ),
        (
            vec![("username", "abc".into()), ("password1", PASSWORD.into()), ("password2", PASSWORD.into())],
            vec!["Убедитесь, что это значение содержит не менее 5 символов (сейчас 3)."],
            "Пожалуйста, исправьте ошибку ниже.",
        ),
        (
            vec![("username", w.boss.username.to_uppercase()), ("password1", PASSWORD.into()), ("password2", PASSWORD.into())],
            vec!["Пользователь с таким именем уже существует."],
            "Пожалуйста, исправьте ошибку ниже.",
        ),
        (
            vec![("username", fresh.clone()), ("password1", "abc".into()), ("password2", "abd".into())],
            vec!["Введенные пароли не совпадают."],
            "Пожалуйста, исправьте ошибку ниже.",
        ),
        (
            vec![("username", fresh.clone()), ("password1", format!("{fresh}x")), ("password2", format!("{fresh}x"))],
            vec!["Введённый пароль слишком похож на Имя пользователя."],
            "Пожалуйста, исправьте ошибку ниже.",
        ),
        (
            vec![("username", fresh.clone()), ("password1", "12345678".into()), ("password2", "12345678".into())],
            vec!["Введённый пароль слишком широко распространён.", "Введённый пароль состоит только из цифр."],
            "Пожалуйста, исправьте ошибку ниже.",
        ),
        (
            vec![("username", fresh.clone()), ("password1", String::new()), ("password2", "x".into())],
            vec![
                "Обязательное поле.",
                "Введённый пароль слишком короткий. Он должен состоять из как минимум 8 символов.",
                "Введённый пароль слишком широко распространён.",
            ],
            "Пожалуйста, исправьте ошибки ниже.",
        ),
    ];
    for (data, errors, note) in cases {
        let pairs: Vec<(&str, &str)> = data.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let page = browser.post("/admin/users/user/add/", &pairs).await;
        assert_eq!(page.status, 200, "{data:?}");
        let text = page.text();
        assert!(text.contains(note), "{data:?}: {text}");
        let mut at = 0;
        for error in &errors {
            let found = text[at..].find(error).unwrap_or_else(|| panic!("{data:?}: нет «{error}» в {text}"));
            at += found + error.len();
        }
    }
    let count: i64 = users_user::table.filter(users_user::username.eq(&fresh)).count().get_result(&mut conn()).unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn added_user_opens_for_further_editing() {
    let browser = root().await;
    let p = prefix();
    let name = format!("{p}new");
    let form = browser.get("/admin/users/user/add/").await;
    assert!(
        form.text().contains("После того, как вы создадите пользователя, у вас появится больше возможностей по редактированию.")
    );
    let page = browser
        .post(
            "/admin/users/user/add/",
            &[("username", &name), ("password1", "Ahmad-pass-2026"), ("password2", "Ahmad-pass-2026"), ("_save", "Сохранить")],
        )
        .await;
    let created = user(&name);
    let change_url = format!("/admin/users/user/{}/change/", created.id);
    assert_eq!((page.status, page.location.as_deref()), (302, Some(change_url.as_str())));
    let form = browser.get(&change_url).await;
    assert_eq!(
        toasts(&form.body),
        [format!("Пользователь \"{name}\" был успешно добавлен. Вы можете снова изменить этот объект ниже.")]
    );
    // Значения по умолчанию модели: роль компании, активен, без фото, пароль Django.
    assert_eq!(
        (created.role.as_str(), created.is_active, created.is_staff, created.is_superuser),
        ("company", true, false, false)
    );
    assert_eq!(created.picture.as_deref(), Some(""));
    assert!(ombor::auth::password::verify("Ahmad-pass-2026", &created.password));
    assert_eq!(
        log_entries(&mut conn(), "users", "user", &created.id.to_string()),
        [(1, name.clone(), "[{\"added\": {}}]".to_string())]
    );
    // Сводка пароля вместо самого пароля.
    let text = form.text();
    assert!(text.contains("алгоритм : pbkdf2_sha256") || text.contains("алгоритм: pbkdf2_sha256"), "{text}");
    assert!(text.contains("Сбросить пароль"));
    assert!(text.contains("Мы не храним сырые пароли, поэтому не существует способа посмотреть пароль пользователя."));
    for title in ["Персональная информация", "Права доступа", "Ombor", "Важные даты"]
    {
        assert!(text.contains(title), "{title}");
    }
    let other = format!("{p}two");
    let page = browser
        .post(
            "/admin/users/user/add/",
            &[("username", &other), ("password1", "Ahmad-pass-2026"), ("password2", "Ahmad-pass-2026"), ("_addanother", "1")],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/admin/users/user/add/"));
    assert_eq!(
        browser.messages().await,
        [format!("Пользователь “{other}“ был успешно добавлен. Вы можете добавить еще один Пользователь ниже.")]
    );
}

/// Поля формы изменения пользователя с текущими значениями.
async fn change_form(browser: &Browser, id: i64) -> Vec<(String, String)> {
    let page = browser.get(&format!("/admin/users/user/{id}/change/")).await;
    assert_eq!(page.status, 200);
    let mut pairs = Vec::new();
    for name in [
        "username",
        "name",
        "date_of_birth",
        "gender",
        "company",
        "role",
        "location",
        "last_login_0",
        "last_login_1",
        "date_joined_0",
        "date_joined_1",
    ] {
        let value = match name {
            "gender" | "role" => selected(&page.body, name),
            _ => input_value(&page.body, name).unwrap_or_default(),
        };
        pairs.push((name.to_string(), value));
    }
    if page.has("name=\"is_active\" id=\"id_is_active\" checked") {
        pairs.push(("is_active".into(), "on".into()));
    }
    pairs
}

fn selected(html: &str, name: &str) -> String {
    let start = html.find(&format!("<select name=\"{name}\"")).unwrap();
    let end = start + html[start..].find("</select>").unwrap();
    let block = &html[start..end];
    match block.find(" selected") {
        Some(at) => {
            let open = block[..at].rfind("value=\"").unwrap() + 7;
            let close = open + block[open..].find('"').unwrap();
            decode(&block[open..close])
        }
        None => String::new(),
    }
}

fn with(mut pairs: Vec<(String, String)>, changes: &[(&str, &str)]) -> Vec<(String, String)> {
    for (key, value) in changes {
        match pairs.iter_mut().find(|(k, _)| k == key) {
            Some(pair) => pair.1 = value.to_string(),
            None => pairs.push((key.to_string(), value.to_string())),
        }
    }
    pairs
}

async fn post_pairs(browser: &Browser, path: &str, pairs: &[(String, String)]) -> Page {
    let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    browser.post(path, &refs).await
}

#[tokio::test]
async fn role_must_match_location_like_user_clean() {
    let w = make_world();
    let browser = root().await;
    let target = create_user(&mut conn(), &format!("{}_free", w.prefix), &w.company, "company", None);
    let path = format!("/admin/users/user/{}/change/", target.id);
    let form = change_form(&browser, target.id).await;
    let company = w.company.id.to_string();
    let shop = w.shop1.id.to_string();
    let other = make_world();
    let other_shop = other.shop1.id.to_string();
    let role_mismatch = "Роль не подходит к выбранному складу или магазину.";
    let cases: Vec<ChangeCase> = vec![
        (vec![("role", "store")], vec!["Выберите склад или магазин."]),
        (vec![("role", "company"), ("location", &shop)], vec!["Аккаунт компании не привязывается к складу или магазину."]),
        (vec![("role", "warehouse"), ("location", &shop)], vec![role_mismatch]),
        // Вид подходит, дело в компании: у Django и здесь было «Роль не подходит…».
        (vec![("role", "store"), ("location", &shop), ("company", "")], vec!["Укажите компанию пользователя."]),
        (vec![("role", "store"), ("location", &other_shop), ("company", &company)], vec!["Склад или магазин другой компании."]),
        // Место с ошибкой поля: только она, без сравнения роли с прежним местом.
        (
            vec![("role", "warehouse"), ("location", "999999999")],
            vec!["Выберите корректный вариант. Вашего варианта нет среди допустимых значений."],
        ),
    ];
    for (changes, errors) in cases {
        let page = post_pairs(&browser, &path, &with(form.clone(), &changes)).await;
        assert_eq!(page.status, 200, "{changes:?}");
        let text = page.text();
        assert!(text.contains("Пожалуйста, исправьте ошибку ниже."), "{changes:?}: {text}");
        for error in &errors {
            assert!(text.contains(error), "{changes:?}: нет «{error}»");
        }
        if !errors.contains(&role_mismatch) {
            assert!(!text.contains(role_mismatch), "{changes:?}: {text}");
        }
        // Одна понятная ошибка, без технического «Нарушено ограничение …» (оно было у Django).
        assert!(!text.contains("Нарушено ограничение"), "{changes:?}: {text}");
    }
    let ok = with(
        form.clone(),
        &[("role", "store"), ("location", &shop), ("company", &company), ("name", "Кассир"), ("is_staff", "on")],
    );
    let page = post_pairs(&browser, &path, &ok).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/users/user/")), "{}", page.text());
    let saved = user(&target.username);
    assert_eq!(
        (saved.role.as_str(), saved.location_id, saved.is_staff, saved.name.as_str()),
        ("store", Some(w.shop1.id), true, "Кассир")
    );
    let entries = log_entries(&mut conn(), "users", "user", &target.id.to_string());
    assert_eq!(
        entries,
        [(
            2,
            format!("{} (Кассир)", target.username),
            "[{\"changed\": {\"fields\": [\"Name\", \"Staff status\", \"\\u0420\\u043e\\u043b\\u044c\", \"\\u0421\\u043a\\u043b\\u0430\\u0434 \\u0438\\u043b\\u0438 \\u043c\\u0430\\u0433\\u0430\\u0437\\u0438\\u043d\"]}}]"
                .to_string()
        )]
    );
    let history = browser.get(&format!("/admin/users/user/{}/history/", target.id)).await;
    assert!(history.text().contains("Изменено Имя, Статус персонала, Роль и Склад или магазин."), "{}", history.text());
}

#[tokio::test]
async fn admin_sets_password_with_validators() {
    let w = make_world();
    let browser = root().await;
    let path = format!("/admin/users/user/{}/password/", w.shop1_user.id);
    let page = browser.get(&path).await;
    assert_eq!(page.status, 200);
    assert!(page.has(&format!("<title>Изменить пароль: {} | Администрирование сайта Ombor</title>", w.shop1_user.username)));
    assert!(
        page.has(&format!("Введите новый пароль для пользователя <strong>{}</strong>.", w.shop1_user.username)),
        "{}",
        page.body
    );
    let page = browser.post(&path, &[("password1", "abc"), ("password2", "abd"), ("usable_password", "true")]).await;
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибку ниже."), "{text}");
    assert!(text.contains("Введенные пароли не совпадают."));
    let similar = format!("{}x1", w.shop1_user.username);
    let page = browser.post(&path, &[("password1", &similar), ("password2", &similar), ("usable_password", "true")]).await;
    assert!(page.text().contains("Введённый пароль слишком похож на Имя пользователя."), "{}", page.text());
    let page = browser
        .post(&path, &[("password1", "Ahmad-pass-2026"), ("password2", "Ahmad-pass-2026"), ("usable_password", "true")])
        .await;
    let change = format!("/admin/users/user/{}/change/", w.shop1_user.id);
    assert_eq!((page.status, page.location.as_deref()), (302, Some(change.as_str())));
    assert_eq!(browser.messages().await, ["Пароль успешно изменен."]);
    let saved = user(&w.shop1_user.username);
    assert!(ombor::auth::password::verify("Ahmad-pass-2026", &saved.password));
    assert_eq!(
        log_entries(&mut conn(), "users", "user", &w.shop1_user.id.to_string()),
        [(2, w.shop1_user.username.clone(), "[{\"changed\": {\"fields\": [\"password\"]}}]".to_string())]
    );
    // Запрет входа по паролю — только кнопкой «Запретить…».
    let page = browser.post(&path, &[("usable_password", "false"), ("set-password", "1")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(browser.messages().await, ["Отправлены взаимоисключающие данные. Измените данные и попробуйте снова."]);
    let page = browser.post(&path, &[("usable_password", "false"), ("unset-password", "1")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(change.as_str())));
    assert_eq!(browser.messages().await, ["Аутентификация по паролю была запрещена."]);
    let saved = user(&w.shop1_user.username);
    assert!(!ombor::auth::password::is_usable(&saved.password));
    let page = browser.get(&path).await;
    assert!(page.has(&format!("<title>Задать пароль: {} | Администрирование сайта Ombor</title>", w.shop1_user.username)));
    assert!(page.text().contains("Разрешить аутентификацию по паролю"));
    let form = browser.get(&change).await;
    assert!(form.text().contains("Пароль не задан."), "{}", form.text());
    assert_eq!(browser.get("/admin/users/user/999999999/password/").await.status, 404);
}

// ---------------------------------------------------------------- backend/tests/test_users.py

#[test]
fn lookup_by_username() {
    let conn = &mut conn();
    let w = make_world();
    let found = ombor::auth::authenticate(conn, &w.boss.username, PASSWORD).unwrap();
    assert_eq!(found.map(|u| u.id), Some(w.boss.id));
}

#[test]
fn lookup_by_verified_email() {
    let conn = &mut conn();
    let w = make_world();
    let email = format!("{}.verified@example.com", w.prefix);
    add_email(conn, &w.boss, &email, true).unwrap();
    let found = ombor::auth::authenticate(conn, &email, PASSWORD).unwrap();
    assert_eq!(found.map(|u| u.id), Some(w.boss.id));
    // Почта без учёта регистра, как emails__email__iexact.
    let found = ombor::auth::authenticate(conn, &email.to_uppercase(), PASSWORD).unwrap();
    assert_eq!(found.map(|u| u.id), Some(w.boss.id));
}

#[test]
fn unverified_email_is_not_a_natural_key() {
    let conn = &mut conn();
    let w = make_world();
    let email = format!("{}@example.com", w.prefix);
    add_email(conn, &w.boss, &email, false).unwrap();
    assert!(ombor::auth::authenticate(conn, &email, PASSWORD).unwrap().is_none());
}

#[test]
fn duplicate_unverified_emails_do_not_crash() {
    let conn = &mut conn();
    let w = make_world();
    let email = format!("dup.{}@example.com", w.prefix);
    add_email(conn, &w.boss, &email, false).unwrap();
    add_email(conn, &w.shop1_user, &email, false).unwrap();
    assert!(ombor::auth::authenticate(conn, &email, PASSWORD).unwrap().is_none());
}

#[test]
fn verified_email_unique_constraint() {
    let conn = &mut conn();
    let w = make_world();
    let email = format!("{}.unique@example.com", w.prefix);
    add_email(conn, &w.boss, &email, true).unwrap();
    let error = add_email(conn, &w.boss, &email, true).unwrap_err();
    assert!(ombor::db::is_unique_violation(&error), "{error:?}");
}

#[tokio::test]
async fn email_added_in_admin_gets_timestamps_and_constraint_message() {
    let w = make_world();
    let browser = root().await;
    let email = format!("{}.admin@example.com", w.prefix);
    let boss = w.boss.id.to_string();
    let page = browser.post("/admin/users/useremail/add/", &[("email", &email), ("user", &boss), ("is_verified", "on")]).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let (created, updated): (ombor::time::Moment, ombor::time::Moment) = users_useremail::table
        .filter(users_useremail::email.eq(&email))
        .select((users_useremail::created_at, users_useremail::updated_at))
        .first(&mut conn())
        .unwrap();
    assert!(updated >= created);
    let page = browser.post("/admin/users/useremail/add/", &[("email", &email), ("user", &boss), ("is_verified", "on")]).await;
    assert_eq!(page.status, 200);
    // Понятный текст под полем адреса, а не «Нарушено ограничение "unique_verified_email"».
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибку ниже."), "{text}");
    assert!(!text.contains("Нарушено ограничение"), "{text}");
    let field = &page.body[page.body.find("field-email").expect("строка поля адреса")..];
    let field = &field[..field.find("field-user").unwrap_or(field.len())];
    assert!(text_of(field).contains("Такой адрес уже подтверждён."), "{}", page.body);
    // Неподтверждённых одинаковых адресов может быть сколько угодно.
    let page = browser.post("/admin/users/useremail/add/", &[("email", &email), ("user", &boss)]).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let page = browser.post("/admin/users/useremail/add/", &[("email", "not-an-email"), ("user", &boss)]).await;
    assert!(page.text().contains("Введите правильный адрес электронной почты."));
    // Сотрудник может войти в админку по подтверждённой почте.
    let worker = staff(&mut conn(), &format!("{}_mailer", w.prefix), false, &[]);
    let mail = format!("{}.staff@example.com", w.prefix);
    add_email(&mut conn(), &worker, &mail, true).unwrap();
    let anonymous = Browser::anonymous().await;
    let page = anonymous.post("/admin/login/", &[("username", &mail), ("password", PASSWORD), ("next", "/admin/")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/")));
}

/// Отметка «менеджер»: видна в форме, бывает только у входа склада или магазина, есть фильтр.
#[tokio::test]
async fn manager_flag_is_only_for_place_users() {
    let w = make_world();
    let browser = root().await;
    let target = create_user(&mut conn(), &format!("{}_mgr", w.prefix), &w.company, "company", None);
    let path = format!("/admin/users/user/{}/change/", target.id);
    let page = browser.get(&path).await;
    assert!(page.has("id=\"id_is_manager\""), "{}", page.text());
    assert!(page.text().contains("Может добавлять и списывать товар в программе своего склада или магазина."));
    let form = change_form(&browser, target.id).await;
    let page = post_pairs(&browser, &path, &with(form.clone(), &[("is_manager", "on")])).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Менеджер бывает только у склада или магазина."), "{}", page.text());
    assert!(!user(&target.username).is_manager);
    let shop = w.shop1.id.to_string();
    let ok = with(form, &[("role", "store"), ("location", &shop), ("is_manager", "on")]);
    let page = post_pairs(&browser, &path, &ok).await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert!(user(&target.username).is_manager);
    let list = browser.get("/admin/users/user/?is_manager__exact=1").await;
    assert_eq!(list.status, 200);
    assert!(list.text().contains(&target.username));
    assert!(!list.text().contains(&w.shop1_user.username));
}

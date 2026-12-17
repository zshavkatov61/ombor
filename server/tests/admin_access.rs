//! Админка: вход только для сотрудников, защита от перебора, выход, права как в Django,
//! смена своего пароля.

mod common;
#[path = "admin_support/mod.rs"]
mod support;

use common::*;
use diesel::prelude::*;
use ombor::schema::{
    auth_group, auth_group_permissions, auth_permission, django_content_type, django_session, users_user, users_user_groups,
};
use support::*;

const INVALID_LOGIN: &str =
    "Пожалуйста, введите корректные Имя пользователя и пароль учётной записи. Оба поля могут быть чувствительны к регистру.";

#[tokio::test]
async fn anonymous_is_sent_to_login_with_next() {
    let browser = Browser::anonymous().await;
    let page = browser.get("/admin/").await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/login/?next=%2Fadmin%2F")));
    let page = browser.get("/admin/companies/company/?q=a").await;
    assert_eq!(page.status, 302);
    assert_eq!(page.location.as_deref(), Some("/admin/login/?next=%2Fadmin%2Fcompanies%2Fcompany%2F%3Fq%3Da"));
    let login = browser.get("/admin/login/?next=/admin/").await;
    assert_eq!(login.status, 200);
    assert!(login.has("<title>Войти | Администрирование сайта Ombor</title>"), "{}", login.body);
}

#[tokio::test]
async fn slashes_are_appended_like_django() {
    let browser = Browser::anonymous().await;
    let page = browser.get("/admin").await;
    assert_eq!((page.status, page.location.as_deref()), (301, Some("/admin/")));
    let p = prefix();
    staff(&mut conn(), &format!("{p}_root"), true, &[]);
    let browser = Browser::login(&format!("{p}_root")).await;
    let page = browser.get("/admin/companies/company").await;
    assert_eq!((page.status, page.location.as_deref()), (301, Some("/admin/companies/company/")));
    let page = browser.get("/admin/companies/nope/").await;
    assert_eq!(page.status, 404);
    let page = browser.get("/admin/nope/").await;
    assert_eq!(page.status, 404);
}

#[tokio::test]
async fn only_active_staff_get_in() {
    let w = make_world();
    let conn = &mut conn();
    let worker = staff(conn, &format!("{}_staff", w.prefix), false, &[]);
    let retired = staff(conn, &format!("{}_retired", w.prefix), false, &[]);
    diesel::update(users_user::table.find(retired.id)).set(users_user::is_active.eq(false)).execute(conn).unwrap();

    let browser = Browser::anonymous().await;
    // Обычный пользователь кабинета: правильный пароль, но не сотрудник.
    let page = browser.post("/admin/login/?next=/admin/", &[("username", &w.boss.username), ("password", PASSWORD)]).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains(INVALID_LOGIN), "{}", page.text());
    assert!(page.has("<title>Ошибка: Войти | Администрирование сайта Ombor</title>"));
    // Отключённый сотрудник.
    let page = browser.post("/admin/login/", &[("username", &retired.username), ("password", PASSWORD)]).await;
    assert!(page.text().contains(INVALID_LOGIN));
    // Неверный пароль.
    let page = browser.post("/admin/login/", &[("username", &worker.username), ("password", "wrong")]).await;
    assert!(page.text().contains(INVALID_LOGIN));
    // Пустые поля: ошибки полей и общая подсказка.
    let page = browser.post("/admin/login/", &[("username", ""), ("password", "")]).await;
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибки ниже."), "{text}");
    assert_eq!(text.matches("Обязательное поле.").count(), 2);
    let page = browser.post("/admin/login/", &[("username", "x"), ("password", "")]).await;
    assert!(page.text().contains("Пожалуйста, исправьте ошибку ниже."));
    // Сотрудник входит и попадает туда, откуда пришёл.
    let page = browser
        .post("/admin/login/", &[("username", &worker.username), ("password", PASSWORD), ("next", "/admin/companies/company/")])
        .await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/companies/company/")));
    // Уже вошедший сотрудник со страницы входа уходит на главную админки.
    let page = browser.get("/admin/login/").await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/")));
    // Чужой адрес в next не принимается: как LOGIN_REDIRECT_URL в Django.
    let other = Browser::anonymous().await;
    let page = other
        .post("/admin/login/", &[("username", &worker.username), ("password", PASSWORD), ("next", "https://evil.example/")])
        .await;
    assert_eq!(page.location.as_deref(), Some("/"));
}

#[tokio::test]
async fn logged_in_non_staff_sees_not_authorized_message() {
    let w = make_world();
    let conn = &mut conn();
    // Сессия кабинета обычного пользователя (cookie общая с кабинетом).
    let key = ombor::auth::random_key(32);
    let data = ombor::web::SessionData {
        user_id: Some(w.boss.id),
        auth_hash: Some(ombor::web::auth_hash(&server().state.config.secret_key, &w.boss.password)),
        ..Default::default()
    };
    diesel::insert_into(django_session::table)
        .values((
            django_session::session_key.eq(&key),
            django_session::session_data.eq(serde_json::to_string(&data).unwrap()),
            django_session::expire_date.eq(ombor::time::now() + chrono::TimeDelta::days(1)),
        ))
        .execute(conn)
        .unwrap();
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let cookie = format!("sessionid={key}");
    let response = client.get(url("/admin/")).header("cookie", &cookie).send().await.unwrap();
    assert_eq!(response.status(), 302);
    let response = client.get(url("/admin/login/?next=/admin/")).header("cookie", &cookie).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let text = text_of(&response.text().await.unwrap());
    assert!(
        text.contains(&format!(
            "Вы вошли в систему как {}, однако у вас недостаточно прав для просмотра данной страницы. Возможно, вы хотели бы войти в систему, используя другую учётную запись?",
            w.boss.username
        )),
        "{text}"
    );
}

#[tokio::test]
async fn ten_failures_block_even_the_right_password() {
    let p = prefix();
    let user = staff(&mut conn(), &format!("{p}_guard"), false, &[]);
    let browser = Browser::anonymous().await;
    for _ in 0..ombor::auth::limits::MAX_FAILURES {
        let page = browser.post("/admin/login/", &[("username", &user.username), ("password", "wrong")]).await;
        assert!(page.text().contains(INVALID_LOGIN));
    }
    let page = browser.post("/admin/login/", &[("username", &user.username), ("password", PASSWORD)]).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains(ombor::auth::limits::MESSAGE), "{}", page.text());
    // Регистр и пробелы в логине не обходят блокировку.
    let page = browser
        .post("/admin/login/", &[("username", &format!(" {} ", user.username.to_uppercase())), ("password", PASSWORD)])
        .await;
    assert!(page.text().contains(ombor::auth::limits::MESSAGE));
    server().state.limits.clear();
}

#[tokio::test]
async fn logout_is_post_only_and_leads_to_cabinet_login() {
    let p = prefix();
    staff(&mut conn(), &format!("{p}_out"), true, &[]);
    let browser = Browser::login(&format!("{p}_out")).await;
    assert_eq!(browser.get("/admin/logout/").await.status, 405);
    let page = browser.post("/admin/logout/", &[]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/login/")));
    assert_eq!(browser.get("/admin/").await.status, 302);
    // Не сотрудника выход админки не трогает: переход на главную админки, как admin_view.
    let anonymous = Browser::anonymous().await;
    assert_eq!(anonymous.get("/admin/logout/").await.location.as_deref(), Some("/admin/"));
    assert_eq!(anonymous.post("/admin/logout/", &[]).await.location.as_deref(), Some("/admin/"));
    // Без токена CSRF выйти нельзя.
    let browser = Browser::login(&format!("{p}_out")).await;
    let response = browser.client.post(url("/admin/logout/")).form(&[("x", "1")]).send().await.unwrap();
    assert_eq!(response.status(), 403);
    assert_eq!(browser.get("/admin/").await.status, 200);
}

#[tokio::test]
async fn staff_without_permissions_sees_nothing() {
    let w = make_world();
    let user = staff(&mut conn(), &format!("{}_none", w.prefix), false, &[]);
    let browser = Browser::login(&user.username).await;
    let index = browser.get("/admin/").await;
    assert_eq!(index.status, 200);
    assert!(index.text().contains("У вас недостаточно полномочий для просмотра или изменения чего либо."));
    assert!(!index.has("/admin/companies/company/"));
    for path in [
        "/admin/companies/company/".to_string(),
        "/admin/companies/company/add/".to_string(),
        format!("/admin/companies/company/{}/change/", w.company.id),
        format!("/admin/companies/company/{}/delete/", w.company.id),
        format!("/admin/companies/company/{}/history/", w.company.id),
        format!("/admin/users/user/{}/password/", w.boss.id),
    ] {
        assert_eq!(browser.get(&path).await.status, 403, "{path}");
    }
    // Раздел без видимых моделей — 404, как app_index в Django.
    assert_eq!(browser.get("/admin/companies/").await.status, 404);
}

#[tokio::test]
async fn view_permission_is_read_only() {
    let w = make_world();
    let user = staff(&mut conn(), &format!("{}_viewer", w.prefix), false, &["companies.view_company"]);
    let browser = Browser::login(&user.username).await;
    let list = browser.get("/admin/companies/company/").await;
    assert_eq!(list.status, 200);
    assert!(list.has("<title>Выберите компания для просмотра | Администрирование сайта Ombor</title>"));
    assert!(!list.has("name=\"_selected_action\""), "без права удаления нет действий");
    assert!(!list.has("/admin/companies/company/add/"));
    let change = browser.get(&format!("/admin/companies/company/{}/change/", w.company.id)).await;
    assert_eq!(change.status, 200);
    assert!(change.has("<title>Просмотреть компания | Администрирование сайта Ombor</title>"));
    assert!(!change.has("name=\"_save\""));
    assert!(!change.has("/delete/"));
    let post = browser
        .post(
            &format!("/admin/companies/company/{}/change/", w.company.id),
            &[("name", "Взлом"), ("is_approved", "on"), ("is_active", "on")],
        )
        .await;
    assert_eq!(post.status, 403);
    assert_eq!(browser.get("/admin/companies/company/add/").await.status, 403);
    assert_eq!(browser.get(&format!("/admin/companies/company/{}/delete/", w.company.id)).await.status, 403);
    let history = browser.get(&format!("/admin/companies/company/{}/history/", w.company.id)).await;
    assert_eq!(history.status, 200);
    // Другие модели не видны вовсе.
    assert_eq!(browser.get("/admin/companies/location/").await.status, 403);
    let index = browser.get("/admin/").await;
    assert!(index.has("/admin/companies/company/"), "{}", index.body);
    assert!(!index.has("/admin/companies/location/"));
}

#[tokio::test]
async fn group_permissions_count_like_own() {
    let w = make_world();
    let conn = &mut conn();
    let user = staff(conn, &format!("{}_grouped", w.prefix), false, &[]);
    let group_id: i32 = diesel::insert_into(auth_group::table)
        .values(auth_group::name.eq(format!("{} редакторы", w.prefix)))
        .returning(auth_group::id)
        .get_result(conn)
        .unwrap();
    let permission: i32 = auth_permission::table
        .inner_join(django_content_type::table)
        .filter(django_content_type::app_label.eq("companies"))
        .filter(auth_permission::codename.eq("change_company"))
        .select(auth_permission::id)
        .first(conn)
        .unwrap();
    diesel::insert_into(auth_group_permissions::table)
        .values((auth_group_permissions::group_id.eq(group_id), auth_group_permissions::permission_id.eq(permission)))
        .execute(conn)
        .unwrap();
    diesel::insert_into(users_user_groups::table)
        .values((users_user_groups::user_id.eq(user.id), users_user_groups::group_id.eq(group_id)))
        .execute(conn)
        .unwrap();
    let browser = Browser::login(&user.username).await;
    let list = browser.get("/admin/companies/company/").await;
    assert!(list.has("<title>Выберите компания для изменения | Администрирование сайта Ombor</title>"), "{}", list.text());
    let page = browser
        .post(
            &format!("/admin/companies/company/{}/change/", w.company.id),
            &[
                ("name", &format!("{} группа", w.company.name)),
                ("tin", ""),
                ("phone", ""),
                ("is_approved", "on"),
                ("is_active", "on"),
            ],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
}

#[tokio::test]
async fn own_password_change_keeps_the_session() {
    let p = prefix();
    let user = staff(&mut conn(), &format!("{p}_self"), false, &[]);
    let browser = Browser::login(&user.username).await;
    let form = browser.get("/admin/password_change/").await;
    assert_eq!(form.status, 200);
    assert!(form.text().contains("В целях безопасности, пожалуйста, введите свой старый пароль"));
    let page = browser
        .post("/admin/password_change/", &[("old_password", "bad"), ("new_password1", "abc"), ("new_password2", "abd")])
        .await;
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибки ниже."), "{text}");
    assert!(text.contains("Ваш старый пароль введен неправильно. Пожалуйста, введите его снова."));
    assert!(text.contains("Введенные пароли не совпадают."));
    let page = browser
        .post(
            "/admin/password_change/",
            &[("old_password", PASSWORD), ("new_password1", "12345678"), ("new_password2", "12345678")],
        )
        .await;
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибку ниже."), "{text}");
    assert!(text.contains("Введённый пароль слишком широко распространён."));
    assert!(text.contains("Введённый пароль состоит только из цифр."));
    let similar = format!("{}x", user.username);
    let page = browser
        .post("/admin/password_change/", &[("old_password", PASSWORD), ("new_password1", &similar), ("new_password2", &similar)])
        .await;
    assert!(page.text().contains("Введённый пароль слишком похож на Имя пользователя."), "{}", page.text());
    let page = browser
        .post(
            "/admin/password_change/",
            &[("old_password", PASSWORD), ("new_password1", "Ahmad-pass-2027"), ("new_password2", "Ahmad-pass-2027")],
        )
        .await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/password_change/done/")));
    let done = browser.get("/admin/password_change/done/").await;
    assert_eq!(done.status, 200);
    assert!(done.text().contains("Ваш пароль был изменен."));
    // Сессия того, кто сменил пароль, продолжается.
    assert_eq!(browser.get("/admin/").await.status, 200);
    let hash: String = users_user::table.find(user.id).select(users_user::password).first(&mut conn()).unwrap();
    assert!(ombor::auth::password::verify("Ahmad-pass-2027", &hash));
}

/// Окно выбора места в форме пользователя: роль «Склад» показывает только склады этой компании,
/// а неверный фильтр не превращает окно в обычный список, где щелчок открывает изменение.
#[tokio::test]
async fn location_lookup_window_filters_by_kind_and_company() {
    let w = make_world();
    let other = make_world();
    staff(&mut conn(), &format!("{}_root", w.prefix), true, &[]);
    let browser = Browser::login(&format!("{}_root", w.prefix)).await;
    let company = w.company.id;
    for key in ["company__id__exact", "company_id__exact"] {
        let page =
            browser.get(&format!("/admin/companies/location/?_to_field=id&_popup=1&kind__exact=warehouse&{key}={company}")).await;
        assert_eq!(page.status, 200, "{key}");
        let body = &page.body;
        for (place, shown) in [(&w.wh1, true), (&w.wh2, true), (&w.shop1, false), (&other.wh1, false)] {
            let mark = format!("data-lookup-value=\"{}\"", place.id);
            assert_eq!(body.contains(&mark), shown, "{key}: {} {}", place.name, place.id);
        }
    }
    let page = browser.get("/admin/companies/location/?_to_field=id&_popup=1&kind__exact=nope&name__unknown=1").await;
    assert_eq!(page.status, 302);
    assert_eq!(page.location.as_deref(), Some("/admin/companies/location/?e=1&_popup=1&_to_field=id"));
}

/// Номер компании с пробелами вокруг (вставили из буфера) не ломает окно выбора: int() в
/// Python их пропускает, и окно показывает места этой компании, а не все. Форма пользователя
/// сразу открывает окно с видом роли и компанией. Поиск в окне и в списке оставляет
/// сортировку, как search_form.html в Django.
#[tokio::test]
async fn lookup_window_keeps_filters_with_spaces_and_sort_after_search() {
    let w = make_world();
    let other = make_world();
    staff(&mut conn(), &format!("{}_root", w.prefix), true, &[]);
    let browser = Browser::login(&format!("{}_root", w.prefix)).await;
    let base = "/admin/companies/location/?_to_field=id&_popup=1";
    for company in [format!("%20{}", w.company.id), format!("{}%20", w.company.id)] {
        let page = browser.get(&format!("{base}&kind__exact=store&company__id__exact={company}")).await;
        assert_eq!(page.status, 200, "{company}: {:?}", page.location);
        for (place, shown) in [(&w.shop1, true), (&w.shop2, true), (&w.wh1, false), (&other.shop1, false)] {
            assert_eq!(page.has(&format!("data-lookup-value=\"{}\"", place.id)), shown, "{company}: {}", place.name);
        }
    }
    let page = browser.get(&format!("/admin/companies/location/?company__id__exact=%20{}", w.company.id)).await;
    assert!(page.text().contains("4 результата"), "{}", page.text());

    // Форма пользователя склада: окно сразу со складами его компании; компания с пробелами
    // после ошибки формы тоже даёт верный фильтр.
    let path = format!("/admin/users/user/{}/change/", w.wh1_user.id);
    let form = browser.get(&path).await;
    let lookup = format!("href=\"{base}&kind__exact=warehouse&company__id__exact={}\"", w.company.id);
    assert!(form.has(&lookup), "{}", form.body);
    let spaced = format!(" {} ", w.company.id);
    let page = browser.post(&path, &[("username", &w.wh1_user.username), ("company", &spaced), ("role", "store")]).await;
    assert_eq!(page.status, 200);
    assert!(page.has(&format!("href=\"{base}&kind__exact=store&company__id__exact={}\"", w.company.id)), "{}", page.body);

    // Поиск оставляет сортировку (o) вместе с режимом окна и фильтром.
    let sorted = format!("{base}&company__id__exact={}&o=-0", w.company.id);
    let page = browser.get(&sorted).await;
    for (name, value) in [
        ("_popup", "1".to_string()),
        ("_to_field", "id".into()),
        ("company__id__exact", w.company.id.to_string()),
        ("o", "-0".into()),
    ] {
        assert!(page.has(&format!("<input type=\"hidden\" name=\"{name}\" value=\"{value}\">")), "{name}: {}", page.body);
    }
    assert!(!page.has("<input type=\"hidden\" name=\"q\""));
    let q: String = form_urlencoded::byte_serialize("Склад".as_bytes()).collect();
    let page = browser.get(&format!("{sorted}&q={q}")).await;
    let at = |place: &ombor::models::Location| page.body.find(&format!("data-lookup-value=\"{}\"", place.id)).unwrap();
    assert!(at(&w.wh2) < at(&w.wh1), "по названию в обратном порядке");
    let list = browser.get("/admin/companies/location/?o=-1").await;
    assert!(list.has("<input type=\"hidden\" name=\"o\" value=\"-1\">"), "{}", list.body);
}

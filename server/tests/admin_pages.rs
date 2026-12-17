//! Админка: все страницы открываются у суперпользователя, оформление и общие части.

mod common;
#[path = "admin_support/mod.rs"]
mod support;

use common::*;
use support::*;

#[tokio::test]
async fn every_registered_model_opens_for_superuser() {
    let w = make_world();
    let root = format!("{}_root", w.prefix);
    staff(&mut conn(), &root, true, &[]);
    let browser = Browser::login(&root).await;
    let index = browser.get("/admin/").await;
    assert_eq!(index.status, 200, "{}", index.text());
    for key in ombor::admin::registry::NAV {
        let model = ombor::admin::registry::model(key).unwrap();
        let list = browser.get(&model.url()).await;
        assert_eq!(list.status, 200, "{key}: {}", list.text());
        let search = browser.get(&format!("{}?q=%D0%B0", model.url())).await;
        assert_eq!(search.status, 200, "{key} поиск: {}", search.text());
        if model.admin().can_add {
            let add = browser.get(&format!("{}add/", model.url())).await;
            assert_eq!(add.status, 200, "{key} add: {}", add.text());
        }
    }
    for path in [
        format!("/admin/companies/company/{}/change/", w.company.id),
        format!("/admin/companies/location/{}/change/", w.shop2.id),
        format!("/admin/companies/device/{}/change/", w.device.id),
        format!("/admin/users/user/{}/change/", w.shop1_user.id),
        format!("/admin/users/user/{}/password/", w.shop1_user.id),
        format!("/admin/catalog/product/{}/change/", w.tea.id),
        format!("/admin/companies/company/{}/history/", w.company.id),
        format!("/admin/companies/company/{}/delete/", w.company.id),
        "/admin/companies/".to_string(),
        "/admin/password_change/".to_string(),
    ] {
        let page = browser.get(&path).await;
        assert_eq!(page.status, 200, "{path}: {}", page.text());
    }
}

#[tokio::test]
async fn dashboard_cards_recent_actions_and_app_index() {
    let w = make_world();
    let root = format!("{}_dash", w.prefix);
    staff(&mut conn(), &root, true, &[]);
    let browser = Browser::login(&root).await;
    let index = browser.get("/admin/").await;
    let text = index.text();
    assert!(index.has("<title>Администрирование сайта | Администрирование сайта Ombor</title>"));
    for card in ["Компании", "Кассы и склады на связи", "Продажи сегодня"] {
        assert!(text.contains(card), "{card}");
    }
    assert!(text.contains("Последние действия Мои действия Недоступно"), "{text}");
    let name = format!("{} Ромашка", w.prefix);
    browser
        .post(
            &format!("/admin/companies/company/{}/change/", w.company.id),
            &[("name", &name), ("is_approved", "on"), ("is_active", "on")],
        )
        .await;
    let index = browser.get("/admin/").await;
    assert!(index.has(&format!("<a href=\"/admin/companies/company/{}/change/\">{name}</a>", w.company.id)), "{}", index.body);
    assert!(index.text().contains("Изменено:"));
    let app = browser.get("/admin/companies/").await;
    assert_eq!(app.status, 200);
    assert!(app.has("<title>Администрирование приложения «Компании, склады и магазины» | Администрирование сайта Ombor</title>"));
    assert!(app.has("/admin/companies/location/"));
    assert!(!app.has("/admin/catalog/product/\">"));
}

#[tokio::test]
async fn raw_id_lookup_popup_lists_without_actions() {
    let w = make_world();
    let root = format!("{}_popup", w.prefix);
    staff(&mut conn(), &root, true, &[]);
    let browser = Browser::login(&root).await;
    let q = form_urlencoded::byte_serialize(w.company.name.as_bytes()).collect::<String>();
    let page = browser.get(&format!("/admin/companies/company/?_to_field=id&_popup=1&q={q}")).await;
    assert_eq!(page.status, 200);
    assert!(page.has("<title>Выберите компания | Администрирование сайта Ombor</title>"));
    assert!(!page.has("name=\"_selected_action\""));
    assert!(!page.has("class=\"sidebar\""), "окно поиска без боковой панели");
    assert!(page.has(&format!("data-lookup-value=\"{}\"", w.company.id)));
    // Поле raw_id на форме ведёт в это окно.
    let form = browser.get(&format!("/admin/companies/location/{}/change/", w.shop1.id)).await;
    assert!(
        form.has("href=\"/admin/companies/company/?_to_field=id&amp;_popup=1\"")
            || form.has("href=\"/admin/companies/company/?_to_field=id&_popup=1\"")
    );
}

#[tokio::test]
async fn groups_use_dual_list_and_log_permissions() {
    let p = prefix();
    let root = format!("{p}_groups");
    staff(&mut conn(), &root, true, &[]);
    let browser = Browser::login(&root).await;
    let form = browser.get("/admin/auth/group/add/").await;
    assert!(form.has("data-dual"), "filter_horizontal");
    let ids: Vec<i32> = {
        use diesel::prelude::*;
        use ombor::schema::{auth_permission, django_content_type};
        auth_permission::table
            .inner_join(django_content_type::table)
            .filter(django_content_type::app_label.eq("companies"))
            .filter(auth_permission::codename.eq_any(["view_company", "change_company"]))
            .select(auth_permission::id)
            .order(auth_permission::id)
            .load(&mut conn())
            .unwrap()
    };
    let (a, b) = (ids[0].to_string(), ids[1].to_string());
    let name = format!("{p} поддержка");
    let page = browser.post("/admin/auth/group/add/", &[("name", &name), ("permissions", &a), ("permissions", &b)]).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let id: i32 = {
        use diesel::prelude::*;
        use ombor::schema::auth_group;
        auth_group::table.filter(auth_group::name.eq(&name)).select(auth_group::id).first(&mut conn()).unwrap()
    };
    let change = format!("/admin/auth/group/{id}/change/");
    let page = browser.post(&change, &[("name", &name), ("permissions", &a)]).await;
    assert_eq!(page.status, 302);
    assert_eq!(
        log_entries(&mut conn(), "auth", "group", &id.to_string()),
        [
            (1, name.clone(), "[{\"added\": {}}]".to_string()),
            (2, name.clone(), "[{\"changed\": {\"fields\": [\"Permissions\"]}}]".to_string())
        ]
    );
    let history = browser.get(&format!("/admin/auth/group/{id}/history/")).await;
    assert!(history.text().contains("Изменено Права доступа."), "{}", history.text());
    let page = browser.post("/admin/auth/group/add/", &[("name", &name)]).await;
    assert!(page.text().contains("Группа с таким Имя уже существует."), "{}", page.text());
    // У пользователя кнопки сохранения и над формой (save_on_top).
    let user = browser.get("/admin/users/user/").await;
    assert_eq!(user.status, 200);
    let me: i64 = {
        use diesel::prelude::*;
        use ombor::schema::users_user;
        users_user::table.filter(users_user::username.eq(&root)).select(users_user::id).first(&mut conn()).unwrap()
    };
    let form = browser.get(&format!("/admin/users/user/{me}/change/")).await;
    assert_eq!(form.body.matches("name=\"_save\"").count(), 2);
}

/// Подписи без verbose_name у Django, названия прав, сообщения журнала и запись журнала
/// показываются по-русски; в базе журнал остаётся как у Django.
#[tokio::test]
async fn labels_permissions_and_log_messages_are_russian() {
    use diesel::prelude::*;
    use ombor::schema::django_admin_log;
    let w = make_world();
    let root = format!("{}_labels", w.prefix);
    let me = staff(&mut conn(), &root, true, &[]);
    let browser = Browser::login(&root).await;
    for (path, russian, english) in [
        ("/admin/companies/company/".to_string(), "Создана", "Created at"),
        ("/admin/catalog/product/".to_string(), "Изменён", "Updated at"),
        ("/admin/companies/device/".to_string(), "Версия программы", "App version"),
        (format!("/admin/companies/device/{}/change/", w.device.id), "Номер компьютера:", "Uuid"),
        (format!("/admin/companies/device/{}/change/", w.device.id), "Версия программы:", "App version"),
        ("/admin/users/devicetoken/".to_string(), "Сессии касс", "Created at"),
    ] {
        let page = browser.get(&path).await;
        assert_eq!(page.status, 200, "{path}");
        let text = page.text();
        assert!(text.contains(russian) && !text.contains(english), "{path}: {text}");
    }
    // Тот же номер компьютера: понятная ошибка поля, а не «… с таким Uuid уже существует».
    let uuid = w.device.uuid.to_string();
    let shop = w.shop1.id.to_string();
    let page = browser
        .post("/admin/companies/device/add/", &[("uuid", &uuid), ("location", &shop), ("name", "Касса 2"), ("is_active", "on")])
        .await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Этот компьютер уже зарегистрирован."), "{}", page.text());

    // Права в выборе по-русски, без права удалённого приложения rosetta.
    let form = browser.get("/admin/auth/group/add/").await;
    let text = form.text();
    assert!(text.contains("Компании, склады и магазины | компания | Может изменять"), "{text}");
    assert!(text.contains("Продажи | чек | Может просматривать"), "{text}");
    assert!(!text.contains("Can ") && !text.contains("rosetta"), "{text}");

    // Журнал: английские подписи Django и старых записей показываются по-русски, и в истории,
    // и на странице записи (там раньше был JSON).
    let stored = "[{\"changed\": {\"fields\": [\"Superuser status\", \"Groups\", \"Location\"]}}]";
    let model = ombor::admin::registry::find("users", "user").unwrap();
    let object = w.wh1_user.id.to_string();
    ombor::admin::log::write(&mut conn(), me.id, model, &object, &w.wh1_user.username, 2, stored).unwrap();
    let russian = "Изменено Статус суперпользователя, Группы и Склад или магазин.";
    let history = browser.get(&format!("/admin/users/user/{object}/history/")).await;
    assert!(history.text().contains(russian), "{}", history.text());
    let id: i32 = django_admin_log::table
        .filter(django_admin_log::user_id.eq(me.id))
        .select(django_admin_log::id)
        .order(django_admin_log::id.desc())
        .first(&mut conn())
        .unwrap();
    let entry = browser.get(&format!("/admin/admin/logentry/{id}/change/")).await;
    assert_eq!(entry.status, 200);
    let text = entry.text();
    assert!(text.contains(&format!("Сообщение об изменении: {russian}")), "{text}");
    assert!(!text.contains("\"changed\""), "{text}");
}

#[tokio::test]
async fn devices_show_their_number_and_are_found_by_name_place_and_number() {
    let w = make_world();
    let root = format!("{}_root", w.prefix);
    staff(&mut conn(), &root, true, &[]);
    let browser = Browser::login(&root).await;
    let place = create_location(&mut conn(), &w.company, "warehouse", &format!("{} чилонзор", w.prefix));
    let moved = create_device(&mut conn(), &place, &format!("{} Касса у окна", w.prefix));
    let (number, other) = (w.device.uuid.to_string(), moved.uuid.to_string());
    let find = |q: String| {
        let browser = &browser;
        async move {
            let q: String = form_urlencoded::byte_serialize(q.as_bytes()).collect();
            browser.get(&format!("/admin/companies/device/?q={q}")).await.text()
        }
    };
    // Номер компьютера — колонка списка, как он виден на входе в кассу.
    let list = find(String::new()).await;
    assert!(list.contains("Номер компьютера") && list.contains(&number) && list.contains(&other), "{list}");
    // По началу номера, как его читают с экрана кассы.
    let found = find(number[..8].to_uppercase()).await;
    assert!(found.contains(&number) && !found.contains(&other), "{found}");
    // По месту и по названию.
    let found = find(format!("{} ЧИЛОНЗОР", w.prefix)).await;
    assert!(found.contains(&other) && !found.contains(&number), "{found}");
    let found = find(format!("{} касса у", w.prefix)).await;
    assert!(found.contains(&other) && !found.contains(&number), "{found}");
    // По компании — все её кассы и компьютеры складов.
    let found = find(w.company.name.clone()).await;
    assert!(found.contains(&other) && found.contains(&number), "{found}");
}

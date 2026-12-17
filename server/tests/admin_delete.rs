//! Админка: удаление как у Collector в Django — дерево каскада и краткая статистика, запрет
//! при PROTECT и при нехватке прав, удаление выбранных, завершение сессий кабинета и касс,
//! журнал только для чтения.

mod common;
#[path = "admin_support/mod.rs"]
mod support;

use std::time::Duration;

use common::*;
use diesel::prelude::*;
use ombor::schema::*;
use rust_decimal::Decimal;
use support::*;

async fn root() -> Browser {
    let p = prefix();
    staff(&mut conn(), &format!("{p}_root"), true, &[]);
    Browser::login(&format!("{p}_root")).await
}

/// Сессия кассы, сессия кабинета и почта начальника: всё это удаляется вместе с компанией.
fn sessions_and_email(w: &World) -> (i64, String) {
    let conn = &mut conn();
    let now = ombor::time::now();
    let token: i64 = diesel::insert_into(users_devicetoken::table)
        .values((
            users_devicetoken::token_hash.eq(ombor::auth::hash_token(&ombor::auth::new_token())),
            users_devicetoken::created_at.eq(now),
            users_devicetoken::device_id.eq(w.device.id),
            users_devicetoken::user_id.eq(w.shop1_user.id),
        ))
        .returning(users_devicetoken::id)
        .get_result(conn)
        .unwrap();
    let key = ombor::auth::random_key(32);
    diesel::insert_into(django_session::table)
        .values((
            django_session::session_key.eq(&key),
            django_session::session_data.eq("{}"),
            django_session::expire_date.eq(now + chrono::TimeDelta::days(1)),
        ))
        .execute(conn)
        .unwrap();
    ombor::web::track(conn, &key, w.boss.id, None, "", now).unwrap();
    diesel::insert_into(users_useremail::table)
        .values((
            users_useremail::uid.eq(uuid::Uuid::new_v4()),
            users_useremail::created_at.eq(now),
            users_useremail::updated_at.eq(now),
            users_useremail::email.eq(format!("{}@example.com", w.prefix)),
            users_useremail::is_verified.eq(false),
            users_useremail::user_id.eq(w.boss.id),
        ))
        .execute(conn)
        .unwrap();
    (token, key)
}

/// Приход на склад 1 со строками: склад и товары защищены (PROTECT).
fn receipt(w: &World) -> i64 {
    let conn = &mut conn();
    let id: i64 = diesel::insert_into(stock_receipt::table)
        .values((
            stock_receipt::number.eq(1),
            stock_receipt::comment.eq(""),
            stock_receipt::created_at.eq(ombor::time::now()),
            stock_receipt::company_id.eq(w.company.id),
            stock_receipt::created_by_id.eq(Some(w.wh1_user.id)),
            stock_receipt::warehouse_id.eq(w.wh1.id),
        ))
        .returning(stock_receipt::id)
        .get_result(conn)
        .unwrap();
    for product in [&w.tea, &w.sugar] {
        diesel::insert_into(stock_receiptitem::table)
            .values((
                stock_receiptitem::qty.eq(Decimal::new(1000, 3)),
                stock_receiptitem::cost.eq(Decimal::new(100, 2)),
                stock_receiptitem::product_id.eq(product.id),
                stock_receiptitem::receipt_id.eq(id),
            ))
            .execute(conn)
            .unwrap();
    }
    id
}

/// Фразы идут в тексте именно в таком порядке.
fn in_order(text: &str, parts: &[String]) {
    let mut at = 0;
    for part in parts {
        match text[at..].find(part.as_str()) {
            Some(found) => at += found + part.len(),
            None => panic!("нет «{part}» после позиции {at} в {text}"),
        }
    }
}

#[tokio::test]
async fn company_delete_lists_cascade_like_nested_objects() {
    let w = make_world();
    let (token, key) = sessions_and_email(&w);
    let browser = root().await;
    let path = format!("/admin/companies/company/{}/delete/", w.company.id);
    let page = browser.get(&path).await;
    assert_eq!(page.status, 200);
    assert!(page.has("<title>Удалить | Администрирование сайта Ombor</title>"));
    let text = page.text();
    let links: Vec<i64> = companies_location_warehouses::table
        .filter(companies_location_warehouses::from_location_id.eq_any([w.shop1.id, w.shop2.id]))
        .select(companies_location_warehouses::id)
        .order(companies_location_warehouses::id)
        .load(&mut conn())
        .unwrap();
    let session: i64 = users_websession::table
        .filter(users_websession::session_id.eq(&key))
        .select(users_websession::id)
        .first(&mut conn())
        .unwrap();
    let created: ombor::time::Moment =
        users_websession::table.find(session).select(users_websession::created_at).first(&mut conn()).unwrap();
    in_order(
        &text,
        &[
            format!(
                "Вы уверены, что хотите удалить компания \"{}\"? Все следующие связанные объекты также будут удалены:",
                w.company.name
            ),
            "Краткая статистика".into(),
            "Компании: 1".into(),
            "Склады и магазины: 4".into(),
            "Связи магазинов со складами: 3".into(),
            "Кассы и компьютеры складов: 1".into(),
            "Сессии касс: 1".into(),
            "Пользователи: 5".into(),
            "Email пользователей: 1".into(),
            "Сессии кабинета: 1".into(),
            "Товары: 2".into(),
            "Штрихкоды: 1".into(),
            "Объекты".into(),
            format!("Компания: {}", w.company.name),
            "Склад или магазин: Магазин 1".into(),
            "Связь магазина со складом: Магазин 1 → Склад 1".into(),
            "Касса или компьютер склада: Касса 1".into(),
            format!("Сессия кассы: Касса 1, {}", w.shop1_user.username),
            format!("Пользователь: {}", w.shop1_user.username),
            "Склад или магазин: Магазин 2".into(),
            "Связь магазина со складом: Магазин 2 → Склад 1".into(),
            "Связь магазина со складом: Магазин 2 → Склад 2".into(),
            format!("Пользователь: {}", w.shop2_user.username),
            "Склад или магазин: Склад 1".into(),
            format!("Пользователь: {}", w.wh1_user.username),
            "Склад или магазин: Склад 2".into(),
            format!("Пользователь: {}", w.wh2_user.username),
            format!("Пользователь: {}", w.boss.username),
            format!("Email пользователя: {}@example.com (не подтверждён)", w.prefix),
            format!("Сессия кабинета: {}, {}", w.boss.username, created.format("%d.%m.%Y %H:%M")),
            "Товар: Сахар".into(),
            "Товар: Чай".into(),
            "Штрихкод: 4780000000017".into(),
            "Да, я уверен".into(),
            "Нет, отменить и вернуться к выбору".into(),
        ],
    );
    // Ссылки только на модели админки; связь многие-ко-многим без ссылки, а вместо
    // «Location_warehouses object (N)» Django в ней видно, какой магазин с каким складом.
    assert_eq!(links.len(), 3);
    assert!(page.has(&format!("<a href=\"/admin/companies/location/{}/change/\">Магазин 1</a>", w.shop1.id)));
    assert!(page.has("Связь магазина со складом: Магазин 1 → Склад 1</li>"), "{}", page.body);

    events_ready().await;
    let hub = server().state.hub.clone();
    let mut kassa = hub.join(vec![format!("token.{token}")]);
    let page = browser.post(&path, &[("post", "yes")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/companies/company/")));
    let got = tokio::time::timeout(Duration::from_secs(3), kassa.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("denied"));
    let conn = &mut conn();
    assert_eq!(count_where(conn, "companies_location", "company_id", w.company.id), 0);
    assert_eq!(count_where(conn, "users_user", "company_id", w.company.id), 0);
    assert_eq!(count_where(conn, "catalog_product", "company_id", w.company.id), 0);
    assert_eq!(count_where(conn, "catalog_barcode", "company_id", w.company.id), 0);
    assert_eq!(count_where(conn, "users_devicetoken", "id", token), 0);
    assert_eq!(count_where(conn, "users_websession", "id", session), 0);
    let left: i64 = django_session::table.filter(django_session::session_key.eq(&key)).count().get_result(conn).unwrap();
    assert_eq!(left, 0, "сессия браузера завершена");
    assert_eq!(
        log_entries(conn, "companies", "company", &w.company.id.to_string()),
        [(3, w.company.name.clone(), String::new())]
    );
}

#[tokio::test]
async fn protected_objects_block_deletion() {
    let w = make_world();
    let receipt = receipt(&w);
    let browser = root().await;
    let path = format!("/admin/companies/company/{}/delete/", w.company.id);
    let page = browser.get(&path).await;
    assert_eq!(page.status, 200);
    assert!(page.has("<title>Не удается удалить компания | Администрирование сайта Ombor</title>"));
    let text = page.text();
    assert!(
        text.contains(&format!(
            "Удаление компания '{}' потребует удаления следующих связанных защищенных объектов:",
            w.company.name
        )),
        "{text}"
    );
    assert!(text.contains("Приход: Приход №1"));
    assert!(text.contains("Строка прихода: Сахар"));
    assert!(text.contains("Строка прихода: Чай"));
    assert!(!text.contains("Да, я уверен"));
    let page = browser.post(&path, &[("post", "yes")]).await;
    assert_eq!(page.status, 200);
    assert_eq!(count_where(&mut conn(), "companies_company", "id", w.company.id), 1);
    // Склад с приходом тоже не удалить, а магазин без документов — можно.
    let page = browser.get(&format!("/admin/companies/location/{}/delete/", w.wh1.id)).await;
    assert!(page.text().contains("Приход: Приход №1"));
    let page = browser.post(&format!("/admin/companies/location/{}/delete/", w.shop1.id), &[("post", "yes")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(count_where(&mut conn(), "stock_receipt", "id", receipt), 1);
}

#[tokio::test]
async fn missing_delete_permission_on_related_types_blocks() {
    let w = make_world();
    let user =
        staff(&mut conn(), &format!("{}_deleter", w.prefix), false, &["companies.view_company", "companies.delete_company"]);
    let browser = Browser::login(&user.username).await;
    let path = format!("/admin/companies/company/{}/delete/", w.company.id);
    let page = browser.get(&path).await;
    assert_eq!(page.status, 200);
    let text = page.text();
    assert!(page.has("<title>Не удается удалить компания | Администрирование сайта Ombor</title>"));
    assert!(text.contains(&format!(
        "Удаление компания '{}' приведет к удалению связанных объектов, но ваша учетная запись не имеет прав для удаления следующих типов объектов:",
        w.company.name
    )));
    for name in ["склад или магазин", "касса или компьютер склада", "Пользователь"]
    {
        assert!(text.contains(name), "{name}: {text}");
    }
    // Модели, которых не было в админке Django (товары, штрихкоды), прав не требуют.
    assert!(!text.contains("товар "));
    assert_eq!(browser.post(&path, &[("post", "yes")]).await.status, 403);
    assert_eq!(count_where(&mut conn(), "companies_company", "id", w.company.id), 1);
}

/// Заявки с сайта: «Одобрить выбранные компании» ставит флаг только отмеченным, пишет журнал,
/// а главная админки напоминает о тех, кто ещё ждёт.
#[tokio::test]
async fn approve_selected_action() {
    let browser = root().await;
    let p = prefix();
    let a = create_company(&mut conn(), &format!("{p} первая"));
    let b = create_company(&mut conn(), &format!("{p} вторая"));
    diesel::update(companies_company::table.filter(companies_company::id.eq_any([a.id, b.id])))
        .set(companies_company::is_approved.eq(false))
        .execute(&mut conn())
        .unwrap();
    let index = browser.get("/admin/").await;
    assert!(index.has("Новые компании ждут одобрения:"), "{}", index.text());
    assert!(index.has("/admin/companies/company/?is_approved__exact=0"));
    let q = form_urlencoded::byte_serialize(p.as_bytes()).collect::<String>();
    let list = format!("/admin/companies/company/?q={q}");
    let page = browser.get(&list).await;
    assert!(page.has("<option value=\"approve_selected\">Одобрить выбранные компании</option>"));
    let sa = a.id.to_string();
    let page = browser.post(&list, &[("action", "approve_selected"), ("index", "0"), ("_selected_action", &sa)]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(list.as_str())));
    assert_eq!(browser.messages().await, ["Одобрено компаний: 1. Их пользователи уже могут войти."]);
    let approved =
        |id: i64| companies_company::table.find(id).select(companies_company::is_approved).first::<bool>(&mut conn()).unwrap();
    assert!(approved(a.id) && !approved(b.id));
    let logged: Vec<String> = django_admin_log::table
        .filter(django_admin_log::object_id.eq(&sa))
        .select(django_admin_log::change_message)
        .load(&mut conn())
        .unwrap();
    assert_eq!(logged, [r#"[{"changed": {"fields": ["\u041e\u0434\u043e\u0431\u0440\u0435\u043d\u0430"]}}]"#]);
    // Уже одобренную второй раз не трогает.
    browser.post(&list, &[("action", "approve_selected"), ("index", "0"), ("_selected_action", &sa)]).await;
    assert_eq!(browser.messages().await, ["Ничего не изменилось: у выбранных уже стоит «одобрена»."]);
}

#[tokio::test]
async fn delete_selected_action() {
    let browser = root().await;
    let p = prefix();
    let a = create_company(&mut conn(), &format!("{p} первая"));
    let b = create_company(&mut conn(), &format!("{p} вторая"));
    let q = form_urlencoded::byte_serialize(p.as_bytes()).collect::<String>();
    let list = format!("/admin/companies/company/?q={q}");
    let page = browser.post(&list, &[("action", "delete_selected"), ("index", "0")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(list.as_str())));
    assert_eq!(
        browser.messages().await,
        ["Чтобы произвести действия над объектами, необходимо их выбрать. Объекты не были изменены."]
    );
    let (sa, sb) = (a.id.to_string(), b.id.to_string());
    let page = browser.post(&list, &[("action", ""), ("index", "0"), ("_selected_action", &sa)]).await;
    assert_eq!(page.status, 302);
    assert_eq!(browser.messages().await, ["Действие не выбрано."]);
    let page = browser
        .post(&list, &[("action", "delete_selected"), ("index", "0"), ("_selected_action", &sa), ("_selected_action", &sb)])
        .await;
    assert_eq!(page.status, 200);
    assert!(page.has("<title>Удалить несколько объектов | Администрирование сайта Ombor</title>"));
    let text = page.text();
    in_order(
        &text,
        &[
            "Вы уверены, что хотите удалить компании? Все следующие объекты и связанные с ними элементы будут удалены:".into(),
            "Краткая статистика".into(),
            "Компании: 2".into(),
            "Объекты".into(),
        ],
    );
    assert!(text.contains(&format!("Компания: {p} первая")) && text.contains(&format!("Компания: {p} вторая")));
    let page = browser
        .post(&list, &[("action", "delete_selected"), ("post", "yes"), ("_selected_action", &sa), ("_selected_action", &sb)])
        .await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(list.as_str())));
    assert_eq!(browser.messages().await, ["Успешно удалены 2 компании."]);
    assert_eq!(count_where(&mut conn(), "companies_company", "id", a.id), 0);
    assert_eq!(log_entries(&mut conn(), "companies", "company", &sa), [(3, a.name.clone(), String::new())]);
    // Одна выбранная: единственное число.
    let c = create_company(&mut conn(), &format!("{p} третья"));
    let sc = c.id.to_string();
    let page = browser.post(&list, &[("action", "delete_selected"), ("index", "0"), ("_selected_action", &sc)]).await;
    assert!(page.text().contains("Вы уверены, что хотите удалить компания?"));
    browser.post(&list, &[("action", "delete_selected"), ("post", "yes"), ("_selected_action", &sc)]).await;
    assert_eq!(browser.messages().await, ["Успешно удалены 1 компания."]);
}

#[tokio::test]
async fn deleting_web_session_ends_the_browser_session() {
    let p = prefix();
    let user = staff(&mut conn(), &format!("{p}_victim"), false, &[]);
    let victim = Browser::login(&user.username).await;
    assert_eq!(victim.get("/admin/").await.status, 200);
    let session: i64 = users_websession::table
        .filter(users_websession::user_id.eq(user.id))
        .select(users_websession::id)
        .first(&mut conn())
        .unwrap();
    let browser = root().await;
    let page = browser.get("/admin/users/websession/").await;
    assert!(page.has(&format!("/admin/users/websession/{session}/change/")));
    let view = browser.get(&format!("/admin/users/websession/{session}/change/")).await;
    assert_eq!(view.status, 200);
    // Все поля только для чтения (readonly_fields), кнопки сохранения как в Django остаются.
    assert!(!view.has("name=\"user\""), "{}", view.body);
    assert!(view.text().contains(&user.username));
    assert_eq!(browser.get("/admin/users/websession/add/").await.status, 403);
    let page = browser.post(&format!("/admin/users/websession/{session}/delete/"), &[("post", "yes")]).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let after = victim.get("/admin/").await;
    assert_eq!(after.status, 302, "сессия завершена");
    assert_eq!(count_where(&mut conn(), "users_websession", "user_id", user.id), 0);
}

#[tokio::test]
async fn deleting_device_tokens_sends_denied() {
    let w = make_world();
    let (token, _) = sessions_and_email(&w);
    events_ready().await;
    let hub = server().state.hub.clone();
    let mut kassa = hub.join(vec![format!("token.{token}")]);
    let browser = root().await;
    assert_eq!(browser.get("/admin/users/devicetoken/add/").await.status, 403);
    let page = browser.get(&format!("/admin/users/devicetoken/{token}/delete/")).await;
    assert!(page.text().contains(&format!("Сессия кассы: Касса 1, {}", w.shop1_user.username)), "{}", page.text());
    let token_id = token.to_string();
    let page = browser
        .post("/admin/users/devicetoken/", &[("action", "delete_selected"), ("post", "yes"), ("_selected_action", &token_id)])
        .await;
    assert_eq!(page.status, 302);
    let got = tokio::time::timeout(Duration::from_secs(3), kassa.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("denied"));
    assert_eq!(count_where(&mut conn(), "users_devicetoken", "id", token), 0);
}

#[tokio::test]
async fn log_entries_are_read_only() {
    let w = make_world();
    let browser = root().await;
    browser
        .post(
            &format!("/admin/companies/company/{}/change/", w.company.id),
            &[("name", &format!("{} !", w.company.name)), ("is_approved", "on"), ("is_active", "on")],
        )
        .await;
    let id: i32 = django_admin_log::table
        .filter(django_admin_log::object_id.eq(w.company.id.to_string()))
        .select(django_admin_log::id)
        .order(django_admin_log::id.desc())
        .first(&mut conn())
        .unwrap();
    let list = browser.get("/admin/admin/logentry/").await;
    assert_eq!(list.status, 200);
    assert!(
        list.has("<title>Выберите запись в журнале для просмотра | Администрирование сайта Ombor</title>"),
        "{}",
        list.text()
    );
    assert!(!list.has("/admin/admin/logentry/add/"));
    assert!(!list.has("name=\"_selected_action\""));
    assert!(list.text().contains(&format!("Изменено “{} !“ - Изменено Название.", w.company.name)));
    let view = browser.get(&format!("/admin/admin/logentry/{id}/change/")).await;
    assert_eq!(view.status, 200);
    assert!(view.has("<title>Просмотреть запись в журнале | Администрирование сайта Ombor</title>"));
    assert_eq!(browser.post(&format!("/admin/admin/logentry/{id}/change/"), &[("change_message", "x")]).await.status, 403);
    assert_eq!(browser.get(&format!("/admin/admin/logentry/{id}/delete/")).await.status, 403);
    assert_eq!(browser.get("/admin/admin/logentry/add/").await.status, 403);
    // Фильтры журнала: пользователь, тип действия, тип содержимого.
    let ct = content_type(&mut conn(), "companies", "company");
    let filtered = browser.get(&format!("/admin/admin/logentry/?action_flag__exact=2&content_type__id__exact={ct}")).await;
    assert_eq!(filtered.status, 200);
    assert!(filtered.text().contains("Изменить"), "{}", filtered.text());
    let user: i64 = django_admin_log::table.find(id).select(django_admin_log::user_id).first(&mut conn()).unwrap();
    let by_user = browser.get(&format!("/admin/admin/logentry/?logentry_user={user}")).await;
    // У журнала нет поиска, поэтому счётчик только у страниц: «1 запись в журнале».
    assert!(by_user.text().contains("1 запись в журнале"), "{}", by_user.text());
    let bad = browser.get("/admin/admin/logentry/?logentry_user=abc").await;
    assert_eq!(bad.status, 302);
}

/// Связи пользователя с группой и правами в подтверждении удаления: по-русски и с тем, что
/// связано, а не «Связь user-group: User_groups object (1)» как у Django.
#[tokio::test]
async fn user_and_group_links_are_named_in_delete_tree() {
    let w = make_world();
    let browser = root().await;
    let conn = &mut conn();
    let group = format!("{} кассиры", w.prefix);
    let group_id: i32 = diesel::insert_into(auth_group::table)
        .values(auth_group::name.eq(&group))
        .returning(auth_group::id)
        .get_result(conn)
        .unwrap();
    let view_company: i32 = auth_permission::table
        .inner_join(django_content_type::table)
        .filter(django_content_type::app_label.eq("companies"))
        .filter(auth_permission::codename.eq("view_company"))
        .select(auth_permission::id)
        .first(conn)
        .unwrap();
    diesel::insert_into(auth_group_permissions::table)
        .values((auth_group_permissions::group_id.eq(group_id), auth_group_permissions::permission_id.eq(view_company)))
        .execute(conn)
        .unwrap();
    diesel::insert_into(users_user_groups::table)
        .values((users_user_groups::user_id.eq(w.shop1_user.id), users_user_groups::group_id.eq(group_id)))
        .execute(conn)
        .unwrap();
    grant(conn, w.shop1_user.id, "catalog.change_product");
    let user = &w.shop1_user.username;
    let page = browser.get(&format!("/admin/users/user/{}/delete/", w.shop1_user.id)).await;
    assert_eq!(page.status, 200);
    let text = page.text();
    in_order(
        &text,
        &[
            "Связи пользователей с группами: 1".into(),
            "Права пользователей: 1".into(),
            format!("Связь пользователя с группой: {user} → {group}"),
            format!("Право пользователя: {user} → Каталог | товар | Может изменять"),
        ],
    );
    assert!(!text.contains("object ("), "{text}");
    let page = browser.get(&format!("/admin/auth/group/{group_id}/delete/")).await;
    let text = page.text();
    in_order(
        &text,
        &[
            "Права групп: 1".into(),
            "Связи пользователей с группами: 1".into(),
            format!("Право группы: {group} → Компании, склады и магазины | компания | Может просматривать"),
            format!("Связь пользователя с группой: {user} → {group}"),
        ],
    );
}

/// Пользователь, который решил расхождение или подтвердил оприходование как менеджер, удаляется:
/// документы остаются, ссылка на него пустеет (как у «создал»).
#[tokio::test]
async fn deleting_settler_and_manager_keeps_documents() {
    use ombor::domain::stock;
    use serde_json::json;
    let w = make_world();
    let conn = &mut conn();
    stock::create_receipt(
        conn,
        &w.wh1_user,
        &w.wh1,
        &json!([{"product": w.tea.id, "qty": "10", "cost": "9000"}]),
        None,
        "",
        None,
    )
    .unwrap();
    let transfer =
        stock::create_shipment(conn, &w.wh1_user, &w.wh1, &w.shop1, &json!([{"product": w.tea.id, "qty": "5"}]), "").unwrap();
    let quantities: stock::Quantities = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(transfer.id))
        .select(stock_transferitem::id)
        .load::<i64>(conn)
        .unwrap()
        .into_iter()
        .map(|id| (id.to_string(), json!("3")))
        .collect();
    let item: i64 = quantities.keys().next().unwrap().parse().unwrap();
    stock::receive_transfer_checked(conn, &w.shop1_user, transfer.id, Some(&quantities), None, "").unwrap();
    let settler = create_user(conn, &format!("{}_settler", w.prefix), &w.company, "warehouse", Some(&w.wh1));
    stock::settle_transfer_item(conn, &settler, transfer.id, item, "lost").unwrap();
    let manager = create_user(conn, &format!("{}_manager", w.prefix), &w.company, "store", Some(&w.shop1));
    diesel::update(users_user::table.find(manager.id)).set(users_user::is_manager.eq(true)).execute(conn).unwrap();
    let manager: ombor::models::User =
        users_user::table.find(manager.id).select(ombor::models::User::as_select()).first(conn).unwrap();
    let adjustment = stock::create_adjustment_with(
        conn,
        &w.shop1_user,
        &w.shop1,
        "add",
        &json!([{"product": w.tea.id, "qty": "1"}]),
        "Нашёлся при пересчёте",
        None,
        Some(&manager),
    )
    .unwrap();
    let browser = root().await;
    for user in [&settler, &manager] {
        let page = browser.post(&format!("/admin/users/user/{}/delete/", user.id), &[("post", "yes")]).await;
        assert_eq!(page.status, 302, "{}", page.text());
        assert_eq!(count_where(conn, "users_user", "id", user.id), 0);
    }
    let (settled, settled_by): (String, Option<i64>) = stock_transferitem::table
        .find(item)
        .select((stock_transferitem::settled, stock_transferitem::settled_by_id))
        .first(conn)
        .unwrap();
    assert_eq!((settled.as_str(), settled_by), ("lost", None));
    let approved: Option<i64> =
        stock_adjustment::table.find(adjustment.id).select(stock_adjustment::approved_by_id).first(conn).unwrap();
    assert_eq!(approved, None);
}

//! Кабинет: то, чего не проверяли тесты Django, но что легко сломать при переносе —
//! CSRF, защита от перебора, адреса возврата, тексты ошибок, JSON поиска, CSV, листание,
//! события кассам, APPEND_SLASH и страница 404.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use std::time::Duration;

use common::*;
use diesel::prelude::*;
use ombor::schema::*;
use support::*;

#[tokio::test]
async fn csrf_is_checked_on_every_post() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let page = boss.post_raw("/places/new/store/", &[("name", "Без токена")]).await;
    assert_eq!(page.status, 403);
    assert!(page.contains("Проверка CSRF не пройдена"), "{}", page.text);
    let page = boss.post_raw("/places/new/store/", &[("csrfmiddlewaretoken", "x".repeat(32).as_str()), ("name", "Чужой")]).await;
    assert_eq!(page.status, 403);
    // Анонимный POST без токена: тоже 403, а не страница входа (middleware раньше view).
    assert_eq!(Browser::new().post_raw("/stock/", &[]).await.status, 403);
    assert_eq!(Browser::new().post_raw("/login/", &[("username", "x"), ("password", "y")]).await.status, 403);
    // Токен в заголовке X-CSRFToken тоже принимается.
    let page = boss
        .http
        .post(url("/places/new/store/"))
        .header("X-CSRFToken", boss.csrf.as_str())
        .form(&[("name", "Через заголовок")])
        .send()
        .await
        .unwrap();
    assert_eq!(page.status().as_u16(), 302);
    let created: i64 = companies_location::table
        .filter(companies_location::company_id.eq(w.company.id))
        .filter(companies_location::name.eq_any(["Без токена", "Чужой", "Через заголовок"]))
        .count()
        .get_result(&mut conn())
        .unwrap();
    assert_eq!(created, 1);
}

#[tokio::test]
async fn login_errors_and_rate_limit() {
    let w = make_world();
    let browser = Browser::with_agent(CHROME, "10.9.8.7");
    let page = browser.post("/login/", &[("username", &w.boss.username), ("password", "wrong")]).await;
    assert_eq!(page.status, 200);
    assert!(
        page.contains("Пожалуйста, введите правильные Имя пользователя и пароль. Оба поля могут быть чувствительны к регистру.")
    );
    assert!(page.contains(&format!("name=\"username\" value=\"{}\"", w.boss.username)));
    let page = browser.post("/login/", &[("username", ""), ("password", "")]).await;
    assert_eq!(page.text.matches("<span class=\"error\">Обязательное поле.</span>").count(), 2);
    assert!(page.contains("aria-invalid=\"true\" aria-describedby=\"id_username_error\""));
    // Девять неудач подряд ещё не блокируют, десятая блокирует и верный пароль.
    for _ in 0..9 {
        browser.post("/login/", &[("username", &w.shop2_user.username), ("password", "bad")]).await;
    }
    let spaced = format!(" {} ", w.shop2_user.username.to_uppercase());
    let page = browser.post("/login/", &[("username", &spaced), ("password", "bad")]).await;
    assert!(!page.contains("Слишком много попыток входа"));
    let page = browser.post("/login/", &[("username", &w.shop2_user.username), ("password", PASSWORD)]).await;
    assert_eq!(page.status, 200);
    assert!(page.contains("Слишком много попыток входа. Подождите 15 минут."));
    // Другой адрес не заблокирован.
    let other = Browser::with_agent(CHROME, "10.9.8.6");
    assert_eq!(other.post("/login/", &[("username", &w.shop2_user.username), ("password", PASSWORD)]).await.status, 302);
}

#[tokio::test]
async fn suspended_company_and_inactive_user_cannot_enter() {
    let w = make_world();
    diesel::update(companies_company::table.find(w.company.id))
        .set(companies_company::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
    let browser = Browser::with_agent(CHROME, "10.9.8.5");
    let page = browser.post("/login/", &[("username", &w.boss.username), ("password", PASSWORD)]).await;
    assert!(page.contains("Доступ компании приостановлен."), "{}", page.text);
    let other = make_world();
    diesel::update(users_user::table.find(other.wh1_user.id)).set(users_user::is_active.eq(false)).execute(&mut conn()).unwrap();
    let page = browser.post("/login/", &[("username", &other.wh1_user.username), ("password", PASSWORD)]).await;
    assert!(page.contains("Пожалуйста, введите правильные Имя пользователя и пароль."));
}

#[tokio::test]
async fn login_redirects_only_to_this_site() {
    let w = make_world();
    for (next, to) in [
        ("/stock/", "/stock/"),
        ("https://evil.com/", "/"),
        ("//evil.com", "/"),
        ("/stock/?a=1&b=2", "/stock/?a=1&b=2"),
        ("", "/"),
        ("javascript:alert(1)", "/"),
    ] {
        let browser = Browser::with_agent(CHROME, "10.9.7.1");
        let page = browser.post("/login/", &[("username", &w.boss.username), ("password", PASSWORD), ("next", next)]).await;
        assert_eq!(page.location.as_deref(), Some(to), "{next}");
        // Вошедший пользователь на странице входа сразу уходит туда же.
        let again = browser.get(&format!("/login/?next={}", ombor::cabinet::pyfmt::quote_plus(next))).await;
        assert_eq!(again.status, 302);
    }
    let anon = Browser::new();
    assert_eq!(value_of(&anon.get("/login/?next=/goods/%3Fq%3D1").await, "next").as_deref(), Some("/goods/?q=1"));
    assert_eq!(value_of(&anon.get("/login/?next=https://evil.com/").await, "next").as_deref(), Some(""));
    let login = anon.get("/login/").await;
    assert!(login.headers.get("cache-control").and_then(|v| v.to_str().ok()).unwrap_or_default().contains("no-store"));
}

#[tokio::test]
async fn logout_is_post_only() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let page = boss.get("/logout/").await;
    assert_eq!(page.status, 405);
    assert_eq!(page.headers.get("allow").and_then(|v| v.to_str().ok()), Some("POST, OPTIONS"));
    assert!(boss.logged_in().await);
    let page = boss.post("/logout/", &[]).await;
    assert_eq!(page.location.as_deref(), Some("/login/"));
    assert!(!boss.logged_in().await);
}

#[tokio::test]
async fn user_without_company_goes_to_admin() {
    let conn = &mut conn();
    let username = format!("{}_root", prefix());
    let id = ombor::cli::insert_user(conn, &username, PASSWORD, true).unwrap();
    let user = users_user::table.find(id).select(ombor::models::User::as_select()).first(conn).unwrap();
    let page = Browser::force_login(&user).get("/stock/").await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/")));
}

#[tokio::test]
async fn slash_redirect_and_not_found_page() {
    let browser = Browser::new();
    let page = browser.get("/stock").await;
    assert_eq!((page.status, page.location.as_deref()), (301, Some("/stock/")));
    let page = browser.get("/products/12?q=1").await;
    assert_eq!((page.status, page.location.as_deref()), (301, Some("/products/12/?q=1")));
    for path in ["/nope/", "/products/abc/", "/places/new/shop/", "/sessions/x/1/end/", "/adjustments/new/other/"] {
        let page = browser.get(path).await;
        assert_eq!(page.status, 404, "{path}");
        assert!(page.contains("<title>Не найдено | Ombor</title>"), "{path}");
        assert!(page.contains("Документ удалён или принадлежит другой компании."));
    }
}

#[tokio::test]
async fn lookup_answers_like_django() {
    let d = docs();
    let w = &d.w;
    let boss = Browser::force_login(&w.boss);
    // Остаток места, где строки нет, Python печатал как «0.000000».
    let page = boss.get(&format!("/lookup/?q=4780000000017&place={}", w.shop2.id)).await;
    assert_eq!(page.content_type, "application/json");
    assert_eq!(
        page.text,
        format!(
            "{{\"products\": [{{\"id\": {}, \"name\": \"\\u0427\\u0430\\u0439\", \"sku\": \"\", \"unit\": \"\\u0448\\u0442\", \"whole\": true, \"cost\": \"10000\", \"stock\": \"0.000000\"}}]}}",
            w.tea.id
        )
    );
    let data = json_of(&boss.get(&format!("/lookup/?ids={},{}&place={}", w.sugar.id, w.tea.id, w.wh1.id)).await);
    let names: Vec<&str> = data["products"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Сахар", "Чай"]);
    assert_eq!(data["products"][0]["stock"], "40.000");
    assert_eq!(data["products"][0]["cost"], "9000");
    assert_eq!(data["products"][0]["whole"], false);
    // Без места остатка нет вовсе.
    assert_eq!(json_of(&boss.get("/lookup/?q=сах").await)["products"][0]["stock"], serde_json::Value::Null);
    // Чужое место не видно магазину 1: остатка нет.
    let shop = Browser::force_login(&w.shop1_user);
    assert_eq!(
        json_of(&shop.get(&format!("/lookup/?ids={}&place={}", w.tea.id, w.wh2.id)).await)["products"][0]["stock"],
        serde_json::Value::Null
    );
}

#[tokio::test]
async fn csv_matches_django_bytes() {
    let d = docs();
    let page = Browser::force_login(&d.w.boss).get("/goods/?format=csv").await;
    assert_eq!(page.content_type, "text/csv; charset=utf-8");
    let today = ombor::domain::reports::today();
    let first = today - chrono::TimeDelta::days(29);
    assert_eq!(
        page.headers.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some(format!("attachment; filename=\"ombor-{first}-{today}.csv\"").as_str())
    );
    assert_eq!(
        page.text,
        "\u{feff}Товар;Артикул;Ед.;Пришло на склады за период;Отгружено в магазины за период;На складах сейчас;В пути сейчас;В магазинах сейчас;Продано сегодня;Продано за 7 дней;Продано за 30 дней;Продано за период\r\n\
         Сахар;;кг;50,5;0;40;0;0;0;0;0;0\r\n\
         Чай;;шт;100;7;93;7;-2;2;2;2;2\r\n"
    );
    let store = Browser::force_login(&d.w.shop1_user).get("/goods/?format=csv").await;
    assert!(store.text.starts_with("\u{feff}Товар;Артикул;Ед.;Отгружено в магазины за период;"));
}

#[tokio::test]
async fn pages_of_fifty() {
    let w = make_world();
    for n in 0..51 {
        create_product(&mut conn(), &w.company, &format!("Товар {n:02}"), "pcs", "1");
    }
    let boss = Browser::force_login(&w.boss);
    let first = boss.get("/products/?q=Товар").await;
    assert!(first.contains("<span>1 из 2</span>"));
    assert!(first.contains("href=\"?q=%D0%A2%D0%BE%D0%B2%D0%B0%D1%80&amp;page=2\">Дальше</a>"), "{}", first.text);
    let second = boss.get("/products/?q=Товар&page=2").await;
    assert!(second.contains("Товар 50") && !second.contains("Товар 49"));
    // Номер вне диапазона — последняя страница, не число — первая.
    assert!(boss.get("/products/?q=Товар&page=0").await.contains("<span>2 из 2</span>"));
    assert!(boss.get("/products/?q=Товар&page=99").await.contains("<span>2 из 2</span>"));
    assert!(boss.get("/products/?q=Товар&page=abc").await.contains("<span>1 из 2</span>"));
}

#[tokio::test]
async fn product_saves_send_catalog_events() {
    let w = make_world();
    let mut catalog = server().state.hub.join(vec![format!("company.{}", w.company.id)]);
    let boss = Browser::force_login(&w.boss);
    let page = boss
        .post(
            &format!("/products/{}/", w.tea.id),
            &[
                ("name", "Чай зелёный"),
                ("unit", "pcs"),
                ("sale_price", "16000"),
                ("cost_price", "0"),
                ("min_stock", "2"),
                ("vat_percent", "12"),
                ("barcode_list", "111"),
                ("is_active", "on"),
            ],
        )
        .await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/products/")));
    // Сохранение товара и удаление старого штрихкода сообщают об изменении каталога; одинаковые
    // NOTIFY одной транзакции Postgres доставляет один раз.
    let event = tokio::time::timeout(Duration::from_secs(3), catalog.events.recv()).await.unwrap();
    assert_eq!(event.as_deref(), Some("catalog"));
    let (name, vat, updated): (String, i16, ombor::time::Moment) = catalog_product::table
        .find(w.tea.id)
        .select((catalog_product::name, catalog_product::vat_percent, catalog_product::updated_at))
        .first(&mut conn())
        .unwrap();
    assert_eq!((name.as_str(), vat), ("Чай зелёный", 12));
    assert!(updated > w.tea.updated_at);
    assert!(boss.get("/products/").await.contains("Товар «Чай зелёный» сохранён."));
    // Новый товар и «Сохранить и добавить ещё».
    let page = boss
        .post(
            "/products/new/",
            &[
                ("name", "Кофе"),
                ("unit", "kg"),
                ("sale_price", "1"),
                ("cost_price", "0"),
                ("min_stock", "0"),
                ("vat_percent", "0"),
                ("more", "1"),
            ],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/products/new/"));
    // Артикул уникален в компании.
    diesel::update(catalog_product::table.find(w.sugar.id)).set(catalog_product::sku.eq("S-1")).execute(&mut conn()).unwrap();
    let page = boss
        .post(
            "/products/new/",
            &[
                ("name", "Копия"),
                ("sku", "S-1"),
                ("unit", "pcs"),
                ("sale_price", "1"),
                ("cost_price", "0"),
                ("min_stock", "0"),
                ("vat_percent", "0"),
            ],
        )
        .await;
    assert!(page.contains("<p class=\"note error\" role=\"alert\" style=\"margin:0\">Такой артикул уже есть.</p>"));
}

#[tokio::test]
async fn device_off_is_denied_at_once() {
    let w = make_world();
    let mut denied = server().state.hub.join(vec![format!("device.{}", w.device.id)]);
    let boss = Browser::force_login(&w.boss);
    let page = boss.post(&format!("/places/devices/{}/toggle/", w.device.id), &[]).await;
    assert_eq!(page.location, Some(format!("/places/{}/", w.shop1.id)));
    let event = tokio::time::timeout(Duration::from_secs(3), denied.events.recv()).await.unwrap();
    assert_eq!(event.as_deref(), Some("denied"));
    let detail = boss.get(&format!("/places/{}/", w.shop1.id)).await;
    assert!(detail.contains("Касса 1 отключена."));
    assert!(detail.contains("<span class=\"tag off\">Отключена</span>"));
    boss.post(&format!("/places/devices/{}/toggle/", w.device.id), &[]).await;
    assert!(boss.get(&format!("/places/{}/", w.shop1.id)).await.contains("Касса 1 подключена."));
    // GET на действие — 405, как require_POST.
    assert_eq!(boss.get(&format!("/places/devices/{}/toggle/", w.device.id)).await.status, 405);
}

#[tokio::test]
async fn company_cannot_switch_itself_off() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let page = boss.post(&format!("/places/users/{}/toggle/", w.boss.id), &[]).await;
    assert_eq!(page.location.as_deref(), Some("/places/"));
    assert!(boss.get("/places/").await.contains("Себя отключить нельзя."));
    assert!(boss.logged_in().await);
}

#[tokio::test]
async fn signup_checks_usernames_case_insensitively() {
    let w = make_world();
    let page = Browser::new()
        .post(
            "/signup/",
            &[("company", "X"), ("phone", "1"), ("username", &w.boss.username.to_uppercase()), ("password", "Juda-maxfiy-9")],
        )
        .await;
    assert_eq!(page.status, 200);
    assert!(page.contains("<span class=\"error\">Такой логин уже занят.</span>"));
    let page = Browser::new()
        .post("/signup/", &[("company", "X"), ("phone", "1"), ("username", "кирилл"), ("password", "12345678")])
        .await;
    assert!(page.contains("Логин: от 5 символов, латинские буквы, цифры, точка, дефис."));
    assert!(page.contains("Введённый пароль слишком широко распространён."));
    assert!(page.contains("Введённый пароль состоит только из цифр."));
}

#[tokio::test]
async fn receipt_cancel_reports_both_outcomes() {
    let d = docs();
    let w = &d.w;
    let boss = Browser::force_login(&w.boss);
    let path = format!("/receipts/{}/cancel/", d.receipt.id);
    assert_eq!(boss.get(&path).await.status, 405);
    // Часть чая уже отгрузили: отменить нельзя.
    let page = boss.post(&path, &[]).await;
    assert_eq!(page.location, Some(format!("/receipts/{}/", d.receipt.id)));
    let detail = boss.get(&format!("/receipts/{}/", d.receipt.id)).await;
    assert!(
        detail
            .contains("<p class=\"note error\" role=\"status\">Отменить нельзя. «Чай»: в «Склад 1» есть 93 шт, а нужно 100.</p>"),
        "{}",
        detail.text
    );
}

#[tokio::test]
async fn transfer_actions_follow_rights() {
    let d = docs();
    let w = &d.w;
    let path = format!("/transfers/{}/", d.request_doc.id);
    let shop = Browser::force_login(&w.shop1_user);
    // Чужое или неизвестное действие — 404.
    assert_eq!(shop.post(&path, &[("action", "reject")]).await.status, 404);
    assert_eq!(shop.post(&path, &[("action", "nonsense")]).await.status, 404);
    assert_eq!(shop.post(&path, &[]).await.status, 404);
    // Магазин отменяет свою заявку.
    let page = shop.post(&path, &[("action", "cancel")]).await;
    assert_eq!(page.location.as_deref(), Some(path.as_str()));
    let detail = shop.get(&path).await;
    assert!(detail.contains("Документ отменён."));
    assert!(detail.contains("<span class=\"tag canceled\">Отменено</span>"));
    // Склад отклонить уже не может: заявку отменили, кнопка со старой страницы говорит об этом.
    let wh = Browser::force_login(&w.wh1_user);
    let page = wh.post(&path, &[("action", "reject")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(path.as_str())));
    assert!(wh.get(&path).await.contains("<p class=\"note error\" role=\"status\">Документ уже обработан: отменено.</p>"));
}

#[tokio::test]
async fn ship_form_shows_what_is_available() {
    let d = docs();
    let w = &d.w;
    let page = Browser::force_login(&w.wh1_user).get(&format!("/transfers/{}/", d.request_doc.id)).await;
    let item: i64 = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(d.request_doc.id))
        .select(stock_transferitem::id)
        .first(&mut conn())
        .unwrap();
    assert_eq!(value_of(&page, &format!("qty_{item}")).as_deref(), Some("5"));
    assert!(page.contains("<td class=\"num\">93</td>"));
    // Ошибка отгрузки оставляет введённое количество.
    let field = format!("qty_{item}");
    let page = Browser::force_login(&w.wh1_user)
        .post(&format!("/transfers/{}/", d.request_doc.id), &[("action", "ship"), (&field, "1,5")])
        .await;
    assert_eq!(page.status, 200);
    assert!(
        page.contains("<p class=\"note error\" role=\"alert\">«Чай» считается в шт, нужно целое число.</p>"),
        "{}",
        page.text
    );
    assert_eq!(value_of(&page, &field).as_deref(), Some("1,5"));
}

#[tokio::test]
async fn goods_period_from_dates() {
    let d = docs();
    let boss = Browser::force_login(&d.w.boss);
    let today = ombor::domain::reports::today();
    let page = boss.get(&format!("/goods/?from={today}&to=2999-01-01")).await;
    // Конец периода не позже сегодня, кнопки периода не выбраны.
    assert!(page.contains(&format!("name=\"to\" value=\"{today}\"")));
    let periods_chosen = |page: &Page| {
        page.text
            .split("<a href=\"?days=")
            .skip(1)
            .any(|link| link.split('>').next().unwrap_or_default().contains("aria-current"))
    };
    assert!(!periods_chosen(&page));
    let page = boss.get("/goods/?days=7").await;
    assert!(page.contains("<a href=\"?days=7\" aria-current=\"true\">7 дней</a>"));
    let page = boss.get("/goods/?from=2020-01-01").await;
    // Больше года: с первого числа месяца последнего дня.
    let first = today.format("%Y-%m-01").to_string();
    assert!(page.contains(&format!("name=\"from\" value=\"{first}\"")), "{}", page.text);
}

#[tokio::test]
async fn stock_filters_and_matrix() {
    let d = docs();
    let boss = Browser::force_login(&d.w.boss);
    let page = boss.get("/stock/?state=minus").await;
    assert!(page.contains("Чай") && !page.contains(">Сахар<"));
    assert!(page.contains("<td class=\"num edge cell-minus\">−2</td>"));
    let page = boss.get(&format!("/stock/?place={}", d.w.wh1.id)).await;
    assert!(!page.contains("Всего"));
    assert!(page.contains(&format!("<option value=\"{}\" selected>Склад 1</option>", d.w.wh1.id)));
    let empty = boss.get("/stock/?q=нет-такого").await;
    assert!(empty.contains("По этим условиям ничего нет."));
    assert!(empty.contains("Сбросить фильтры"));
}

/// Сообщения на следующей странице (role="status"): уровень error и текст.
async fn messages(browser: &Browser) -> Vec<(bool, String)> {
    let page = browser.get("/").await;
    let mut found = Vec::new();
    let mut rest = page.text.as_str();
    while let Some(at) = rest.find("<p class=\"note") {
        rest = &rest[at..];
        let Some(end) = rest.find("</p>") else { break };
        let tag = &rest[..end];
        if tag.contains("role=\"status\"") {
            let text = tag[tag.find('>').unwrap() + 1..].to_string();
            found.push((tag.starts_with("<p class=\"note error\""), text));
        }
        rest = &rest[end..];
    }
    found
}

/// Те же действия, что в эталоне Django (actions.py): код ответа, адрес и сообщение.
#[tokio::test]
async fn actions_answer_like_django() {
    let d = docs();
    let w = &d.w;
    let (boss, wh, shop) =
        (Browser::force_login(&w.boss), Browser::force_login(&w.wh1_user), Browser::force_login(&w.shop1_user));
    let item: i64 = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(d.request_doc.id))
        .select(stock_transferitem::id)
        .first(&mut conn())
        .unwrap();
    let (wh1, shop1, sugar, tea) = (w.wh1.id.to_string(), w.shop1.id.to_string(), w.sugar.id.to_string(), w.tea.id.to_string());
    let p = &w.prefix;
    let check = |page: &Page, status: u16, to: Option<String>| {
        assert_eq!((page.status, page.location.clone()), (status, to), "{}", page.text);
    };

    let second = format!("{p}_second");
    let page = boss.post("/places/", &[("name", "Второй"), ("username", &second), ("password", "Juda-maxfiy-9")]).await;
    check(&page, 302, Some("/places/".into()));
    assert_eq!(messages(&boss).await, [(false, format!("Вход «{second}» создан."))]);

    let page = boss.post("/places/new/warehouse/", &[("name", "Склад 3")]).await;
    let created: i64 = companies_location::table
        .filter(companies_location::company_id.eq(w.company.id))
        .filter(companies_location::name.eq("Склад 3"))
        .select(companies_location::id)
        .first(&mut conn())
        .unwrap();
    check(&page, 302, Some(format!("/places/{created}/")));
    assert_eq!(messages(&boss).await, [(false, "«Склад 3» создан. Теперь добавьте вход для сотрудника.".to_string())]);

    let detail = format!("/places/{shop1}/");
    let page = boss.post(&detail, &[("form", "place"), ("name", "Магазин 1"), ("links", &wh1), ("is_active", "on")]).await;
    check(&page, 302, Some(detail.clone()));
    assert_eq!(messages(&boss).await, [(false, "Сохранено.".to_string())]);

    let kassir = format!("{p}_kassir");
    let page = boss
        .post(
            &detail,
            &[("form", "account"), ("new-name", "Кассир"), ("new-username", &kassir), ("new-password", "Juda-maxfiy-9")],
        )
        .await;
    check(&page, 302, Some(detail.clone()));
    assert_eq!(messages(&boss).await, [(false, format!("Вход «{kassir}» создан."))]);

    let page = wh
        .post(
            "/receipts/new/",
            &[("warehouse", &wh1), ("supplier", " Поставщик "), ("product", &sugar), ("qty", "2"), ("cost", "8000")],
        )
        .await;
    let receipt: i64 = stock_receipt::table
        .filter(stock_receipt::company_id.eq(w.company.id))
        .order(stock_receipt::id.desc())
        .select(stock_receipt::id)
        .first(&mut conn())
        .unwrap();
    check(&page, 302, Some(format!("/receipts/{receipt}/")));
    assert_eq!(messages(&wh).await, [(false, "Приход №2 проведён, товар на складе.".to_string())]);
    let supplier: String = stock_supplier::table
        .filter(stock_supplier::company_id.eq(w.company.id))
        .select(stock_supplier::name)
        .first(&mut conn())
        .unwrap();
    assert_eq!(supplier, "Поставщик");

    let last_transfer = || -> i64 {
        stock_transfer::table
            .filter(stock_transfer::company_id.eq(w.company.id))
            .order(stock_transfer::id.desc())
            .select(stock_transfer::id)
            .first(&mut conn())
            .unwrap()
    };
    let page = shop
        .post("/transfers/new/?mode=request", &[("source", &wh1), ("target", &shop1), ("product", &sugar), ("qty", "1")])
        .await;
    check(&page, 302, Some(format!("/transfers/{}/", last_transfer())));
    assert_eq!(messages(&shop).await, [(false, "Заявка №3 отправлена на «Склад 1».".to_string())]);
    let page =
        wh.post("/transfers/new/?mode=ship", &[("source", &wh1), ("target", &shop1), ("product", &sugar), ("qty", "1")]).await;
    check(&page, 302, Some(format!("/transfers/{}/", last_transfer())));
    assert_eq!(messages(&wh).await, [(false, "Отгрузка №4 в пути. «Магазин 1» подтвердит приёмку.".to_string())]);

    let request = format!("/transfers/{}/", d.request_doc.id);
    let field = format!("qty_{item}");
    check(&wh.post(&request, &[("action", "ship"), (&field, "5")]).await, 302, Some(request.clone()));
    assert_eq!(messages(&wh).await, [(false, "Отгружено. Магазин подтвердит приёмку.".to_string())]);
    check(&shop.post(&request, &[("action", "receive"), (&field, "5")]).await, 302, Some(request.clone()));
    assert_eq!(messages(&shop).await, [(false, "Принято, товар на остатке «Магазин 1».".to_string())]);
    let shipment = format!("/transfers/{}/", d.shipment.id);
    check(&wh.post(&shipment, &[("action", "cancel")]).await, 302, Some(shipment.clone()));
    assert_eq!(messages(&wh).await, [(false, "Документ отменён.".to_string())]);

    let page =
        wh.post("/adjustments/new/writeoff/", &[("place", &wh1), ("product", &sugar), ("qty", "1"), ("reason", "Бой")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(messages(&wh).await, [(false, "Списание №2: остатки обновлены.".to_string())]);
    let page = shop.post("/adjustments/new/count/", &[("place", &shop1), ("product", &tea), ("qty", "0")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(messages(&shop).await, [(false, "Инвентаризация №3: остатки обновлены.".to_string())]);

    let page = shop.post("/adjustments/new/count/", &[("place", ""), ("product", &tea), ("qty", "0")]).await;
    assert!(page.status == 200 && page.contains("<p class=\"note error\" role=\"alert\">Выберите склад или магазин.</p>"));
    let page = wh.post("/receipts/new/", &[("warehouse", ""), ("product", &sugar), ("qty", "1"), ("cost", "1")]).await;
    assert!(page.status == 200 && page.contains("<p class=\"note error\" role=\"alert\">Выберите склад.</p>"));
    let page = wh.post("/transfers/new/?mode=ship", &[("source", ""), ("target", "")]).await;
    assert!(page.status == 200 && page.contains("<p class=\"note error\" role=\"alert\">Выберите, откуда и куда.</p>"));

    let page = boss.post(&format!("/receipts/{receipt}/cancel/"), &[]).await;
    check(&page, 302, Some(format!("/receipts/{receipt}/")));
    assert_eq!(messages(&boss).await, [(false, "Приход отменён, товар снят с остатка.".to_string())]);

    let shop2 = format!("/places/{}/", w.shop2.id);
    check(&boss.post(&format!("/places/users/{}/toggle/", w.shop2_user.id), &[]).await, 302, Some(shop2.clone()));
    assert_eq!(messages(&boss).await, [(false, format!("Вход «{}» отключён.", w.shop2_user.username))]);
    check(&boss.post(&format!("/places/users/{}/toggle/", w.shop2_user.id), &[]).await, 302, Some(shop2));
    assert_eq!(messages(&boss).await, [(false, format!("Вход «{}» включён.", w.shop2_user.username))]);
    let page = boss.post(&format!("/places/users/{}/password/", w.wh2_user.id), &[("password", "Novyi-parol-2026")]).await;
    check(&page, 302, Some(format!("/places/{}/", w.wh2.id)));
    assert_eq!(
        messages(&boss).await,
        [(false, format!("Пароль «{}» изменён. Все его сессии завершены, войти нужно заново.", w.wh2_user.username))]
    );
    check(&boss.post(&format!("/places/devices/{}/toggle/", w.device.id), &[]).await, 302, Some(detail));
    assert_eq!(messages(&boss).await, [(false, "Касса 1 отключена.".to_string())]);
    let page = boss
        .post(
            "/products/new/",
            &[
                ("name", "Новый"),
                ("unit", "pcs"),
                ("sale_price", "1"),
                ("cost_price", "0"),
                ("min_stock", "0"),
                ("vat_percent", "0"),
            ],
        )
        .await;
    check(&page, 302, Some("/products/".into()));
    assert_eq!(messages(&boss).await, [(false, "Товар «Новый» сохранён.".to_string())]);
}

/// Счётчик в меню: компании — все заявки, складу — заявки к нему, магазину — то, что едет к нему.
#[tokio::test]
async fn menu_counts_what_waits() {
    let d = docs();
    let w = &d.w;
    let count = |page: &Page| -> Option<String> {
        let marker = "<span class=\"count\" title=\"Ждут вашего действия\">";
        let start = page.text.find(marker)? + marker.len();
        Some(page.text[start..start + page.text[start..].find('<')?].to_string())
    };
    assert_eq!(count(&Browser::force_login(&w.boss).get("/stock/").await).as_deref(), Some("1"));
    assert_eq!(count(&Browser::force_login(&w.wh1_user).get("/stock/").await).as_deref(), Some("1"));
    assert_eq!(count(&Browser::force_login(&w.shop1_user).get("/stock/").await).as_deref(), Some("1"));
    assert_eq!(count(&Browser::force_login(&w.wh2_user).get("/stock/").await), None);
    let page = Browser::force_login(&w.wh1_user).get("/transfers/new/?mode=ship").await;
    assert!(page.contains("<a href=\"/transfers/\" aria-current=\"page\">Перемещения<span class=\"count\""), "{}", page.text);
}

#[tokio::test]
async fn own_password_change_sends_to_login() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    let page = boss.post(&format!("/places/users/{}/password/", w.boss.id), &[("password", "Novyi-parol-2026")]).await;
    assert_eq!(page.location.as_deref(), Some("/login/"));
    assert!(!boss.logged_in().await);
    let page = Browser::new().post("/login/", &[("username", &w.boss.username), ("password", "Novyi-parol-2026")]).await;
    assert_eq!(page.status, 302);
    // Ошибки пароля: тексты валидаторов Django.
    let fresh: ombor::models::User =
        users_user::table.find(w.boss.id).select(ombor::models::User::as_select()).first(&mut conn()).unwrap();
    let other = Browser::force_login(&fresh);
    let page = other.post(&format!("/places/users/{}/password/", w.shop1_user.id), &[("password", "1234")]).await;
    assert!(page.contains("Введённый пароль слишком короткий. Он должен состоять из как минимум 8 символов."));
    assert!(page.contains("aria-describedby=\"id_password_helptext id_password_error\""));
}

#[tokio::test]
async fn cut_form_gives_empty_document() {
    let d = docs();
    let w = &d.w;
    let (wh1, tea, sugar) = (w.wh1.id.to_string(), w.tea.id.to_string(), w.sugar.id.to_string());
    // Две строки товара, но одна цена: длины не совпали — документ пустой, строки не теряются молча.
    let page = Browser::force_login(&w.wh1_user)
        .post(
            "/receipts/new/",
            &[("warehouse", &wh1), ("product", &tea), ("product", &sugar), ("qty", "1"), ("qty", "2"), ("cost", "5")],
        )
        .await;
    assert_eq!(page.status, 200);
    assert!(page.contains("<p class=\"note error\" role=\"alert\">Добавьте хотя бы один товар.</p>"));
    assert!(page.contains("<script id=\"initial-lines\" type=\"application/json\">[]</script>"));
    // Ошибка в строке оставляет все строки формы, цена без «cost» — null.
    let page = Browser::force_login(&w.wh1_user)
        .post(
            "/adjustments/new/writeoff/",
            &[("place", &wh1), ("reason", "Бой"), ("product", &tea), ("product", &sugar), ("qty", "1"), ("qty", "abc")],
        )
        .await;
    assert!(page.contains("Количество «Сахар»: нужно число."), "{}", page.text);
    assert!(page.contains(&format!(
        "[{{\"product\": \"{tea}\", \"qty\": \"1\", \"cost\": null}}, {{\"product\": \"{sugar}\", \"qty\": \"abc\", \"cost\": null}}]"
    )));
    assert!(page.contains("value=\"Бой\""));
}

/// Пустая компания: у каждой страницы своя подсказка, как в шаблонах Django.
#[tokio::test]
async fn empty_company_pages() {
    let p = prefix();
    let boss = Browser::new();
    let username = format!("{p}_empty");
    let page = boss
        .post("/signup/", &[("company", "Пустая"), ("phone", "1"), ("username", &username), ("password", "Juda-maxfiy-9")])
        .await;
    assert_eq!(page.status, 302);
    approve_company_of(&username);
    assert_eq!(boss.post("/login/", &[("username", username.as_str()), ("password", "Juda-maxfiy-9")]).await.status, 302);
    for (path, text) in [
        ("/", "С чего начать"),
        ("/stock/", "Товаров пока нет."),
        ("/goods/", "Товаров не нашлось."),
        ("/products/", "Здесь будут все товары компании. Каталог общий для складов и магазинов."),
        ("/products/?q=x", "Ничего не нашлось."),
        ("/receipts/", "Приходов ещё не было. Оформите первый, когда товар приедет от поставщика."),
        ("/receipts/new/", "Сначала нужен склад."),
        ("/transfers/", "Здесь будут заявки магазинов и отгрузки со складов."),
        ("/transfers/?status=shipped", "С такими условиями документов нет."),
        ("/transfers/new/", "Нужны хотя бы один склад и один подключённый к нему магазин."),
        ("/adjustments/", "Списывайте бой и просрочку, а после пересчёта полок вносите фактическое количество."),
        ("/sales/", "За этот период чеков нет."),
        ("/places/", "Складов пока нет. Начните со склада: на него оформляется приход."),
        ("/sessions/", "Ваша сессия"),
    ] {
        let page = boss.get(path).await;
        assert_eq!(page.status, 200, "{path}");
        assert!(page.contains(text), "{path}: {}", page.text);
    }
    // Новый склад без магазинов: формы связей нет, а вход создаётся сразу.
    let page = boss.post("/places/new/warehouse/", &[("name", "Склад")]).await;
    let detail = boss.get(page.location.as_deref().unwrap()).await;
    assert!(detail.contains("«Склад» создан. Теперь добавьте вход для сотрудника."));
    assert!(!detail.contains("Какие магазины снабжает"));
    assert!(detail.contains("<details style=\"margin-top:var(--space-md)\" open><summary>Добавить вход</summary>"));
    assert!(detail.contains("Компьютер появится здесь сам, когда в программу Ombor на нём войдут под логином этого склада."));
}

/// Ноль-байт в текстовом поле — ошибка поля (ProhibitNullCharactersValidator у CharField), а не
/// 500 от Postgres. Тексты и число ошибок — как у Django на тех же данных.
#[tokio::test]
async fn null_byte_is_a_field_error() {
    let w = make_world();
    let p = &w.prefix;
    let nul = "<span class=\"error\">Данные содержат запрещённый символ: ноль-байт</span>";
    // Вход: ошибка поля, пароль не проверяется и неудачей не считается.
    let browser = Browser::with_agent(CHROME, "10.9.8.20");
    let page = browser.post("/login/", &[("username", "ab\0c"), ("password", "x")]).await;
    assert_eq!(page.status, 200, "{}", page.text);
    assert!(page.contains(nul), "{}", page.text);
    assert!(page.contains("aria-invalid=\"true\" aria-describedby=\"id_username_error\""));
    for _ in 0..10 {
        let page = browser.post("/login/", &[("username", &w.boss.username), ("password", "bad\0")]).await;
        assert_eq!(page.text.matches(nul).count(), 1);
    }
    assert_eq!(browser.post("/login/", &[("username", &w.boss.username), ("password", PASSWORD)]).await.status, 302);
    // Регистрация: у слишком длинного названия обе ошибки, длина первой; компания не создана.
    let username = format!("{p}_nul");
    let company = format!("{}\0", "A".repeat(201));
    let page = Browser::new()
        .post("/signup/", &[("company", &company), ("phone", "1\0"), ("username", &username), ("password", "Juda-maxfiy-9")])
        .await;
    assert_eq!(page.status, 200);
    assert!(page.contains(&format!(
        "<span class=\"error\">Убедитесь, что это значение содержит не более 200 символов (сейчас 202).</span>{nul}"
    )));
    assert_eq!(page.text.matches(nul).count(), 2);
    let created: i64 = users_user::table.filter(users_user::username.eq(&username)).count().get_result(&mut conn()).unwrap();
    assert_eq!(created, 0);
    // Склады, входы, пароль и товар.
    let boss = Browser::force_login(&w.boss);
    let count = |page: &Page| page.text.matches(nul).count();
    let page = boss.post("/places/new/store/", &[("name", "S\0X")]).await;
    assert_eq!((page.status, count(&page)), (200, 1));
    let login = format!("{p}_n\0l");
    let page = boss.post("/places/", &[("name", "Имя"), ("username", &login), ("password", "Juda\0maxfiy-9")]).await;
    assert_eq!((page.status, count(&page)), (200, 2));
    let page = boss.post(&format!("/places/users/{}/password/", w.shop1_user.id), &[("password", "Novyi\0parol-2026")]).await;
    assert_eq!((page.status, count(&page)), (200, 1));
    let detail = format!("/places/{}/", w.shop1.id);
    let page = boss.post(&detail, &[("form", "place"), ("name", "Магазин 1"), ("address", "a\0"), ("phone", "1\0")]).await;
    assert_eq!((page.status, count(&page)), (200, 2));
    let kassir = format!("{p}_kassir");
    let page = boss
        .post(&detail, &[("form", "account"), ("new-name", "N\0"), ("new-username", &kassir), ("new-password", "Juda-maxfiy-9")])
        .await;
    assert_eq!((page.status, count(&page)), (200, 1));
    let product = [("unit", "pcs"), ("sale_price", "1"), ("cost_price", "0"), ("min_stock", "0"), ("vat_percent", "0")];
    let mut fields = vec![("name", "Чай\0"), ("barcode_list", "12\0")];
    fields.extend_from_slice(&product);
    let page = boss.post("/products/new/", &fields).await;
    assert_eq!((page.status, count(&page)), (200, 2));
    let mut fields = vec![("name", "Чай2"), ("sku", "a\0"), ("mxik", "1\0"), ("package_code", "\0"), ("category_name", "x\0")];
    fields.extend_from_slice(&product);
    let page = boss.post("/products/new/", &fields).await;
    assert_eq!((page.status, count(&page)), (200, 4));
}

/// Смена своего пароля закрывает и эту сессию, но сообщение доживает до первой страницы после
/// нового входа, как сообщение в cookie у Django (FallbackStorage).
#[tokio::test]
async fn own_password_message_waits_for_new_login() {
    let w = make_world();
    let boss = Browser::login(&w.boss.username).await;
    let old = boss.session_key().unwrap();
    let page = boss.post(&format!("/places/users/{}/password/", w.boss.id), &[("password", "Novyi-parol-2026")]).await;
    assert_eq!(page.location.as_deref(), Some("/login/"));
    // Браузер получил новую сессию без пользователя, старая удалена. Cookie до закрытия
    // браузера, как cookie messages у Django.
    let cookie = page.headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find(|c| c.starts_with("sessionid="));
    assert!(cookie.is_some_and(|c| c.ends_with("; Path=/; HttpOnly; SameSite=Lax")), "{cookie:?}");
    let guest = boss.session_key().unwrap();
    assert_ne!(guest, old);
    let gone: i64 = django_session::table.find(&old).count().get_result(&mut conn()).unwrap();
    assert_eq!(gone, 0);
    let raw: String = django_session::table.find(&guest).select(django_session::session_data).first(&mut conn()).unwrap();
    let data: ombor::web::SessionData = serde_json::from_str(&raw).unwrap();
    assert_eq!(data.user_id, None);
    assert!(!boss.logged_in().await);
    // Страница входа и неудачный вход сообщение не забирают.
    let text = format!("Пароль «{}» изменён. Все его сессии завершены, войти нужно заново.", w.boss.username);
    let page = boss.get("/login/").await;
    assert_eq!(page.status, 200);
    assert!(!page.contains(&text));
    let page = boss.post("/login/", &[("username", &w.boss.username), ("password", PASSWORD)]).await;
    assert_eq!(page.status, 200);
    let page = boss.post("/login/", &[("username", &w.boss.username), ("password", "Novyi-parol-2026")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(messages(&boss).await, [(false, text)]);
    assert_eq!(messages(&boss).await, []);
    // Гостевая сессия ушла при входе, как любая старая сессия.
    let left: i64 = django_session::table.find(&guest).count().get_result(&mut conn()).unwrap();
    assert_eq!(left, 0);
}

/// DATA_UPLOAD_MAX_NUMBER_FIELDS = 1000: больше полей — 400 (TooManyFieldsSent) раньше, чем форма
/// разворачивается в память. Без cookie CSRF или с чужим Origin Django отказывал (403) до чтения
/// формы; у страниц, которые адрес не читают, лишние параметры в нём не ошибка.
#[tokio::test]
async fn too_many_fields_are_refused() {
    const BAD_REQUEST: &str = "\n<!doctype html>\n<html lang=\"en\">\n<head>\n  <title>Bad Request (400)</title>\n</head>\n<body>\n  <h1>Bad Request (400)</h1><p></p>\n</body>\n</html>\n";
    let fields = |n: usize| vec!["a"; n].join("&");
    let w = make_world();
    let anon = Browser::new();
    let token = format!("csrfmiddlewaretoken={}", anon.csrf);
    // Ровно 1000 полей вместе с токеном — обычная форма, 1001 — 400 со страницей Django.
    let page = anon.post_body("/login/", format!("{}&{token}", fields(999))).await;
    assert_eq!(page.status, 200);
    assert!(page.contains("Обязательное поле."));
    let page = anon.post_body("/login/", format!("{}&{token}", fields(1000))).await;
    assert_eq!((page.status, page.text.as_str()), (400, BAD_REQUEST));
    assert_eq!(page.content_type, "text/html; charset=utf-8");
    // Пустые поля считаются, как в parse_qsl: 1000 «&» — это 1001 поле.
    assert_eq!(anon.post_body("/login/", "&".repeat(1000)).await.status, 400);
    assert_eq!(anon.post_body("/login/", format!("{}{token}", "&".repeat(999))).await.status, 200);
    // Восемь мегабайт «a&a&…»: сразу 400.
    assert_eq!(anon.post_body("/login/", "a&".repeat(4 * 1024 * 1024)).await.status, 400);
    // Без cookie CSRF и с чужим Origin — 403, тело не разбирается.
    let bare = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let response = bare
        .post(url("/login/"))
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(fields(1001))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
    assert!(response.text().await.unwrap().contains("Проверка CSRF не пройдена. Обновите страницу и попробуйте снова."));
    let page = anon
        .send(
            anon.http
                .post(url("/login/"))
                .header(reqwest::header::ORIGIN, "http://evil.example")
                .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(fields(1001)),
        )
        .await;
    assert_eq!(page.status, 403);
    assert!(page.contains("Проверка CSRF не пройдена: запрос с чужого сайта."), "{}", page.text);
    // Не форма: тело не разбирается вовсе, как request.POST у Django.
    let page = anon
        .send(
            anon.http
                .post(url("/login/"))
                .header(reqwest::header::CONTENT_TYPE, "text/plain")
                .header("X-CSRFToken", anon.csrf.as_str())
                .body(fields(1001)),
        )
        .await;
    assert_eq!(page.status, 200);
    assert_eq!(anon.post_body("/signup/", fields(1001)).await.status, 400);
    assert_eq!(anon.post_body("/logout/", fields(1001)).await.status, 400);
    // Адрес: вход читает next всегда, страницы кабинета — когда читают фильтры и листание.
    let many = fields(1001);
    assert_eq!(anon.get(&format!("/login/?{many}")).await.status, 400);
    assert_eq!(anon.get(&format!("/login/?{}", fields(1000))).await.status, 200);
    assert_eq!(anon.get(&format!("/signup/?{many}")).await.status, 200);
    assert_eq!(anon.get(&format!("/stock/?{many}")).await.status, 302);
    let boss = Browser::force_login(&w.boss);
    assert_eq!(boss.post_body("/places/", format!("{}&csrfmiddlewaretoken={}", fields(1000), boss.csrf)).await.status, 400);
    assert_eq!(boss.get(&format!("/stock/?{many}")).await.status, 400);
    assert_eq!(boss.get(&format!("/stock/?{}", fields(1000))).await.status, 200);
    assert_eq!(boss.get(&format!("/login/?{many}")).await.status, 400);
    assert_eq!(boss.get(&format!("/?{many}")).await.status, 200);
    assert_eq!(boss.get(&format!("/places/new/store/?{many}")).await.status, 200);
    assert_eq!(boss.get(&format!("/nope/?{many}")).await.status, 404);
    assert!(boss.logged_in().await);
    // Выход с лишними параметрами: сессия закрыта, ответ 400, как в Django.
    assert_eq!(boss.post(&format!("/logout/?{many}"), &[]).await.status, 400);
    assert!(!boss.logged_in().await);
}

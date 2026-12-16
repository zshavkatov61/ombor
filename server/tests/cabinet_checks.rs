//! Кабинет: приёмка поставки с проверкой, решение склада по недостаче, оприходование и менеджеры мест.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use common::*;
use diesel::prelude::*;
use ombor::domain::stock;
use ombor::models::{Product, Transfer, TransferItem, User, transfer_status};
use ombor::schema::*;
use serde_json::json;
use support::*;
use uuid::Uuid;

/// Отгрузка со склада 1 в магазин 1: на складе каждого товара по 20 шт, отгружено по 10.
/// Товары и строки в порядке имён.
struct Shipment {
    transfer: Transfer,
    products: Vec<Product>,
    items: Vec<i64>,
    path: String,
}

fn shipment(w: &World, names: &[&str]) -> Shipment {
    let conn = &mut conn();
    let products: Vec<Product> = names.iter().map(|name| create_product(conn, &w.company, name, "pcs", "1000")).collect();
    let arrived: Vec<_> = products.iter().map(|p| line(p, "20", Some("100"))).collect();
    stock::create_receipt(conn, &w.wh1_user, &w.wh1, &json!(arrived), None, "", None).unwrap();
    let shipped: Vec<_> = products.iter().map(|p| line(p, "10", None)).collect();
    let transfer = stock::create_shipment(conn, &w.wh1_user, &w.wh1, &w.shop1, &json!(shipped), "").unwrap();
    let items: Vec<i64> = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(transfer.id))
        .order(stock_transferitem::id.asc())
        .select(stock_transferitem::id)
        .load(conn)
        .unwrap();
    let path = format!("/transfers/{}/", transfer.id);
    Shipment { transfer, products, items, path }
}

fn items_of(transfer: &Transfer) -> Vec<TransferItem> {
    stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(transfer.id))
        .order(stock_transferitem::id.asc())
        .select(TransferItem::as_select())
        .load(&mut conn())
        .unwrap()
}

fn reload(transfer: &Transfer) -> Transfer {
    stock_transfer::table.find(transfer.id).select(Transfer::as_select()).first(&mut conn()).unwrap()
}

/// Сообщение после перенаправления: success или error, как его показывает base.html.
fn note(text: &str, error: bool) -> String {
    format!("<p class=\"note{}\" role=\"status\">{text}</p>", if error { " error" } else { "" })
}

/// Принята через сервис: первая строка недостачей 3 шт, вторая браком 1 шт, третья с лишним 2 шт.
fn received_with_problems(w: &World) -> Shipment {
    let s = shipment(w, &["Арбуз", "Банан", "Вишня"]);
    let quantities: stock::Quantities =
        [(s.items[0], "7"), (s.items[1], "9"), (s.items[2], "12")].iter().map(|(id, q)| (id.to_string(), json!(q))).collect();
    let mut problems = stock::Problems::new();
    problems.insert(s.items[1].to_string(), json!({"kind": "damaged", "note": "Разбита"}));
    stock::receive_transfer_checked(&mut conn(), &w.shop1_user, s.transfer.id, Some(&quantities), Some(&problems), "").unwrap();
    s
}

fn set_name(user: &User, name: &str) {
    diesel::update(users_user::table.find(user.id)).set(users_user::name.eq(name)).execute(&mut conn()).unwrap();
}

fn is_manager(user: &User) -> bool {
    users_user::table.find(user.id).select(users_user::is_manager).first(&mut conn()).unwrap()
}

#[tokio::test]
async fn receive_form_shows_check_fields() {
    let w = make_world();
    let s = shipment(&w, &["Арбуз", "Банан"]);
    let page = Browser::force_login(&w.shop1_user).get(&s.path).await;
    assert_eq!(page.status, 200);
    for id in &s.items {
        // По умолчанию «Принять» = отгружено, отметки нет.
        assert_eq!(value_of(&page, &format!("qty_{id}")).as_deref(), Some("10"), "{}", page.text);
        assert_eq!(value_of(&page, &format!("note_{id}")).as_deref(), Some(""));
        assert!(page.contains(&format!("name=\"problem_{id}\"")));
    }
    assert!(page.contains("<option value=\"\">—</option><option value=\"short\">Недостача</option><option value=\"damaged\">Брак</option><option value=\"wrong\">Не тот товар</option><option value=\"extra\">Лишнее</option>"), "{}", page.text);
    assert_eq!(value_of(&page, "receive_note").as_deref(), Some(""));
    assert!(
        page.contains("<th class=\"num\">Отгружено</th><th class=\"num\">Принять</th><th>Расхождение</th><th>Комментарий</th>")
    );
    // Склад видит отгрузку без формы приёмки.
    let page = Browser::force_login(&w.wh1_user).get(&s.path).await;
    assert!(!page.contains("name=\"problem_") && !page.contains("receive_note"));
}

#[tokio::test]
async fn receive_with_every_mark_through_the_form() {
    let w = make_world();
    let s = shipment(&w, &["Арбуз", "Банан", "Вишня", "Груша", "Дыня", "Ежевика"]);
    let shop = Browser::force_login(&w.shop1_user);
    let field = |prefix: &str, i: usize| format!("{prefix}_{}", s.items[i]);
    let (q, p, n) = (
        (0..6).map(|i| field("qty", i)).collect::<Vec<_>>(),
        (0..6).map(|i| field("problem", i)).collect::<Vec<_>>(),
        (0..6).map(|i| field("note", i)).collect::<Vec<_>>(),
    );
    let page = shop
        .post(
            &s.path,
            &[
                ("action", "receive"),
                (&q[0], "8"),
                (&p[0], "short"),
                (&n[0], ""),
                (&q[1], "9"),
                (&p[1], "damaged"),
                (&n[1], "  Помята упаковка  "),
                (&q[2], "7"),
                (&p[2], "wrong"),
                (&n[2], "Привезли яблоки"),
                (&q[3], "12"),
                (&p[3], "extra"),
                (&n[3], ""),
                // Без отметки: меньше — недостача.
                (&q[4], "6"),
                (&p[4], ""),
                (&n[4], ""),
                // Сошлось: отметка не нужна, комментарий остаётся.
                (&q[5], "10"),
                (&p[5], "damaged"),
                (&n[5], "Коробка мятая"),
                ("receive_note", "Приняла Дилноза"),
            ],
        )
        .await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(s.path.as_str())), "{}", page.text);
    let transfer = reload(&s.transfer);
    assert_eq!(transfer.status, transfer_status::RECEIVED);
    assert_eq!(transfer.receive_note, "Приняла Дилноза");
    let items = items_of(&s.transfer);
    let marks: Vec<(&str, &str)> = items.iter().map(|i| (i.problem.as_str(), i.note.as_str())).collect();
    assert_eq!(
        marks,
        [
            ("short", ""),
            ("damaged", "Помята упаковка"),
            ("wrong", "Привезли яблоки"),
            ("extra", ""),
            ("short", ""),
            ("", "Коробка мятая")
        ]
    );
    let received: Vec<_> = items.iter().map(|i| i.received_qty.unwrap()).collect();
    assert_eq!(received, [d("8"), d("9"), d("7"), d("12"), d("6"), d("10")]);
    // На остаток магазина — принятое; лишнее ушло с остатка склада.
    assert_eq!(qty(&w.shop1, &s.products[3]), d("12"));
    assert_eq!(qty(&w.wh1, &s.products[3]), d("8"));
    assert_eq!(qty(&w.wh1, &s.products[0]), d("10"));
    assert!(journal_matches_stock());

    let page = shop.get(&s.path).await;
    assert!(
        page.contains(&note(
            "Принято с расхождениями, товар на остатке «Магазин 1». Что делать с недостачей, решит «Склад 1».",
            false
        )),
        "{}",
        page.text
    );
    assert!(page.contains(
        "<th class=\"num\">Отгружено</th><th class=\"num\">Принято</th><th>Расхождение</th><th>Комментарий</th><th>Решение</th>"
    ));
    for text in ["Недостача −2 шт", "Брак −1 шт", "Не тот товар −3 шт", "Лишнее +2 шт", "Недостача −4 шт"]
    {
        assert!(page.contains(text), "{text}: {}", page.text);
    }
    assert!(page.contains("<td>Помята упаковка</td>") && page.contains("<td>Коробка мятая</td>"));
    assert!(page.contains("<dt>Комментарий к приёмке</dt><dd>Приняла Дилноза</dd>"));
    // Магазин решить не может: ждёт склада; лишнее решения не ждёт.
    assert_eq!(page.text.matches("Ждёт решения склада").count(), 4);
    assert!(page.contains("Снято с остатка «Склад 1»"));
    assert!(!page.contains("value=\"settle\""));
    assert!(page.contains("Пока склад не решит, что делать с недостачей"));
}

#[tokio::test]
async fn receive_defaults_to_shipped() {
    let w = make_world();
    let s = shipment(&w, &["Арбуз", "Банан"]);
    let shop = Browser::force_login(&w.shop1_user);
    // Форма без полей строк: всё, что отгружено, без отметок (как раньше).
    let page = shop.post(&s.path, &[("action", "receive")]).await;
    assert_eq!(page.status, 302, "{}", page.text);
    let items = items_of(&s.transfer);
    assert!(items.iter().all(|i| i.received_qty == Some(d("10")) && i.problem.is_empty() && i.note.is_empty()));
    assert_eq!(reload(&s.transfer).receive_note, "");
    let page = shop.get(&s.path).await;
    assert!(page.contains(&note("Принято, товар на остатке «Магазин 1».", false)), "{}", page.text);
    // Без расхождений таблица как раньше, без столбцов проверки и без тега в списке.
    assert!(!page.contains("<th>Расхождение</th>") && !page.contains("<th>Решение</th>"));
    assert!(!shop.get("/transfers/").await.contains("Есть расхождения"));
    // Только меньшее количество без отметки — недостача.
    let s = shipment(&w, &["Вишня"]);
    let field = format!("qty_{}", s.items[0]);
    shop.post(&s.path, &[("action", "receive"), (&field, "9")]).await;
    assert_eq!(items_of(&s.transfer)[0].problem, "short");
}

#[tokio::test]
async fn receive_error_keeps_what_was_posted() {
    let w = make_world();
    let s = shipment(&w, &["Арбуз", "Банан"]);
    let shop = Browser::force_login(&w.shop1_user);
    let (q0, p0, n0) = (format!("qty_{}", s.items[0]), format!("problem_{}", s.items[0]), format!("note_{}", s.items[0]));
    let (q1, p1, n1) = (format!("qty_{}", s.items[1]), format!("problem_{}", s.items[1]), format!("note_{}", s.items[1]));
    let page = shop
        .post(
            &s.path,
            &[
                ("action", "receive"),
                (&q0, "7"),
                (&p0, "extra"),
                (&n0, "Пересчитали дважды"),
                (&q1, "10"),
                (&p1, ""),
                (&n1, ""),
                ("receive_note", "Смена Али"),
            ],
        )
        .await;
    assert_eq!(page.status, 200);
    assert!(
        page.contains(
            "<p class=\"note error\" role=\"alert\">«Арбуз»: принято меньше, чем отгружено, отметка «Лишнее» не подходит.</p>"
        ),
        "{}",
        page.text
    );
    assert_eq!(value_of(&page, &q0).as_deref(), Some("7"));
    assert_eq!(value_of(&page, &n0).as_deref(), Some("Пересчитали дважды"));
    assert_eq!(value_of(&page, "receive_note").as_deref(), Some("Смена Али"));
    let select = &page.text[page.text.find(&format!("name=\"{p0}\"")).unwrap()..];
    let select = &select[..select.find("</select>").unwrap()];
    assert!(select.contains("<option value=\"extra\" selected>Лишнее</option>"), "{select}");
    assert_eq!(reload(&s.transfer).status, transfer_status::SHIPPED);
    assert_eq!(qty(&w.shop1, &s.products[0]), d("0"));

    let page = shop.post(&s.path, &[("action", "receive"), (&q0, "11"), (&p0, "short")]).await;
    assert!(page.contains("«Арбуз»: принято больше, чем отгружено, отметьте «Лишнее»."), "{}", page.text);
    let page = shop.post(&s.path, &[("action", "receive"), (&p0, "lost")]).await;
    assert!(page.contains("<p class=\"note error\" role=\"alert\">Неизвестная отметка расхождения.</p>"), "{}", page.text);
    assert_eq!(reload(&s.transfer).status, transfer_status::SHIPPED);
}

#[tokio::test]
async fn warehouse_settles_shortage() {
    let w = make_world();
    let s = received_with_problems(&w);
    let wh = Browser::force_login(&w.wh1_user);
    let page = wh.get(&s.path).await;
    assert!(page.contains("Принято не всё, что отгружено. По каждой недостаче решите"), "{}", page.text);
    // Кнопки только у строк с недостачей: лишнее решения не ждёт.
    assert_eq!(page.text.matches("name=\"how\" value=\"returned\">Вернуть на склад</button>").count(), 2);
    assert_eq!(page.text.matches("name=\"how\" value=\"lost\">Списать как потерю</button>").count(), 2);
    assert!(page.contains(&format!("<input type=\"hidden\" name=\"item\" value=\"{}\">", s.items[0])));
    assert!(!page.contains(&format!("<input type=\"hidden\" name=\"item\" value=\"{}\">", s.items[2])));
    assert!(page.contains("<td>Разбита</td>"));

    let item = s.items[0].to_string();
    let page = wh.post(&s.path, &[("action", "settle"), ("item", &item), ("how", "returned")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(s.path.as_str())), "{}", page.text);
    // 20 пришло, 10 отгружено, 3 не доехало и вернулось.
    assert_eq!(qty(&w.wh1, &s.products[0]), d("13"));
    assert!(journal_matches_stock());
    let settled = &items_of(&s.transfer)[0];
    assert_eq!((settled.settled.as_str(), settled.settled_by_id), ("returned", Some(w.wh1_user.id)));
    assert!(settled.settled_at.is_some());
    set_name(&w.wh1_user, "Кладовщик Бобур");
    let page = wh.get(&s.path).await;
    assert!(page.contains(&note("«Арбуз»: недостача вернулась на остаток «Склад 1».", false)), "{}", page.text);
    assert!(page.contains("Возвращено отправителю<span class=\"sub\">Кладовщик Бобур, "), "{}", page.text);
    assert_eq!(page.text.matches("value=\"settle\"").count(), 1);
    // Журнал товара показывает новый вид движения.
    let page = Browser::force_login(&w.boss).get(&format!("/products/{}/", s.products[0].id)).await;
    assert!(page.contains("<td>Возврат по расхождению</td>"), "{}", page.text);
}

#[tokio::test]
async fn company_settles_and_store_cannot() {
    let w = make_world();
    let s = received_with_problems(&w);
    let item = s.items[1].to_string();
    let shop = Browser::force_login(&w.shop1_user);
    let page = shop.get(&s.path).await;
    assert!(!page.contains("value=\"settle\"") && page.contains("Ждёт решения склада"));
    // Получатель не решает: такой кнопки у него нет.
    assert_eq!(shop.post(&s.path, &[("action", "settle"), ("item", &item), ("how", "lost")]).await.status, 404);
    // Соседний магазин и чужая компания документа не видят.
    let neighbour = Browser::force_login(&w.shop2_user);
    assert_eq!(neighbour.post(&s.path, &[("action", "settle"), ("item", &item), ("how", "lost")]).await.status, 404);
    let stranger = Browser::force_login(&make_world().boss);
    assert_eq!(stranger.post(&s.path, &[("action", "settle"), ("item", &item), ("how", "lost")]).await.status, 404);
    assert!(items_of(&s.transfer)[1].settled.is_empty());

    let boss = Browser::force_login(&w.boss);
    assert!(boss.get(&s.path).await.contains("value=\"settle\""));
    let page = boss.post(&s.path, &[("action", "settle"), ("item", &item), ("how", "lost")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(s.path.as_str())));
    assert!(boss.get(&s.path).await.contains(&note("«Банан»: недостача списана как потеря.", false)));
    // Потеря остаток склада не меняет.
    assert_eq!(qty(&w.wh1, &s.products[1]), d("10"));
    let settled = &items_of(&s.transfer)[1];
    assert_eq!((settled.settled.as_str(), settled.settled_by_id), ("lost", Some(w.boss.id)));
    assert!(shop.get(&s.path).await.contains("Списано как потеря<span class=\"sub\">"));
}

#[tokio::test]
async fn stale_settle_explains_itself() {
    let w = make_world();
    let s = received_with_problems(&w);
    let (wh, boss) = (Browser::force_login(&w.wh1_user), Browser::force_login(&w.boss));
    let item = s.items[0].to_string();
    assert_eq!(wh.post(&s.path, &[("action", "settle"), ("item", &item), ("how", "returned")]).await.status, 302);
    wh.get(&s.path).await;
    // Та же кнопка со страницы, открытой раньше на другом входе.
    let page = boss.post(&s.path, &[("action", "settle"), ("item", &item), ("how", "lost")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(s.path.as_str())));
    assert!(boss.get(&s.path).await.contains(&note("Расхождение уже решено: возвращено отправителю.", true)));
    assert_eq!(items_of(&s.transfer)[0].settled, "returned");
    assert_eq!(qty(&w.wh1, &s.products[0]), d("13"));
    // Строка с лишним, неизвестное решение, строка чужого документа.
    let extra = s.items[2].to_string();
    boss.post(&s.path, &[("action", "settle"), ("item", &extra), ("how", "returned")]).await;
    assert!(boss.get(&s.path).await.contains(&note("В этой строке нет недостачи.", true)));
    let damaged = s.items[1].to_string();
    boss.post(&s.path, &[("action", "settle"), ("item", &damaged), ("how", "later")]).await;
    assert!(boss.get(&s.path).await.contains(&note("Неизвестное решение по расхождению.", true)));
    let other = shipment(&w, &["Груша"]);
    boss.post(&s.path, &[("action", "settle"), ("item", &other.items[0].to_string()), ("how", "lost")]).await;
    assert!(boss.get(&s.path).await.contains(&note("В этой строке нет недостачи.", true)));
    // Документ ещё в пути: решать рано.
    let page = wh.post(&other.path, &[("action", "settle"), ("item", &other.items[0].to_string()), ("how", "lost")]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(other.path.as_str())));
    assert!(wh.get(&other.path).await.contains(&note("Сначала получатель должен принять поставку.", true)));
    assert!(journal_matches_stock());
}

#[tokio::test]
async fn transfers_list_marks_discrepancies() {
    let w = make_world();
    let s = received_with_problems(&w);
    let clean = shipment(&w, &["Груша"]);
    stock::receive_transfer(&mut conn(), &w.shop1_user, clean.transfer.id, None).unwrap();
    let tag = "<span class=\"tag issue\" title=\"Строк с недостачей без решения: 2\">Есть расхождения</span>";
    for user in [&w.boss, &w.wh1_user, &w.shop1_user] {
        let page = Browser::force_login(user).get("/transfers/").await;
        assert_eq!(page.text.matches("Есть расхождения").count(), 1, "{}", page.text);
        assert!(page.contains(tag), "{}", page.text);
    }
    let row = |page: &Page, number: i32| {
        let start = page.text.find(&format!(">№{number}</a>")).unwrap();
        let end = start + page.text[start..].find("</tr>").unwrap();
        page.text[start..end].to_string()
    };
    let page = Browser::force_login(&w.boss).get("/transfers/").await;
    assert!(row(&page, s.transfer.number).contains("Есть расхождения"));
    assert!(!row(&page, clean.transfer.number).contains("Есть расхождения"));
    // После решения по обеим строкам тег пропадает.
    let wh = Browser::force_login(&w.wh1_user);
    for item in [s.items[0], s.items[1]] {
        wh.post(&s.path, &[("action", "settle"), ("item", &item.to_string()), ("how", "lost")]).await;
    }
    assert!(!wh.get("/transfers/").await.contains("Есть расхождения"));
}

#[tokio::test]
async fn old_shortage_without_mark_is_shown_as_before() {
    let w = make_world();
    let s = shipment(&w, &["Арбуз"]);
    let field = format!("qty_{}", s.items[0]);
    Browser::force_login(&w.shop1_user).post(&s.path, &[("action", "receive"), (&field, "9")]).await;
    // Документ, принятый до проверки поставки: разница есть, отметки нет.
    diesel::update(stock_transferitem::table.find(s.items[0]))
        .set(stock_transferitem::problem.eq(""))
        .execute(&mut conn())
        .unwrap();
    let page = Browser::force_login(&w.wh1_user).get(&s.path).await;
    assert!(page.contains("Принято меньше, чем отгружено. Разница отмечена в таблице"), "{}", page.text);
    assert!(page.contains("<td class=\"nowrap\">−1 шт</td>"), "{}", page.text);
    assert!(!page.contains("value=\"settle\""));
    assert!(!Browser::force_login(&w.wh1_user).get("/transfers/").await.contains("Есть расхождения"));
}

#[tokio::test]
async fn adjustment_add_needs_reason() {
    let w = make_world();
    fill(&w);
    let wh = Browser::force_login(&w.wh1_user);
    for user in [&w.boss, &w.wh1_user, &w.shop1_user] {
        let page = Browser::force_login(user).get("/adjustments/new/add/").await;
        assert_eq!(page.status, 200);
        assert!(page.contains("<h1>Оприходование</h1>") && page.contains(">Оприходовать</button>"), "{}", page.text);
    }
    assert!(wh.get("/adjustments/").await.contains("href=\"/adjustments/new/add/\">Оприходовать товар</a>"));
    let (place, tea) = (w.wh1.id.to_string(), w.tea.id.to_string());
    let page = wh.post("/adjustments/new/add/", &[("place", &place), ("product", &tea), ("qty", "3"), ("reason", " ")]).await;
    assert_eq!(page.status, 200);
    assert!(page.contains("<p class=\"note error\" role=\"alert\">Укажите причину оприходования.</p>"), "{}", page.text);
    assert_eq!(qty(&w.wh1, &w.tea), d("100"));

    let page = wh
        .post("/adjustments/new/add/", &[("place", &place), ("product", &tea), ("qty", "3"), ("reason", "Нашёлся при пересчёте")])
        .await;
    assert_eq!(page.status, 302, "{}", page.text);
    let detail = page.location.unwrap();
    assert_eq!(qty(&w.wh1, &w.tea), d("103"));
    assert!(journal_matches_stock());
    let page = wh.get(&detail).await;
    assert!(page.contains(&note("Оприходование №1: остатки обновлены.", false)), "{}", page.text);
    assert!(page.contains("<h1>Оприходование №1</h1>"));
    assert!(page.contains("<td class=\"num\">100</td><td class=\"num\">+3</td><td class=\"num\">103</td>"), "{}", page.text);
    assert!(page.contains("<dt>Причина</dt><dd>Нашёлся при пересчёте</dd>"));
    assert!(!page.contains("Подтвердил менеджер"));
    let page = wh.get("/adjustments/").await;
    assert!(page.contains("<td>Оприходование</td>") && !page.contains("Подтвердил менеджер"), "{}", page.text);
    let page = wh.get(&format!("/products/{}/", w.tea.id)).await;
    assert!(page.contains("<td>Оприходование</td>"), "{}", page.text);
}

#[tokio::test]
async fn adjustment_shows_approving_manager() {
    let w = make_world();
    let conn = &mut conn();
    let manager = create_user(conn, &format!("{}_boshliq", w.prefix), &w.company, "store", Some(&w.shop1));
    diesel::update(users_user::table.find(manager.id)).set(users_user::is_manager.eq(true)).execute(conn).unwrap();
    set_name(&manager, "Мухаммад");
    let manager: User = users_user::table.find(manager.id).select(User::as_select()).first(conn).unwrap();
    let doc = stock::create_adjustment_with(
        conn,
        &w.shop1_user,
        &w.shop1,
        "add",
        &json!([line(&w.tea, "2", None)]),
        "Вернули без чека",
        Some(Uuid::new_v4()),
        Some(&manager),
    )
    .unwrap();
    for user in [&w.boss, &w.shop1_user] {
        let browser = Browser::force_login(user);
        let page = browser.get("/adjustments/").await;
        assert!(page.contains("<span class=\"sub\">Подтвердил менеджер: Мухаммад</span>"), "{}", page.text);
        let page = browser.get(&format!("/adjustments/{}/", doc.id)).await;
        assert!(page.contains("<dt>Подтвердил менеджер</dt><dd>Мухаммад</dd>"), "{}", page.text);
        assert!(page.contains("<h1>Оприходование №"));
    }
}

#[tokio::test]
async fn company_makes_and_removes_manager() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let card = format!("/places/{}/", w.shop1.id);
    let action = format!("/places/users/{}/manager/", w.shop1_user.id);
    let page = boss.get(&card).await;
    assert!(page.contains(&format!("action=\"{action}\"")), "{}", page.text);
    assert!(page.contains(">Сделать менеджером</button>") && !page.contains("<span class=\"tag\">Менеджер</span>"));
    assert!(page.contains("Менеджер добавляет и списывает товар в программе."));

    let page = boss.post(&action, &[]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(card.as_str())));
    assert!(is_manager(&w.shop1_user));
    let page = boss.get(&card).await;
    let who = &w.shop1_user.username;
    assert!(page.contains(&note(&format!("«{who}» теперь менеджер: добавляет и списывает товар в программе."), false)));
    assert!(page.contains(&format!("{who} <span class=\"tag\">Менеджер</span>")), "{}", page.text);
    assert!(page.contains(">Снять менеджера</button>"));

    boss.post(&action, &[]).await;
    assert!(!is_manager(&w.shop1_user));
    assert!(boss.get(&card).await.contains(&note(&format!("«{who}» больше не менеджер."), false)));
    // На складе так же.
    let wh_action = format!("/places/users/{}/manager/", w.wh1_user.id);
    assert_eq!(boss.post(&wh_action, &[]).await.location, Some(format!("/places/{}/", w.wh1.id)));
    assert!(is_manager(&w.wh1_user));
}

#[tokio::test]
async fn manager_toggle_follows_rights() {
    let w = make_world();
    let action = format!("/places/users/{}/manager/", w.shop1_user.id);
    // Склад и магазин раздел мест не видят, как и «Отключить».
    for user in [&w.wh1_user, &w.shop1_user] {
        assert_eq!(Browser::force_login(user).post(&action, &[]).await.status, 403);
    }
    // Чужая компания: такого входа у неё нет.
    assert_eq!(Browser::force_login(&make_world().boss).post(&action, &[]).await.status, 404);
    let boss = Browser::force_login(&w.boss);
    assert_eq!(boss.get(&action).await.status, 405);
    assert_eq!(boss.post_raw(&action, &[]).await.status, 403);
    assert_eq!(boss.post("/places/users/999999999/manager/", &[]).await.status, 404);
    assert!(!is_manager(&w.shop1_user));
    // Вход компании менеджером не бывает: и кнопки нет, и прямой запрос отказывает.
    assert!(!boss.get("/places/").await.contains("Сделать менеджером"));
    let page = boss.post(&format!("/places/users/{}/manager/", w.boss.id), &[]).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/places/")));
    assert!(boss.get("/places/").await.contains(&note("Менеджер бывает только у склада или магазина.", true)));
    assert!(!is_manager(&w.boss));
}

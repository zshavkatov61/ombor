//! Кабинет: списки выбора мест предлагают только то, что можно выбрать. «Куда» следует за
//! «Откуда», фильтр по месту не подменяется списком всех мест, закрытые места помечены, а
//! кнопка с устаревшей страницы документа объясняет, что случилось, вместо 404.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use common::*;
use diesel::prelude::*;
use ombor::domain::stock;
use ombor::models::Location;
use ombor::schema::*;
use serde_json::json;
use support::*;

/// Вариант списка: значение, data-targets, подпись, выбран ли.
#[derive(Debug)]
struct Choice {
    value: String,
    targets: Option<String>,
    label: String,
    selected: bool,
}

/// Варианты списка, который начинается с `start` (`<select id="source"`), без пустого «Выберите».
fn choices(page: &Page, start: &str) -> Vec<Choice> {
    let Some(at) = page.text.find(start) else { return Vec::new() };
    let rest = &page.text[at..];
    let body = &rest[..rest.find("</select>").unwrap()];
    body.split("<option")
        .skip(1)
        .map(|chunk| {
            let head = &chunk[..chunk.find('>').unwrap()];
            let attr = |name: &str| -> Option<String> {
                let marker = format!(" {name}=\"");
                let start = head.find(&marker)? + marker.len();
                Some(head[start..start + head[start..].find('"')?].to_string())
            };
            Choice {
                value: attr("value").unwrap(),
                targets: attr("data-targets"),
                label: chunk[head.len() + 1..chunk.find("</option>").unwrap()].to_string(),
                selected: head.contains(" selected"),
            }
        })
        .filter(|choice| !choice.value.is_empty())
        .collect()
}

fn labels(page: &Page, start: &str) -> Vec<String> {
    choices(page, start).into_iter().map(|c| c.label).collect()
}

/// «Откуда» с местами, куда из них можно везти (data-targets).
fn routes(page: &Page) -> Vec<(String, String)> {
    choices(page, "<select id=\"source\"").into_iter().map(|c| (c.label, c.targets.unwrap_or_default())).collect()
}

fn ids(places: &[&Location]) -> String {
    places.iter().map(|p| p.id.to_string()).collect::<Vec<_>>().join(",")
}

fn selected(page: &Page, start: &str) -> Vec<String> {
    choices(page, start).into_iter().filter(|c| c.selected).map(|c| c.label).collect()
}

/// Заголовки столбцов таблицы остатков после «Товар».
fn columns(page: &Page) -> Vec<String> {
    let Some(at) = page.text.find("<th>Товар</th>") else { return Vec::new() };
    let row = &page.text[at..];
    let row = &row[..row.find("</tr>").unwrap()];
    row.split("<th").skip(2).map(|cell| cell[cell.find('>').unwrap() + 1..cell.find("</th>").unwrap()].to_string()).collect()
}

fn close(place: &Location) {
    diesel::update(companies_location::table.find(place.id))
        .set(companies_location::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
}

/// Компания отгружает с любого места: «Куда» у каждого отправителя свой, лишнего нет.
#[tokio::test]
async fn ship_form_offers_only_reachable_places() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let page = boss.get("/transfers/new/?mode=ship").await;
    assert_eq!(
        routes(&page),
        [
            ("Магазин 1".to_string(), ids(&[&w.wh1])),
            ("Магазин 2".to_string(), ids(&[&w.wh1, &w.wh2])),
            ("Склад 1".to_string(), ids(&[&w.shop1, &w.shop2, &w.wh2])),
            ("Склад 2".to_string(), ids(&[&w.shop2, &w.wh1])),
        ]
    );
    assert!(page.contains("<select id=\"source\" name=\"source\" data-place data-routes=\"target\" required>"));
    assert_eq!(labels(&page, "<select id=\"target\""), ["Магазин 1", "Магазин 2", "Склад 1", "Склад 2"]);
    assert!(selected(&page, "<select id=\"source\"").is_empty() && selected(&page, "<select id=\"target\"").is_empty());
    // Выбранный отправитель с одним получателем: получатель выбран сам.
    let page = boss.get(&format!("/transfers/new/?mode=ship&source={}", w.shop1.id)).await;
    assert_eq!(selected(&page, "<select id=\"target\""), ["Склад 1"]);
    // Сервер по-прежнему проверяет пару, если её прислали в обход списка.
    let tea = w.tea.id.to_string();
    for (source, target, error) in [
        (&w.shop1, &w.shop2, "Между магазинами товар перемещается через склад."),
        (&w.wh2, &w.shop1, "Магазин «Магазин 1» не подключён к складу «Склад 2»."),
        (&w.wh1, &w.wh1, "Отправитель и получатель совпадают."),
    ] {
        let (source, target) = (source.id.to_string(), target.id.to_string());
        let page = boss
            .post("/transfers/new/?mode=ship", &[("source", &source), ("target", &target), ("product", &tea), ("qty", "1")])
            .await;
        assert_eq!(page.status, 200);
        assert!(page.contains(&format!("<p class=\"note error\" role=\"alert\">{error}</p>")), "{}", page.text);
    }
    // У склада и магазина списки те же, что были: свой отправитель и его получатели.
    let page = Browser::force_login(&w.wh1_user).get("/transfers/new/?mode=ship").await;
    assert_eq!(routes(&page), [("Склад 1".to_string(), ids(&[&w.shop1, &w.shop2, &w.wh2]))]);
    assert_eq!(selected(&page, "<select id=\"source\""), ["Склад 1"]);
    assert_eq!(labels(&page, "<select id=\"target\""), ["Магазин 1", "Магазин 2", "Склад 2"]);
    let page = Browser::force_login(&w.shop1_user).get("/transfers/new/?mode=ship").await;
    assert_eq!(routes(&page), [("Магазин 1".to_string(), ids(&[&w.wh1]))]);
    assert_eq!(selected(&page, "<select id=\"target\""), ["Склад 1"]);
}

/// Заявка: «Куда» сужается по складу; пустая форма, когда нет ни одной пары, а не заведомо
/// неверный выбор (склад в себя, неподключённый магазин).
#[tokio::test]
async fn request_form_and_first_run_offer_only_valid_pairs() {
    let w = make_world();
    let page = Browser::force_login(&w.boss).get("/transfers/new/?mode=request").await;
    assert_eq!(routes(&page), [("Склад 1".to_string(), ids(&[&w.shop1, &w.shop2])), ("Склад 2".to_string(), ids(&[&w.shop2]))]);
    assert_eq!(labels(&page, "<select id=\"target\""), ["Магазин 1", "Магазин 2"]);
    // Магазин с двумя складами: сам он единственный получатель и выбран сразу.
    let page = Browser::force_login(&w.shop2_user).get("/transfers/new/?mode=request").await;
    assert_eq!(routes(&page), [("Склад 1".to_string(), ids(&[&w.shop2])), ("Склад 2".to_string(), ids(&[&w.shop2]))]);
    assert_eq!(selected(&page, "<select id=\"target\""), ["Магазин 2"]);

    // Первый запуск: только склад.
    let conn = &mut conn();
    let p = prefix();
    let company = create_company(conn, &format!("Первый запуск {p}"));
    let warehouse = create_location(conn, &company, "warehouse", "Склад");
    let boss = Browser::force_login(&create_user(conn, &format!("{p}_first"), &company, "company", None));
    let empty = "Нужны хотя бы один склад и один подключённый к нему магазин.";
    let page = boss.get("/transfers/new/?mode=ship").await;
    assert!(page.contains(empty) && !page.contains("<select id=\"source\""), "{}", page.text);
    // Магазин есть, но не подключён к складу.
    let store = create_location(conn, &company, "store", "Магазин");
    for mode in ["ship", "request"] {
        let page = boss.get(&format!("/transfers/new/?mode={mode}")).await;
        assert!(page.contains(empty) && !page.contains("<select id=\"source\""), "{mode}: {}", page.text);
    }
    // Подключили: заявка выбирает единственную пару сама.
    link(conn, &store, &warehouse);
    let page = boss.get("/transfers/new/?mode=request").await;
    assert_eq!(routes(&page), [("Склад".to_string(), ids(&[&store]))]);
    assert_eq!(selected(&page, "<select id=\"source\""), ["Склад"]);
    assert_eq!(selected(&page, "<select id=\"target\""), ["Магазин"]);
    let page = boss.get("/transfers/new/?mode=ship").await;
    assert_eq!(routes(&page), [("Магазин".to_string(), ids(&[&warehouse])), ("Склад".to_string(), ids(&[&store]))]);
    assert!(selected(&page, "<select id=\"source\"").is_empty() && selected(&page, "<select id=\"target\"").is_empty());
}

/// Кнопка «Остатки» на карточке закрытого места показывает его остаток, а неизвестное место —
/// пустую таблицу, а не остатки всех мест.
#[tokio::test]
async fn stock_keeps_the_chosen_place() {
    let w = make_world();
    fill(&w);
    let conn = &mut conn();
    let shipment = stock::create_shipment(conn, &w.wh1_user, &w.wh1, &w.shop2, &json!([line(&w.tea, "5", None)]), "").unwrap();
    stock::receive_transfer(conn, &w.shop2_user, shipment.id, None).unwrap();
    close(&w.shop2);
    let boss = Browser::force_login(&w.boss);
    let card = boss.get(&format!("/places/{}/", w.shop2.id)).await;
    assert!(card.contains(&format!("<a class=\"btn\" href=\"/stock/?place={}\">Остатки</a>", w.shop2.id)));
    let page = boss.get(&format!("/stock/?place={}", w.shop2.id)).await;
    assert_eq!(page.status, 200);
    assert_eq!(columns(&page), ["Магазин 2"]);
    assert!(page.contains("<td class=\"num edge\">5</td>"), "{}", page.text);
    assert_eq!(selected(&page, "<select name=\"place\""), ["Магазин 2 (закрыт)"]);
    // Без выбора закрытого места нет ни в столбцах, ни в списке.
    let page = boss.get("/stock/").await;
    assert_eq!(columns(&page), ["Всего", "Склад 1", "Склад 2", "Магазин 1"]);
    assert_eq!(labels(&page, "<select name=\"place\""), ["Склад 1", "Склад 2", "Магазин 1"]);
    assert_eq!(columns(&boss.get(&format!("/stock/?place={}", w.shop1.id)).await), ["Магазин 1"]);
    // Чужое и неизвестное место: пусто и сказано почему.
    let other = make_world();
    for place in [other.wh1.id, 999_999_999] {
        let page = boss.get(&format!("/stock/?place={place}")).await;
        assert!(columns(&page).is_empty(), "{place}");
        assert!(page.contains("Такого склада или магазина нет.") && page.contains("Сбросить фильтры"), "{}", page.text);
    }
    // Магазин не видит склад, к которому не подключён.
    let page = Browser::force_login(&w.shop1_user).get(&format!("/stock/?place={}", w.wh2.id)).await;
    assert!(columns(&page).is_empty() && page.contains("Такого склада или магазина нет."));
}

/// Фильтр перемещений по месту: в списке все, с кем были документы, а числа вкладок — с фильтром.
#[tokio::test]
async fn transfers_filter_lists_every_counterpart() {
    let w = make_world();
    fill(&w);
    let conn = &mut conn();
    stock::create_shipment(conn, &w.wh1_user, &w.wh1, &w.wh2, &json!([line(&w.tea, "3", None)]), "").unwrap();
    stock::request_transfer(conn, &w.shop2_user, &w.shop2, &w.wh2, &json!([line(&w.tea, "1", None)]), "", None).unwrap();
    let select = "<select name=\"place\"";
    let wh1 = Browser::force_login(&w.wh1_user);
    assert_eq!(labels(&wh1.get("/transfers/").await, select), ["Магазин 1", "Магазин 2", "Склад 1", "Склад 2"]);
    let page = wh1.get(&format!("/transfers/?place={}", w.wh2.id)).await;
    assert_eq!(selected(&page, select), ["Склад 2"]);
    // У склада 2 всего один магазин, но документы и со складом 1: есть что выбирать.
    let page = Browser::force_login(&w.wh2_user).get("/transfers/").await;
    assert_eq!(labels(&page, select), ["Магазин 2", "Склад 1", "Склад 2"]);
    // Вкладки считают только документы выбранного места.
    let boss = Browser::force_login(&w.boss);
    let waiting = "Ждёт отгрузки <span class=\"muted\">1</span>";
    let moving = "В пути <span class=\"muted\">1</span>";
    let page = boss.get("/transfers/").await;
    assert!(page.contains(waiting) && page.contains(moving));
    let page = boss.get(&format!("/transfers/?place={}", w.shop1.id)).await;
    assert!(!page.contains(waiting) && !page.contains(moving), "{}", page.text);
    let page = boss.get(&format!("/transfers/?place={}", w.shop2.id)).await;
    assert!(page.contains(waiting) && !page.contains(moving));
    // Закрытое место со старыми документами остаётся в списке с пометкой.
    close(&w.wh2);
    assert_eq!(labels(&wh1.get("/transfers/").await, select), ["Магазин 1", "Магазин 2", "Склад 1", "Склад 2 (закрыт)"]);
}

/// Документ обработали с другого входа, пока страница была открыта: кнопка возвращает на
/// документ с причиной, а не на «Страница не найдена».
#[tokio::test]
async fn stale_transfer_button_explains_itself() {
    let d = docs();
    let w = &d.w;
    let path = format!("/transfers/{}/", d.request_doc.id);
    let item: i64 = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(d.request_doc.id))
        .select(stock_transferitem::id)
        .first(&mut conn())
        .unwrap();
    let field = format!("qty_{item}");
    let (boss, wh, shop) =
        (Browser::force_login(&w.boss), Browser::force_login(&w.wh1_user), Browser::force_login(&w.shop1_user));
    assert!(boss.get(&path).await.contains("name=\"action\" value=\"ship\""));
    assert_eq!(wh.post(&path, &[("action", "ship"), (&field, "5")]).await.status, 302);
    let note = |status: &str| format!("<p class=\"note error\" role=\"status\">Документ уже обработан: {status}.</p>");
    for action in ["ship", "reject"] {
        let page = boss.post(&path, &[("action", action), (&field, "5"), ("reason", "")]).await;
        assert_eq!((page.status, page.location.as_deref()), (302, Some(path.as_str())), "{action}");
        assert!(boss.get(&path).await.contains(&note("в пути")), "{action}");
    }
    assert_eq!(shop.post(&path, &[("action", "receive"), (&field, "5")]).await.status, 302);
    for action in ["receive", "cancel"] {
        let page = boss.post(&path, &[("action", action), (&field, "5")]).await;
        assert_eq!((page.status, page.location.as_deref()), (302, Some(path.as_str())), "{action}");
        assert!(boss.get(&path).await.contains(&note("принято")), "{action}");
    }
    // Остатки не тронуты повторными нажатиями.
    assert_eq!(qty(&w.shop1, &w.tea), common::d("3"));
    // Чужая сторона, неизвестное действие и чужая компания — как раньше, 404.
    assert_eq!(shop.post(&path, &[("action", "ship")]).await.status, 404);
    assert_eq!(boss.post(&path, &[("action", "nonsense")]).await.status, 404);
    assert_eq!(Browser::force_login(&make_world().boss).post(&path, &[("action", "cancel")]).await.status, 404);
    // Действие, которого у ждущей заявки не бывает, тоже 404.
    let fresh =
        stock::request_transfer(&mut conn(), &w.shop1_user, &w.shop1, &w.wh1, &json!([line(&w.tea, "1", None)]), "", None)
            .unwrap();
    assert_eq!(boss.post(&format!("/transfers/{}/", fresh.id), &[("action", "receive")]).await.status, 404);
}

/// Связь с закрытым местом видна как закрытая, а магазин узнаёт настоящую причину пустой формы.
#[tokio::test]
async fn closed_partner_is_named_and_marked() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    // Закрываем склад 1 с его карточки, связи остаются.
    let card = format!("/places/{}/", w.wh1.id);
    let (shop1, shop2) = (w.shop1.id.to_string(), w.shop2.id.to_string());
    let page = boss.post(&card, &[("form", "place"), ("name", "Склад 1"), ("links", &shop1), ("links", &shop2)]).await;
    assert_eq!(page.status, 302, "{}", page.text);
    let closed = "Склад «Склад 1» закрыт. Попросите компанию открыть его или подключить вас к другому складу.";
    let shop = Browser::force_login(&w.shop1_user);
    for mode in ["request", "ship"] {
        let page = shop.get(&format!("/transfers/new/?mode={mode}")).await;
        assert!(page.contains(closed), "{mode}: {}", page.text);
        assert!(!page.contains("Компания ещё не подключила вас"), "{mode}");
    }
    // Магазину 2 остаётся работающий склад 2.
    let page = Browser::force_login(&w.shop2_user).get("/transfers/new/?mode=request").await;
    assert_eq!(routes(&page), [("Склад 2".to_string(), ids(&[&w.shop2]))]);
    // Таблица мест и галочки связей.
    let page = boss.get("/places/").await;
    assert!(page.contains("<td>Склад 1 (закрыт)</td>"), "{}", page.text);
    assert!(page.contains("<td>Склад 1 (закрыт), Склад 2</td>"));
    let page = boss.get(&format!("/places/{}/", w.shop1.id)).await;
    assert!(
        page.contains(&format!("value=\"{}\" id=\"id_links_0\" checked>\n Склад 1 (закрыт)</label>", w.wh1.id)),
        "{}",
        page.text
    );
    assert!(page.contains(&format!("value=\"{}\" id=\"id_links_1\">\n Склад 2</label>", w.wh2.id)));
    // Связь с закрытым складом сохраняется, пока галочка стоит.
    let wh1 = w.wh1.id.to_string();
    let detail = format!("/places/{}/", w.shop1.id);
    let page = boss.post(&detail, &[("form", "place"), ("name", "Магазин 1"), ("links", &wh1), ("is_active", "on")]).await;
    assert_eq!(page.status, 302, "{}", page.text);
    let linked: Vec<i64> = companies_location_warehouses::table
        .filter(companies_location_warehouses::from_location_id.eq(w.shop1.id))
        .select(companies_location_warehouses::to_location_id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(linked, [w.wh1.id]);
    // Новый магазин к закрытому складу не подключить.
    let page = boss.get("/places/new/store/").await;
    assert!(page.contains("Склад 2</label>") && !page.contains("Склад 1"), "{}", page.text);
    // Склад, у которого закрыты все магазины, а других складов нет.
    let v = make_world();
    for place in [&v.shop1, &v.shop2, &v.wh2] {
        close(place);
    }
    let page = Browser::force_login(&v.wh1_user).get("/transfers/new/?mode=ship").await;
    assert!(
        page.contains(
            "Магазины «Магазин 1», «Магазин 2» закрыты. Попросите компанию открыть их или подключить к вам другой магазин."
        ),
        "{}",
        page.text
    );
}

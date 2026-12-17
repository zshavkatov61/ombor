//! Кабинет: перенос backend/tests/test_web.py и проверка всех страниц по ролям.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use common::*;
use diesel::prelude::*;
use ombor::models::{Location, Product, Transfer, User, transfer_status};
use ombor::schema::*;
use support::*;

/// Страницы и роли, которым они открываются (c — компания, w — склад, s — магазин),
/// и код ответа остальным, как отвечал Django.
fn pages(d: &Docs) -> Vec<(String, &'static str, u16)> {
    let w = &d.w;
    vec![
        ("/".into(), "cws", 0),
        ("/stock/".into(), "cws", 0),
        ("/goods/".into(), "cws", 0),
        ("/goods/?format=csv".into(), "cws", 0),
        ("/lookup/?q=чай".into(), "cws", 0),
        ("/transfers/".into(), "cws", 0),
        ("/transfers/new/?mode=ship".into(), "cws", 0),
        ("/transfers/new/?mode=request".into(), "cs", 404),
        (format!("/transfers/{}/", d.request_doc.id), "cws", 0),
        (format!("/transfers/{}/", d.shipment.id), "cws", 0),
        ("/adjustments/".into(), "cws", 0),
        ("/adjustments/new/count/".into(), "cws", 0),
        ("/adjustments/new/writeoff/".into(), "cws", 0),
        (format!("/adjustments/{}/", d.count.id), "cw", 404),
        ("/products/".into(), "cw", 403),
        ("/products/new/".into(), "cw", 403),
        (format!("/products/{}/", w.tea.id), "cw", 403),
        ("/receipts/".into(), "cw", 403),
        ("/receipts/new/".into(), "cw", 403),
        (format!("/receipts/{}/", d.receipt.id), "cw", 403),
        ("/sales/".into(), "cs", 403),
        (format!("/sales/{}/", d.sale.id), "cs", 403),
        ("/places/".into(), "c", 403),
        ("/places/new/store/".into(), "c", 403),
        (format!("/places/{}/", w.shop1.id), "c", 403),
        (format!("/places/users/{}/password/", w.shop1_user.id), "c", 403),
        ("/sessions/".into(), "cws", 0),
        ("/sessions/?place=company&kind=web".into(), "cws", 0),
    ]
}

#[tokio::test]
async fn every_page_by_role() {
    let d = docs();
    let w = &d.w;
    for (role, user) in [("c", &w.boss), ("w", &w.wh1_user), ("s", &w.shop1_user)] {
        let browser = Browser::force_login(user);
        for (path, roles, denied) in pages(&d) {
            let page = browser.get(&path).await;
            if roles.contains(role) {
                assert_eq!(page.status, 200, "{role} {path}: {}", page.text);
            } else {
                assert_eq!(page.status, denied, "{role} {path}");
                assert!(page.content_type.starts_with("text/html"), "{role} {path}");
            }
        }
    }
}

#[tokio::test]
async fn other_company_sees_nothing() {
    let d = docs();
    let other = make_world();
    let browser = Browser::force_login(&other.boss);
    for (path, _, _) in pages(&d) {
        if path.chars().any(|c| c.is_ascii_digit()) {
            assert_eq!(browser.get(&path).await.status, 404, "{path}");
        }
    }
    let sales = browser.get("/sales/").await;
    assert!(!sales.contains("15 000") && !sales.contains("15\u{a0}000") && !sales.contains("30\u{a0}000"));
}

#[tokio::test]
async fn neighbour_store_cannot_open_documents() {
    let d = docs();
    let browser = Browser::force_login(&d.w.shop2_user);
    assert_eq!(browser.get(&format!("/transfers/{}/", d.request_doc.id)).await.status, 404);
    assert_eq!(browser.get(&format!("/sales/{}/", d.sale.id)).await.status, 404);
}

#[tokio::test]
async fn store_does_not_see_purchase_price() {
    let d = docs();
    let data = json_of(&Browser::force_login(&d.w.shop1_user).get("/lookup/?q=Чай").await);
    assert_eq!(data["products"][0]["cost"], "");
    let data = json_of(&Browser::force_login(&d.w.boss).get("/lookup/?q=Чай").await);
    assert_eq!(data["products"][0]["cost"], "10000");
}

#[tokio::test]
async fn anonymous_goes_to_login() {
    let browser = Browser::new();
    let page = browser.get("/stock/").await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/login/?next=/stock/")));
    assert_eq!(browser.get("/login/?next=/stock/").await.status, 200);
    let page = browser.get("/stock/?a=1").await;
    assert_eq!(page.location.as_deref(), Some("/login/?next=/stock/%3Fa%3D1"));
}

#[tokio::test]
async fn signup_to_first_receipt() {
    let p = prefix();
    let company_name = format!("Новая {p}");
    let username = format!("{p}_yangi");
    let c = Browser::new();
    let page = c
        .post(
            "/signup/",
            &[("company", &company_name), ("phone", "+998"), ("username", &username), ("password", "Juda-maxfiy-9")],
        )
        .await;
    // Заявка: компания и вход созданы, но работать можно только после одобрения администратором.
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/signup/sent/")));
    assert!(c.get("/signup/sent/").await.contains("Заявка отправлена"));
    assert_eq!(c.get("/").await.location.as_deref(), Some("/login/?next=/"));
    let conn = &mut conn();
    let (company_id, approved): (i64, bool) = companies_company::table
        .filter(companies_company::name.eq(&company_name))
        .select((companies_company::id, companies_company::is_approved))
        .first(conn)
        .unwrap();
    assert!(!approved);
    let login = [("username", username.as_str()), ("password", "Juda-maxfiy-9")];
    let page = c.post("/login/", &login).await;
    assert_eq!(page.status, 200);
    assert!(page.contains("Заявка компании ещё на проверке."), "{}", page.text);
    approve_company_of(&username);
    assert_eq!(c.post("/login/", &login).await.location.as_deref(), Some("/"));
    c.post("/places/new/warehouse/", &[("name", "Склад")]).await;
    let warehouse: Location = companies_location::table
        .filter(companies_location::company_id.eq(company_id))
        .select(Location::as_select())
        .first(conn)
        .unwrap();
    let wid = warehouse.id.to_string();
    c.post("/places/new/store/", &[("name", "Магазин"), ("links", &wid)]).await;
    let store: Location = companies_location::table
        .filter(companies_location::company_id.eq(company_id))
        .filter(companies_location::kind.eq("store"))
        .select(Location::as_select())
        .first(conn)
        .unwrap();
    let linked: Vec<i64> = companies_location_warehouses::table
        .filter(companies_location_warehouses::from_location_id.eq(store.id))
        .select(companies_location_warehouses::to_location_id)
        .load(conn)
        .unwrap();
    assert_eq!(linked, vec![warehouse.id]);
    let seller = format!("{p}_ali_k");
    c.post(
        &format!("/places/{}/", store.id),
        &[("form", "account"), ("new-name", "Али"), ("new-username", &seller), ("new-password", "Juda-maxfiy-9")],
    )
    .await;
    let created: User = users_user::table.filter(users_user::username.eq(&seller)).select(User::as_select()).first(conn).unwrap();
    assert_eq!((created.location_id, created.role.as_str(), created.name.as_str()), (Some(store.id), "store", "Али"));
    c.post(
        "/products/new/",
        &[
            ("name", "Нон"),
            ("unit", "pcs"),
            ("sale_price", "4000"),
            ("cost_price", "0"),
            ("min_stock", "0"),
            ("vat_percent", "0"),
            ("barcode_list", "111\n222"),
            ("category_name", "Хлеб"),
        ],
    )
    .await;
    let product: Product = catalog_product::table
        .filter(catalog_product::company_id.eq(company_id))
        .select(Product::as_select())
        .first(conn)
        .unwrap();
    let codes: Vec<String> = catalog_barcode::table
        .filter(catalog_barcode::product_id.eq(product.id))
        .order(catalog_barcode::id)
        .select(catalog_barcode::code)
        .load(conn)
        .unwrap();
    assert_eq!(codes, ["111", "222"]);
    let pid = product.id.to_string();
    let page = c
        .post("/receipts/new/", &[("warehouse", &wid), ("supplier", "Завод"), ("product", &pid), ("qty", "10"), ("cost", "3000")])
        .await;
    assert_eq!(page.status, 302, "{}", page.text);
    assert_eq!(qty(&warehouse, &product), d("10"));
    let cost: rust_decimal::Decimal =
        catalog_product::table.find(product.id).select(catalog_product::cost_price).first(conn).unwrap();
    assert_eq!(cost, d("3000"));
    // Сообщение о приходе показывает страница документа.
    let detail = c.get(page.location.as_deref().unwrap()).await;
    assert!(detail.contains("Приход №1 проведён, товар на складе."), "{}", detail.text);
}

#[tokio::test]
async fn ship_and_receive_through_web() {
    let d = docs();
    let w = &d.w;
    let item: i64 = stock_transferitem::table
        .filter(stock_transferitem::transfer_id.eq(d.request_doc.id))
        .select(stock_transferitem::id)
        .first(&mut conn())
        .unwrap();
    let path = format!("/transfers/{}/", d.request_doc.id);
    let field = format!("qty_{item}");
    assert_eq!(Browser::force_login(&w.shop1_user).post(&path, &[("action", "ship")]).await.status, 404);
    Browser::force_login(&w.wh1_user).post(&path, &[("action", "ship"), (&field, "4")]).await;
    let shop = Browser::force_login(&w.shop1_user);
    shop.post(&path, &[("action", "receive"), (&field, "3")]).await;
    let transfer: Transfer =
        stock_transfer::table.find(d.request_doc.id).select(Transfer::as_select()).first(&mut conn()).unwrap();
    assert_eq!(transfer.status, transfer_status::RECEIVED);
    assert_eq!(qty(&w.shop1, &w.tea), common::d("1")); // минус 2 проданных
    // Принятое меньше без отметки — недостача, по ней решает склад.
    assert!(shop.get(&path).await.contains("Недостача −1 шт"));
}

#[tokio::test]
async fn error_keeps_lines() {
    let d = docs();
    let w = &d.w;
    let (source, target, tea) = (w.wh1.id.to_string(), w.shop1.id.to_string(), w.tea.id.to_string());
    let page = Browser::force_login(&w.wh1_user)
        .post("/transfers/new/?mode=ship", &[("source", &source), ("target", &target), ("product", &tea), ("qty", "9999")])
        .await;
    assert_eq!(page.status, 200);
    assert!(page.contains("а нужно 9999"), "{}", page.text);
    assert!(page.contains(&format!("\"product\": \"{tea}\"")), "{}", page.text);
}

#[tokio::test]
async fn duplicate_names_and_barcodes_are_reported() {
    let d = docs();
    let c = Browser::force_login(&d.w.boss);
    assert!(c.post("/places/new/store/", &[("name", "Магазин 1")]).await.contains("уже есть"));
    let page = c
        .post(
            "/products/new/",
            &[
                ("name", "Копия"),
                ("unit", "pcs"),
                ("sale_price", "1"),
                ("cost_price", "0"),
                ("min_stock", "0"),
                ("vat_percent", "0"),
                ("barcode_list", "4780000000017"),
            ],
        )
        .await;
    assert!(page.contains("уже у товара «Чай»"), "{}", page.text);
}

#[tokio::test]
async fn closing_place_blocks_its_account() {
    let d = docs();
    diesel::update(companies_location::table.find(d.w.shop1.id))
        .set(companies_location::is_active.eq(false))
        .execute(&mut conn())
        .unwrap();
    let page = Browser::force_login(&d.w.shop1_user).get("/").await;
    assert_eq!(page.status, 403);
    assert!(page.contains("Доступ приостановлен."));
}

#[tokio::test]
async fn csv_does_not_run_formulas() {
    let d = docs();
    create_product(&mut conn(), &d.w.company, "=1+1", "pcs", "0");
    let text = Browser::force_login(&d.w.boss).get("/goods/?format=csv").await.text;
    assert!(text.contains("'=1+1"));
}

#[tokio::test]
async fn writeoff_needs_reason() {
    let d = docs();
    let w = &d.w;
    let (place, tea) = (w.wh1.id.to_string(), w.tea.id.to_string());
    let page = Browser::force_login(&w.wh1_user)
        .post("/adjustments/new/writeoff/", &[("place", &place), ("product", &tea), ("qty", "1"), ("reason", "")])
        .await;
    assert!(page.contains("Укажите причину списания."));
    let writeoffs: i64 = stock_adjustment::table
        .filter(stock_adjustment::company_id.eq(w.company.id))
        .filter(stock_adjustment::kind.eq("writeoff"))
        .count()
        .get_result(&mut conn())
        .unwrap();
    assert_eq!(writeoffs, 0);
}

/// Вход выдаёт новый токен CSRF (rotate_token в Django): подложенный до входа больше не подходит.
#[tokio::test]
async fn login_rotates_the_csrf_token() {
    let w = make_world();
    let browser = Browser::new();
    let before = browser.csrf_now();
    let page = browser.post("/login/", &[("username", &w.boss.username), ("password", PASSWORD)]).await;
    assert_eq!(page.status, 302, "{}", page.text);
    let after = browser.csrf_now();
    assert_ne!(before, after);
    let stale = browser.post_raw("/logout/", &[("csrfmiddlewaretoken", before.as_str())]).await;
    assert_eq!(stale.status, 403);
    let fresh = browser.post("/logout/", &[]).await;
    assert_eq!(fresh.status, 302);
}

//! Демо-компания (seed_demo): создаётся один раз, только в dev, и сразу работает в кабинете.
//! Отдельный файл: логины demo_* общие на всю базу.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use common::*;
use diesel::prelude::*;
use ombor::error::AppError;
use ombor::schema::*;
use support::*;

#[tokio::test]
async fn seed_demo_builds_a_working_company() {
    // SAFETY: в этом файле один тест, окружение больше никто не читает и не меняет.
    unsafe { std::env::set_var("ENVIRONMENT", "prod") };
    let refused = conn().transaction(|conn| ombor::cabinet::seed::seed_demo(conn));
    assert!(
        matches!(&refused, Err(AppError::Op(text)) if text == "Пароли демо-компании известны всем, поэтому только при ENVIRONMENT=dev.")
    );
    // SAFETY: см. выше.
    unsafe { std::env::set_var("ENVIRONMENT", "dev") };
    let note = server().db.tx(ombor::cabinet::seed::seed_demo).await.unwrap();
    assert_eq!(note, "Готово. Входы: demo_boss, demo_sklad, demo_sklad2, demo_shop1..3. Пароль: Demo-2026");
    let again = server().db.tx(ombor::cabinet::seed::seed_demo).await;
    assert!(matches!(&again, Err(AppError::Op(text)) if text == "Демо-компания уже есть."));

    let conn = &mut conn();
    let company: i64 = companies_company::table
        .filter(companies_company::name.eq("Демо Савдо"))
        .select(companies_company::id)
        .first(conn)
        .unwrap();
    let places: i64 =
        companies_location::table.filter(companies_location::company_id.eq(company)).count().get_result(conn).unwrap();
    let users: i64 = users_user::table.filter(users_user::company_id.eq(company)).count().get_result(conn).unwrap();
    let products: i64 = catalog_product::table.filter(catalog_product::company_id.eq(company)).count().get_result(conn).unwrap();
    let barcodes: Vec<String> =
        catalog_barcode::table.filter(catalog_barcode::company_id.eq(company)).select(catalog_barcode::code).load(conn).unwrap();
    assert_eq!((places, users, products, barcodes.len()), (5, 6, 14, 14));
    assert!(barcodes.contains(&"2000000000015".to_string()));
    let sales: i64 = sales_sale::table
        .inner_join(companies_location::table)
        .filter(companies_location::company_id.eq(company))
        .count()
        .get_result(conn)
        .unwrap();
    assert!(sales >= 3 * 30 * 3, "продажи за 30 дней в трёх магазинах: {sales}");
    let statuses: Vec<String> = stock_transfer::table
        .filter(stock_transfer::company_id.eq(company))
        .order(stock_transfer::id)
        .select(stock_transfer::status)
        .load(conn)
        .unwrap();
    assert_eq!(statuses, ["received", "received", "received", "requested", "requested", "shipped"]);
    assert!(journal_matches_stock());

    let boss = Browser::new();
    let page = boss.post("/login/", &[("username", "demo_boss"), ("password", "Demo-2026")]).await;
    assert_eq!(page.status, 302);
    let home = boss.get("/").await;
    assert_eq!(home.status, 200);
    assert!(home.contains("Демо Савдо") && home.contains("Магазин Чиланзар"));
}

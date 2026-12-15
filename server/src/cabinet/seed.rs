//! Демо-компания для разработки (seed_demo в Django): склады, магазины, товары, продажи за 30 дней.
//!
//! Пароли демо-входов известны всем, поэтому команда работает только при ENVIRONMENT=dev.
//! Случайные количества берутся из своего генератора с тем же зерном 7: состав данных тот же,
//! что у Django, сами числа другие.

use chrono::TimeDelta;
use diesel::prelude::*;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::entry::create_user;
use crate::domain::{sales, stock};
use crate::error::{AppError, AppResult};
use crate::events;
use crate::models::{Company, Device, Location, Product, Supplier, User, role, unit};
use crate::schema::{
    catalog_barcode, catalog_category, catalog_product, companies_company, companies_device, companies_location,
    companies_location_warehouses as links, stock_supplier, users_user,
};
use crate::{num, time};

const PASSWORD: &str = "Demo-2026";

/// (категория, название, единица, закупка, продажа)
const GOODS: &[(&str, &str, &str, i64, i64)] = &[
    ("Бакалея", "Рис лазер", "kg", 18000, 22000),
    ("Бакалея", "Сахар", "kg", 11500, 13500),
    ("Бакалея", "Мука высший сорт, 5 кг", "pcs", 31000, 38000),
    ("Бакалея", "Масло подсолнечное, 1 л", "pcs", 17500, 21000),
    ("Чай и кофе", "Чай зелёный №95, 100 г", "pcs", 9000, 13000),
    ("Чай и кофе", "Чай чёрный, 250 г", "pcs", 21000, 28000),
    ("Чай и кофе", "Кофе растворимый, 95 г", "pcs", 42000, 54000),
    ("Напитки", "Вода без газа, 1,5 л", "pcs", 2500, 4000),
    ("Напитки", "Сок яблочный, 1 л", "pcs", 11000, 15000),
    ("Молочное", "Молоко 3,2%, 1 л", "pcs", 10500, 13500),
    ("Молочное", "Сыр голландский", "kg", 78000, 96000),
    ("Для дома", "Мыло хозяйственное", "pcs", 4500, 7000),
    ("Для дома", "Порошок стиральный, 3 кг", "pcs", 48000, 62000),
    ("Для дома", "Салфетки бумажные, 100 шт", "pack", 5000, 8000),
];

/// Контрольная цифра EAN-13 для 12 цифр.
fn ean_check(body: &str) -> u32 {
    let sum: u32 = body.chars().enumerate().map(|(n, c)| c.to_digit(10).unwrap_or(0) * if n % 2 == 1 { 3 } else { 1 }).sum();
    (10 - sum % 10) % 10
}

fn place(conn: &mut PgConnection, company: &Company, kind: &str, name: &str, address: &str) -> AppResult<Location> {
    Ok(diesel::insert_into(companies_location::table)
        .values((
            companies_location::company_id.eq(company.id),
            companies_location::kind.eq(kind),
            companies_location::name.eq(name),
            companies_location::address.eq(address),
            companies_location::phone.eq(""),
            companies_location::is_active.eq(true),
            companies_location::created_at.eq(time::now()),
        ))
        .returning(Location::as_returning())
        .get_result(conn)?)
}

fn link(conn: &mut PgConnection, store: &Location, warehouses: &[&Location]) -> AppResult<()> {
    for warehouse in warehouses {
        diesel::insert_into(links::table)
            .values((links::from_location_id.eq(store.id), links::to_location_id.eq(warehouse.id)))
            .execute(conn)?;
    }
    Ok(())
}

fn category(conn: &mut PgConnection, company: &Company, name: &str) -> AppResult<i64> {
    diesel::insert_into(catalog_category::table)
        .values((catalog_category::company_id.eq(company.id), catalog_category::name.eq(name)))
        .on_conflict_do_nothing()
        .execute(conn)?;
    Ok(catalog_category::table
        .filter(catalog_category::company_id.eq(company.id))
        .filter(catalog_category::name.eq(name))
        .select(catalog_category::id)
        .first(conn)?)
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Чек: строки из 1–3 случайных товаров, сумма до целых сумов, но не больше точной.
fn sale_items(rnd: &mut StdRng, products: &[Product]) -> (Vec<Value>, Decimal) {
    let count = rnd.random_range(1..4).min(products.len());
    let mut picked: Vec<usize> = Vec::new();
    while picked.len() < count {
        let index = rnd.random_range(0..products.len());
        if !picked.contains(&index) {
            picked.push(index);
        }
    }
    let mut items = Vec::new();
    let mut total = Decimal::ZERO;
    for index in picked {
        let product = &products[index];
        let qty = if product.unit == unit::KG {
            Decimal::from(rnd.random_range(300..2500)) / Decimal::from(1000)
        } else {
            Decimal::from(rnd.random_range(1..4))
        };
        let price = product.sale_price.normalize();
        let exact = price * qty;
        let line = num::quantize(exact, 0).min(num::quantize(exact, 2));
        total += line;
        items.push(json!({
            "product": product.id,
            "qty": qty.to_string(),
            "price": price.to_string(),
            "total": line.to_string(),
        }));
    }
    (items, total)
}

/// Создаёт демо-компанию. Возвращает текст для терминала.
pub fn seed_demo(conn: &mut PgConnection) -> AppResult<String> {
    // Без ENVIRONMENT это prod, как в config.rs и в Django (DEBUG только при dev).
    let environment = std::env::var("ENVIRONMENT").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| "prod".into());
    if environment != "dev" {
        return Err(AppError::op("Пароли демо-компании известны всем, поэтому только при ENVIRONMENT=dev."));
    }
    let exists: bool =
        diesel::select(diesel::dsl::exists(users_user::table.filter(users_user::username.eq("demo_boss")))).get_result(conn)?;
    if exists {
        return Err(AppError::op("Демо-компания уже есть."));
    }
    let mut rnd = StdRng::seed_from_u64(7);
    let company: Company = diesel::insert_into(companies_company::table)
        .values((
            companies_company::name.eq("Демо Савдо"),
            companies_company::tin.eq(""),
            companies_company::phone.eq("+998 90 000 00 00"),
            companies_company::is_active.eq(true),
            companies_company::created_at.eq(time::now()),
        ))
        .returning(Company::as_returning())
        .get_result(conn)?;
    let main = place(conn, &company, "warehouse", "Главный склад", "Сергели")?;
    let north = place(conn, &company, "warehouse", "Склад Юнусабад", "Юнусабад")?;
    let shops = [
        place(conn, &company, "store", "Магазин Чиланзар", "Чиланзар, 9 квартал")?,
        place(conn, &company, "store", "Магазин Чорсу", "Чорсу")?,
        place(conn, &company, "store", "Магазин Юнусабад", "Юнусабад, 4 квартал")?,
    ];
    link(conn, &shops[0], &[&main])?;
    link(conn, &shops[1], &[&main, &north])?;
    link(conn, &shops[2], &[&north])?;

    let boss = create_user(conn, "demo_boss", PASSWORD, "Директор", company.id, None)?;
    create_user(conn, "demo_sklad", PASSWORD, "Кладовщик", company.id, Some((main.id, role::WAREHOUSE)))?;
    create_user(conn, "demo_sklad2", PASSWORD, "Кладовщик", company.id, Some((north.id, role::WAREHOUSE)))?;
    let mut sellers: Vec<User> = Vec::new();
    for (i, shop) in shops.iter().enumerate() {
        sellers.push(create_user(
            conn,
            &format!("demo_shop{}", i + 1),
            PASSWORD,
            "Кассир",
            company.id,
            Some((shop.id, role::STORE)),
        )?);
    }

    let mut products: Vec<Product> = Vec::new();
    for (i, (group, name, unit_code, cost, price)) in GOODS.iter().enumerate() {
        let number = i + 1;
        let category_id = category(conn, &company, group)?;
        let now = time::now();
        let product: Product = diesel::insert_into(catalog_product::table)
            .values((
                catalog_product::company_id.eq(company.id),
                catalog_product::category_id.eq(Some(category_id)),
                catalog_product::name.eq(name),
                catalog_product::sku.eq(format!("D-{number:03}")),
                catalog_product::unit.eq(unit_code),
                catalog_product::sale_price.eq(num::quantize(Decimal::from(*price), 2)),
                catalog_product::cost_price.eq(num::quantize(Decimal::from(*cost), 2)),
                catalog_product::min_stock.eq(num::quantize(Decimal::from(10), 3)),
                catalog_product::mxik.eq(""),
                catalog_product::package_code.eq(""),
                catalog_product::vat_percent.eq(0i16),
                catalog_product::is_marked.eq(false),
                catalog_product::is_active.eq(true),
                catalog_product::created_at.eq(now),
                catalog_product::updated_at.eq(now),
            ))
            .returning(Product::as_returning())
            .get_result(conn)?;
        // Префикс 2 отведён для внутренних кодов магазина.
        let body = format!("20000000{number:04}");
        diesel::insert_into(catalog_barcode::table)
            .values((
                catalog_barcode::company_id.eq(company.id),
                catalog_barcode::product_id.eq(product.id),
                catalog_barcode::code.eq(format!("{body}{}", ean_check(&body))),
            ))
            .execute(conn)?;
        events::notify_catalog(conn, company.id)?;
        products.push(product);
    }

    let supplier: Supplier = diesel::insert_into(stock_supplier::table)
        .values((
            stock_supplier::company_id.eq(company.id),
            stock_supplier::name.eq("Оптовый поставщик"),
            stock_supplier::phone.eq(""),
        ))
        .returning(Supplier::as_returning())
        .get_result(conn)?;
    for warehouse in [&main, &north] {
        let lines: Vec<Value> = products
            .iter()
            .map(|p| json!({"product": p.id, "qty": rnd.random_range(400..700), "cost": p.cost_price.normalize().to_string()}))
            .collect();
        stock::create_receipt(conn, &boss, warehouse, &Value::Array(lines), Some(&supplier), "", None)?;
    }
    for (shop, seller) in shops.iter().zip(&sellers) {
        // Первый по id подключённый склад.
        let source = if shop.id == shops[2].id { &north } else { &main };
        let lines: Vec<Value> = products.iter().map(|p| json!({"product": p.id, "qty": rnd.random_range(90..170)})).collect();
        let sent = stock::create_shipment(conn, &boss, source, shop, &Value::Array(lines), "")?;
        stock::receive_transfer(conn, seller, sent.id, None)?;
    }

    let now = time::now();
    for (shop, seller) in shops.iter().zip(&sellers) {
        let device: Device = diesel::insert_into(companies_device::table)
            .values((
                companies_device::uuid.eq(Uuid::new_v4()),
                companies_device::location_id.eq(shop.id),
                companies_device::name.eq("Касса 1"),
                companies_device::is_active.eq(true),
                companies_device::app_version.eq(""),
                companies_device::last_seen.eq(Some(now)),
                companies_device::created_at.eq(now),
            ))
            .returning(Device::as_returning())
            .get_result(conn)?;
        let mut number = 0;
        for back in (0..30).rev() {
            let day = now - TimeDelta::days(back);
            let shift = json!({
                "uuid": Uuid::new_v4().to_string(),
                "number": 30 - back,
                "opened_at": time::isoformat(day - TimeDelta::hours(3)),
            });
            sales::save_shift(conn, &device, seller, &map(shift.clone()))?;
            for n in 0..rnd.random_range(3..9) {
                number += 1;
                let (items, total) = sale_items(&mut rnd, &products);
                let cash = if rnd.random::<f64>() < 0.6 { total } else { Decimal::ZERO };
                let sale = json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "shift": shift["uuid"],
                    "kind": "sale",
                    "number": number,
                    "sold_at": time::isoformat(day - TimeDelta::minutes(15 * n)),
                    "total": total.to_string(),
                    "paid_cash": cash.to_string(),
                    "paid_card": (total - cash).to_string(),
                    "items": items,
                });
                sales::save_sale(conn, &device, seller, &map(sale))?;
            }
        }
    }

    let lines = |pairs: &[(usize, i64)]| -> Value {
        Value::Array(pairs.iter().map(|(i, qty)| json!({"product": products[*i].id, "qty": qty})).collect())
    };
    stock::request_transfer(conn, &sellers[0], &shops[0], &main, &lines(&[(4, 40), (7, 120), (9, 60)]), "К выходным", None)?;
    stock::request_transfer(conn, &sellers[1], &shops[1], &north, &lines(&[(0, 25), (12, 15)]), "", None)?;
    let on_way = stock::request_transfer(conn, &sellers[2], &shops[2], &north, &lines(&[(3, 48), (8, 36)]), "", None)?;
    stock::ship_transfer(conn, &boss, on_way.id, None)?;
    stock::create_adjustment(conn, &sellers[0], &shops[0], "count", &lines(&[(6, 4), (10, 3)]), "Пересчёт полок")?;
    Ok(format!("Готово. Входы: demo_boss, demo_sklad, demo_sklad2, demo_shop1..3. Пароль: {PASSWORD}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barcodes_get_ean13_check_digit() {
        // Как в Django: -sum(int(c) * (3 if n % 2 else 1)) % 10.
        assert_eq!(ean_check("200000000001"), 5);
        assert_eq!(ean_check("200000000014"), 5);
        assert_eq!(ean_check("478000000001"), 4);
    }
}

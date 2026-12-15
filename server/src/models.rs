//! Строки таблиц. Таблицы и столбцы те же, что создал Django (schema.rs).
//!
//! Запросы всегда выбирают `Model::as_select()`, поэтому порядок полей не важен.

use chrono::NaiveDate;
use diesel::prelude::*;
use ipnet::IpNet;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::schema::*;
use crate::time::Moment;

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = companies_company, check_for_backend(diesel::pg::Pg))]
pub struct Company {
    pub id: i64,
    pub name: String,
    pub tin: String,
    pub phone: String,
    pub is_active: bool,
    pub created_at: Moment,
}

pub mod place_kind {
    pub const WAREHOUSE: &str = "warehouse";
    pub const STORE: &str = "store";

    pub fn label(kind: &str) -> &'static str {
        match kind {
            WAREHOUSE => "Склад",
            STORE => "Магазин",
            _ => "",
        }
    }
}

/// Склад или магазин.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = companies_location, check_for_backend(diesel::pg::Pg))]
pub struct Location {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub address: String,
    pub phone: String,
    pub is_active: bool,
    pub created_at: Moment,
    pub company_id: i64,
}

impl Location {
    pub fn is_store(&self) -> bool {
        self.kind == place_kind::STORE
    }

    pub fn is_warehouse(&self) -> bool {
        self.kind == place_kind::WAREHOUSE
    }

    /// get_kind_display()
    pub fn kind_label(&self) -> &'static str {
        place_kind::label(&self.kind)
    }
}

/// Компьютер с программой Ombor: касса магазина или рабочее место склада.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = companies_device, check_for_backend(diesel::pg::Pg))]
pub struct Device {
    pub id: i64,
    pub uuid: Uuid,
    pub name: String,
    pub is_active: bool,
    pub app_version: String,
    pub last_seen: Option<Moment>,
    pub created_at: Moment,
    pub location_id: i64,
}

pub mod role {
    pub const COMPANY: &str = "company";
    pub const WAREHOUSE: &str = "warehouse";
    pub const STORE: &str = "store";

    pub fn label(role: &str) -> &'static str {
        match role {
            COMPANY => "Компания",
            WAREHOUSE => "Склад",
            STORE => "Магазин",
            _ => "",
        }
    }
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = users_user, check_for_backend(diesel::pg::Pg))]
pub struct User {
    pub id: i64,
    pub password: String,
    pub last_login: Option<Moment>,
    pub is_superuser: bool,
    pub uid: Uuid,
    pub username: String,
    pub name: String,
    pub date_of_birth: Option<NaiveDate>,
    pub gender: String,
    pub picture: Option<String>,
    pub is_staff: bool,
    pub is_active: bool,
    pub date_joined: Moment,
    pub company_id: Option<i64>,
    pub location_id: Option<i64>,
    pub role: String,
}

impl User {
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.username } else { &self.name }
    }

    pub fn is_company(&self) -> bool {
        self.role == role::COMPANY
    }

    pub fn is_store(&self) -> bool {
        self.role == role::STORE
    }

    pub fn is_warehouse(&self) -> bool {
        self.role == role::WAREHOUSE
    }

    /// str(user) в Django: «username (имя)».
    pub fn repr(&self) -> String {
        if self.name.is_empty() { self.username.clone() } else { format!("{} ({})", self.username, self.name) }
    }
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = users_useremail, check_for_backend(diesel::pg::Pg))]
pub struct UserEmail {
    pub id: i64,
    pub uid: Uuid,
    pub created_at: Moment,
    pub updated_at: Moment,
    pub email: String,
    pub is_verified: bool,
    pub user_id: i64,
}

/// Вход кассира на конкретной кассе. Хранится только хэш токена.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = users_devicetoken, check_for_backend(diesel::pg::Pg))]
pub struct DeviceToken {
    pub id: i64,
    pub token_hash: String,
    pub created_at: Moment,
    pub last_seen: Option<Moment>,
    pub ip: Option<IpNet>,
    pub device_id: i64,
    pub user_id: i64,
}

/// Вход в кабинет из браузера. Висит на строке django_session.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = users_websession, check_for_backend(diesel::pg::Pg))]
pub struct WebSession {
    pub id: i64,
    pub ip: Option<IpNet>,
    pub user_agent: String,
    pub created_at: Moment,
    pub last_seen: Moment,
    pub session_id: String,
    pub user_id: i64,
}

#[derive(Queryable, Selectable, Debug, Clone)]
#[diesel(table_name = django_session, check_for_backend(diesel::pg::Pg))]
pub struct StoredSession {
    pub session_key: String,
    pub session_data: String,
    pub expire_date: Moment,
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = catalog_category, check_for_backend(diesel::pg::Pg))]
pub struct Category {
    pub id: i64,
    pub name: String,
    pub company_id: i64,
}

pub mod unit {
    pub const PCS: &str = "pcs";
    pub const KG: &str = "kg";
    pub const L: &str = "l";
    pub const M: &str = "m";
    pub const M2: &str = "m2";
    pub const PACK: &str = "pack";
    pub const SET: &str = "set";

    /// Порядок как в Product.Unit.
    pub const ALL: &[(&str, &str)] = &[(PCS, "шт"), (KG, "кг"), (L, "л"), (M, "м"), (M2, "м²"), (PACK, "упак"), (SET, "компл")];

    pub fn label(unit: &str) -> &'static str {
        ALL.iter().find(|(code, _)| *code == unit).map(|(_, label)| *label).unwrap_or("")
    }

    /// Штучный товар нельзя продать или отгрузить дробным количеством.
    pub fn whole_only(unit: &str) -> bool {
        matches!(unit, PCS | PACK | SET)
    }

    pub fn is_known(unit: &str) -> bool {
        ALL.iter().any(|(code, _)| *code == unit)
    }
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = catalog_product, check_for_backend(diesel::pg::Pg))]
pub struct Product {
    pub id: i64,
    pub name: String,
    pub sku: String,
    pub unit: String,
    pub sale_price: Decimal,
    pub cost_price: Decimal,
    pub min_stock: Decimal,
    pub mxik: String,
    pub package_code: String,
    pub vat_percent: i16,
    pub is_marked: bool,
    pub is_active: bool,
    pub created_at: Moment,
    pub updated_at: Moment,
    pub category_id: Option<i64>,
    pub company_id: i64,
}

impl Product {
    pub fn whole_only(&self) -> bool {
        unit::whole_only(&self.unit)
    }

    pub fn unit_label(&self) -> &'static str {
        unit::label(&self.unit)
    }
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = catalog_barcode, check_for_backend(diesel::pg::Pg))]
pub struct Barcode {
    pub id: i64,
    pub code: String,
    pub company_id: i64,
    pub product_id: i64,
}

/// Текущий остаток. Меняется только через domain::stock::move_stock.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_stock, check_for_backend(diesel::pg::Pg))]
pub struct Stock {
    pub id: i64,
    pub qty: Decimal,
    pub updated_at: Moment,
    pub location_id: i64,
    pub product_id: i64,
}

pub mod movement_kind {
    pub const RECEIPT: &str = "receipt";
    pub const RECEIPT_CANCEL: &str = "receipt_cancel";
    pub const SHIP: &str = "ship";
    pub const SHIP_CANCEL: &str = "ship_cancel";
    pub const ARRIVE: &str = "arrive";
    pub const SALE: &str = "sale";
    pub const RETURN: &str = "return";
    pub const WRITEOFF: &str = "writeoff";
    pub const COUNT: &str = "count";

    pub const ALL: &[(&str, &str)] = &[
        (RECEIPT, "Приход"),
        (RECEIPT_CANCEL, "Отмена прихода"),
        (SHIP, "Отгрузка"),
        (SHIP_CANCEL, "Отмена отгрузки"),
        (ARRIVE, "Приёмка"),
        (SALE, "Продажа"),
        (RETURN, "Возврат покупателя"),
        (WRITEOFF, "Списание"),
        (COUNT, "Инвентаризация"),
    ];

    pub fn label(kind: &str) -> &'static str {
        ALL.iter().find(|(code, _)| *code == kind).map(|(_, label)| *label).unwrap_or("")
    }
}

/// Журнал движений: только добавление. Сумма delta всегда равна Stock.qty.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_movement, check_for_backend(diesel::pg::Pg))]
pub struct Movement {
    pub id: i64,
    pub kind: String,
    pub delta: Decimal,
    pub balance: Decimal,
    pub doc_id: Option<i64>,
    pub happened_at: Moment,
    pub created_at: Moment,
    pub location_id: i64,
    pub product_id: i64,
    pub user_id: Option<i64>,
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_supplier, check_for_backend(diesel::pg::Pg))]
pub struct Supplier {
    pub id: i64,
    pub name: String,
    pub phone: String,
    pub company_id: i64,
}

/// Приход от поставщика на склад.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_receipt, check_for_backend(diesel::pg::Pg))]
pub struct Receipt {
    pub id: i64,
    pub number: i32,
    pub comment: String,
    pub created_at: Moment,
    pub canceled_at: Option<Moment>,
    pub company_id: i64,
    pub created_by_id: Option<i64>,
    pub warehouse_id: i64,
    pub supplier_id: Option<i64>,
    pub uuid: Option<Uuid>,
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_receiptitem, check_for_backend(diesel::pg::Pg))]
pub struct ReceiptItem {
    pub id: i64,
    pub qty: Decimal,
    pub cost: Decimal,
    pub product_id: i64,
    pub receipt_id: i64,
}

pub mod transfer_status {
    pub const REQUESTED: &str = "requested";
    pub const SHIPPED: &str = "shipped";
    pub const RECEIVED: &str = "received";
    pub const REJECTED: &str = "rejected";
    pub const CANCELED: &str = "canceled";

    pub const ALL: &[(&str, &str)] = &[
        (REQUESTED, "Ждёт отгрузки"),
        (SHIPPED, "В пути"),
        (RECEIVED, "Принято"),
        (REJECTED, "Отклонено"),
        (CANCELED, "Отменено"),
    ];

    pub fn label(status: &str) -> &'static str {
        ALL.iter().find(|(code, _)| *code == status).map(|(_, label)| *label).unwrap_or("")
    }
}

/// Перемещение между местами.
///
/// Заявка магазина:     requested -> shipped -> received
/// Отгрузка без заявки:              shipped -> received
/// Возврат на склад:                 shipped -> received (source = магазин)
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_transfer, check_for_backend(diesel::pg::Pg))]
pub struct Transfer {
    pub id: i64,
    pub number: i32,
    pub uuid: Option<Uuid>,
    pub status: String,
    pub comment: String,
    pub reject_reason: String,
    pub created_at: Moment,
    pub shipped_at: Option<Moment>,
    pub received_at: Option<Moment>,
    pub updated_at: Moment,
    pub company_id: i64,
    pub created_by_id: Option<i64>,
    pub received_by_id: Option<i64>,
    pub shipped_by_id: Option<i64>,
    pub source_id: i64,
    pub target_id: i64,
}

impl Transfer {
    pub fn status_label(&self) -> &'static str {
        transfer_status::label(&self.status)
    }
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_transferitem, check_for_backend(diesel::pg::Pg))]
pub struct TransferItem {
    pub id: i64,
    pub requested_qty: Option<Decimal>,
    pub shipped_qty: Option<Decimal>,
    pub received_qty: Option<Decimal>,
    pub product_id: i64,
    pub transfer_id: i64,
}

impl TransferItem {
    /// Отгрузили, но до получателя не доехало.
    pub fn shortage(&self) -> Decimal {
        match (self.shipped_qty, self.received_qty) {
            (Some(shipped), Some(received)) => shipped - received,
            _ => Decimal::ZERO,
        }
    }
}

pub mod adjustment_kind {
    pub const WRITEOFF: &str = "writeoff";
    pub const COUNT: &str = "count";

    pub fn label(kind: &str) -> &'static str {
        match kind {
            WRITEOFF => "Списание",
            COUNT => "Инвентаризация",
            _ => "",
        }
    }
}

/// Списание или инвентаризация в одном месте.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_adjustment, check_for_backend(diesel::pg::Pg))]
pub struct Adjustment {
    pub id: i64,
    pub number: i32,
    pub kind: String,
    pub reason: String,
    pub created_at: Moment,
    pub company_id: i64,
    pub created_by_id: Option<i64>,
    pub location_id: i64,
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = stock_adjustmentitem, check_for_backend(diesel::pg::Pg))]
pub struct AdjustmentItem {
    pub id: i64,
    pub before: Decimal,
    pub delta: Decimal,
    pub adjustment_id: i64,
    pub product_id: i64,
}

impl AdjustmentItem {
    pub fn after(&self) -> Decimal {
        self.before + self.delta
    }
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = sales_shift, check_for_backend(diesel::pg::Pg))]
pub struct Shift {
    pub id: i64,
    pub uuid: Uuid,
    pub number: i32,
    pub opened_at: Moment,
    pub closed_at: Option<Moment>,
    pub opening_cash: Decimal,
    pub closing_cash: Option<Decimal>,
    pub cashier_id: Option<i64>,
    pub device_id: i64,
    pub store_id: i64,
}

pub mod sale_kind {
    pub const SALE: &str = "sale";
    pub const RETURN: &str = "return";

    pub fn label(kind: &str) -> &'static str {
        match kind {
            SALE => "Продажа",
            RETURN => "Возврат",
            _ => "",
        }
    }
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = sales_sale, check_for_backend(diesel::pg::Pg))]
pub struct Sale {
    pub id: i64,
    pub uuid: Uuid,
    pub kind: String,
    pub number: i32,
    pub total: Decimal,
    pub discount: Decimal,
    pub paid_cash: Decimal,
    pub paid_card: Decimal,
    pub sold_at: Moment,
    pub created_at: Moment,
    pub fiscal_driver: String,
    pub fiscal_terminal: String,
    pub fiscal_number: String,
    pub fiscal_sign: String,
    pub fiscal_url: String,
    pub cashier_id: Option<i64>,
    pub origin_id: Option<i64>,
    pub store_id: i64,
    pub shift_id: i64,
}

#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = sales_saleitem, check_for_backend(diesel::pg::Pg))]
pub struct SaleItem {
    pub id: i64,
    pub name: String,
    pub qty: Decimal,
    pub price: Decimal,
    pub total: Decimal,
    pub cost: Decimal,
    pub mark_code: String,
    pub product_id: i64,
    pub sale_id: i64,
}

/// Версия программы кассы для Windows.
#[derive(Queryable, Selectable, Identifiable, Debug, Clone)]
#[diesel(table_name = releases_kassarelease, check_for_backend(diesel::pg::Pg))]
pub struct KassaRelease {
    pub id: i64,
    pub version: String,
    pub installer: String,
    pub signature: String,
    pub notes: String,
    pub is_published: bool,
    pub created_at: Moment,
}

/// «1.10.0» больше «1.9.3»: версии сравниваются по числам. Неверная версия меньше любой.
pub fn version_key(version: &str) -> Vec<i64> {
    let parts: Result<Vec<i64>, _> = version.split('.').map(|part| part.trim().parse::<i64>()).collect();
    parts.unwrap_or_default()
}

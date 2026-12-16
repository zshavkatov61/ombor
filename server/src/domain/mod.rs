//! Учёт: остатки, документы, продажи, отчёты, права и сессии касс. Общие правила для API кассы
//! и кабинета; перенос stock/services.py, sales/services.py, stock/reports.py,
//! companies/access.py и users/sessions.py.
//!
//! # Как вызывать
//!
//! Все функции синхронные и берут `&mut PgConnection`: из async-кода через
//! `state.db.run(move |conn| ...)` или `state.db.tx(...)`. Функции, которые меняют данные,
//! сами открывают `conn.transaction()` (внутри чужой транзакции это точка сохранения, как
//! @transaction.atomic), поэтому их можно вызывать и по одной, и несколько в общей транзакции.
//! События кассам (pg_notify) уходят после фиксации, при откате не уходят.
//!
//! Ошибки: `AppError::Op(текст)` — OperationError Django, текст показывается пользователю как есть
//! (API отвечает 400 `{"error": текст}`, кабинет показывает сообщение). `AppError::NotFound` — там,
//! где Django бросал DoesNotExist (`cancel_receipt` чужого прихода). Повтор uuid прихода или
//! заявки — `AppError::Db` с нарушением уникальности (`db::is_unique_violation`), как IntegrityError.
//!
//! Данные документов приходят как `serde_json::Value`, ровно в том виде, в каком их передавал
//! Django: JSON кассы как есть, поля формы кабинета строками. Числа, uuid и время разбираются
//! правилами Python (`py`), поэтому тексты ошибок и пограничные случаи совпадают.
//!
//! # Модули
//!
//! * [`access`] — `own_locations`, `visible_locations` (списки по названию и запросы
//!   `*_query` для своих фильтров, как QuerySet), `can_act_for`.
//! * [`stock`] — приход (`create_receipt`, `cancel_receipt`, `get_or_create_supplier`),
//!   перемещения (`request_transfer`, `create_shipment`, `ship_transfer`, `receive_transfer`,
//!   `reject_transfer`, `cancel_transfer`, `check_route`), приёмка с проверкой
//!   (`receive_transfer_checked`) и решение склада по недостаче (`settle_transfer_item`),
//!   расхождения списка перемещений (`discrepancies`), списание, пересчёт и оприходование
//!   (`create_adjustment`, `create_adjustment_with` с uuid и менеджером, `find_adjustment`),
//!   менеджеры места (`is_manager_of`, `has_manager`), разбор строк (`parse_lines`, `parse_qty`,
//!   `parse_money`), `require_access`, `next_number`, `lock_stock`, `move_stock`.
//!   Строки документа: `json!([{"product": id, "qty": "1,5", "cost": "9000"}])`.
//!   Количества при отгрузке и приёмке: `Quantities` = `{"<id строки>": количество}`, None — как в документе.
//!   Отметки при приёмке: `Problems` = `{"<id строки>": {"kind": "short", "note": "..."}}`.
//! * [`sales`] — `save_shift`, `save_sale` (данные кассы как объект JSON), `parse_uuid`,
//!   `parse_time`, `parse_number`.
//! * [`reports`] — `Period` (дни по Ташкенту, `last_days`, `start`, `end`, `days`), `today`,
//!   `sales_total`, `sales_by_day`, `sales_by_store`, `top_products`, `goods_flow`.
//! * [`sessions`] — `app_sessions`, `end_app` (с событием denied каждой сессии), `end_everywhere`,
//!   `web_sessions`, `end_web`.
//! * [`profile`] — `role_label` вошедшего, `save_password` (смена своего пароля: остальные
//!   сессии кабинета и программ завершаются, текущая остаётся).
//! * [`py`] — str(), int(), UUID(), strip(), срезы и истинность Python для значений JSON.

pub mod access;
pub mod profile;
pub mod py;
pub mod reports;
pub mod sales;
pub mod sessions;
pub mod stock;

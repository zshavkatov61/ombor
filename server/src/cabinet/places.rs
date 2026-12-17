//! Склады, магазины, их входы и компьютеры (views/places.py, PlaceForm, AccountForm).

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::Path;
use axum::http::header;
use axum::response::Response;
use diesel::prelude::*;
use minijinja::Value;
use minijinja::value::Serde;
use serde::Serialize;

use super::common::{self, Cab, found, not_allowed, not_found, path, render, say, server_error};
use super::entry::{create_user, username_taken};
use super::forms::{self, Data, Field, Form, USERNAME_RULES, USERNAME_TAKEN, Widget};
use super::sheets::{self, Kind, Table, V};
use crate::auth;
use crate::db;
use crate::domain::{py, sessions};
use crate::error::{AppError, AppResult};
use crate::events;
use crate::i18n::{self, Locale};
use crate::models::{Device, Location, User, place_kind, role};
use crate::schema::{companies_device, companies_location, companies_location_warehouses as links, users_user};
use crate::time::{self, Moment};
use crate::web::Web;

const COMPANY_ONLY: &[&str] = &[role::COMPANY];

/// Вход для таблицы _users.html.
#[derive(Serialize)]
struct UserRow {
    id: i64,
    name: String,
    username: String,
    is_active: bool,
    last_login: Option<Moment>,
    /// Менеджером бывает только сотрудник склада или магазина, не вход компании.
    can_manage: bool,
    is_manager: bool,
}

impl From<&User> for UserRow {
    fn from(user: &User) -> UserRow {
        let can_manage = can_be_manager(user);
        UserRow {
            id: user.id,
            name: user.name.clone(),
            username: user.username.clone(),
            is_active: user.is_active,
            last_login: user.last_login,
            can_manage,
            is_manager: can_manage && user.is_manager,
        }
    }
}

fn can_be_manager(user: &User) -> bool {
    user.is_warehouse() || user.is_store()
}

/// AccountForm: новый вход склада, магазина или второго человека компании.
fn account_form(prefix: Option<&str>) -> Form {
    Form::new(vec![
        Field::new("name", "Имя", Widget::Input("text")).max_length(150).prefixed(prefix),
        Field::new("username", "Логин", Widget::Input("text")).attr("autocomplete", "off").max_length(60).prefixed(prefix),
        forms::password_field(prefix),
    ])
}

/// Проверенные данные нового входа.
struct Account {
    name: String,
    username: String,
    password: String,
}

fn clean_account(conn: &mut PgConnection, form: &mut Form) -> AppResult<Option<Account>> {
    let name = form.field("name").clean_text(Some(150), true);
    let username = match form.field("username").clean_text(Some(60), true) {
        Some(value) if !forms::username_ok(&value) => {
            form.field("username").error(USERNAME_RULES);
            None
        }
        Some(value) if username_taken(conn, &value)? => {
            form.field("username").error(USERNAME_TAKEN);
            None
        }
        other => other,
    };
    let password = forms::clean_password(form);
    Ok(match (name, username, password) {
        (Some(name), Some(username), Some(password)) => Some(Account { name, username, password }),
        _ => None,
    })
}

/// Создаёт вход; логин, который успел занять соседний запрос, показывается ошибкой поля.
fn save_account(
    conn: &mut PgConnection,
    form: &mut Form,
    account: &Account,
    company_id: i64,
    place: Option<&Location>,
) -> AppResult<Option<User>> {
    match create_user(
        conn,
        &account.username,
        &account.password,
        &account.name,
        company_id,
        place.map(|p| (p.id, p.kind.as_str())),
    ) {
        Ok(user) => Ok(Some(user)),
        Err(AppError::Op(text)) => {
            form.field("username").error(text);
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

#[derive(Serialize)]
struct PlaceRow {
    id: i64,
    name: String,
    address: String,
    is_active: bool,
    links: Vec<String>,
    people: i64,
    kassas: i64,
}

enum Outcome {
    Page(Value),
    Missing,
    Done {
        level: &'static str,
        message: String,
        to: String,
    },
    // Свой пароль сменён: сессий больше нет, сообщение ждёт нового входа.
    Relogin {
        message: String,
    },
    /// «Скачать в Excel».
    File(Vec<u8>),
}

async fn finish(web: &mut Web, cab: &Cab, template: &str, outcome: AppResult<Outcome>) -> Response {
    match outcome {
        Ok(Outcome::Page(page)) => render(web, cab, template, page).await,
        Ok(Outcome::File(bytes)) => {
            sheets::respond(web, bytes, "Склады и магазины", "places", &cab.company.name, i18n::current())
        }
        Ok(Outcome::Missing) => not_found(web),
        Ok(Outcome::Done { level, message, to }) => {
            say(web, level, message).await;
            found(web, &to)
        }
        Ok(Outcome::Relogin { message }) => {
            let cookie = common::say_to_guest(web, "success", message).await;
            let mut response = found(web, &path("login", &[]));
            if let Some(cookie) = cookie {
                response.headers_mut().append(header::SET_COOKIE, cookie);
            }
            response
        }
        Err(e) => server_error(web, e),
    }
}

/// Список складов и магазинов, входы компании и форма нового входа компании.
pub async fn places(mut web: Web, body: Bytes) -> Response {
    let cab = match common::enter(&mut web, &body, "places", COMPANY_ONLY).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (company_id, post, is_post) = (cab.company.id, cab.post.clone(), cab.is_post);
    let export = (!is_post && sheets::wanted(&cab.get)).then(i18n::current);
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let mut form = account_form(None);
            if !post.is_empty() {
                form.bind(&post);
            }
            if is_post
                && form.bound
                && let Some(account) = clean_account(conn, &mut form)?
                && let Some(user) = save_account(conn, &mut form, &account, company_id, None)?
            {
                return Ok(Outcome::Done {
                    level: "success",
                    message: format!("Вход «{login}» создан.", login = user.username),
                    to: path("places", &[]),
                });
            }
            let items: Vec<Location> = companies_location::table
                .filter(companies_location::company_id.eq(company_id))
                .order((companies_location::name.asc(), companies_location::id.asc()))
                .select(Location::as_select())
                .load(conn)?;
            let ids: Vec<i64> = items.iter().map(|p| p.id).collect();
            let people: HashMap<i64, i64> = users_user::table
                .filter(users_user::location_id.eq_any(&ids))
                .filter(users_user::is_active.eq(true))
                .group_by(users_user::location_id)
                .select((users_user::location_id, diesel::dsl::count_star()))
                .load::<(Option<i64>, i64)>(conn)?
                .into_iter()
                .filter_map(|(id, n)| id.map(|id| (id, n)))
                .collect();
            let kassas: HashMap<i64, i64> = companies_device::table
                .filter(companies_device::location_id.eq_any(&ids))
                .filter(companies_device::is_active.eq(true))
                .group_by(companies_device::location_id)
                .select((companies_device::location_id, diesel::dsl::count_star()))
                .load::<(i64, i64)>(conn)?
                .into_iter()
                .collect();
            let pairs: Vec<(i64, i64)> = links::table
                .filter(links::from_location_id.eq_any(&ids).or(links::to_location_id.eq_any(&ids)))
                .select((links::from_location_id, links::to_location_id))
                .load(conn)?;
            let by_id: HashMap<i64, &Location> = items.iter().map(|p| (p.id, p)).collect();
            let rows: Vec<PlaceRow> = items
                .iter()
                .map(|place| {
                    // Связанные места в порядке названия, как prefetch с Meta.ordering.
                    let mut linked: Vec<&Location> = pairs
                        .iter()
                        .filter_map(|(store, warehouse)| {
                            if place.is_store() && *store == place.id {
                                by_id.get(warehouse).copied()
                            } else if place.is_warehouse() && *warehouse == place.id {
                                by_id.get(store).copied()
                            } else {
                                None
                            }
                        })
                        .collect();
                    linked.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
                    PlaceRow {
                        id: place.id,
                        name: place.name.clone(),
                        address: place.address.clone(),
                        is_active: place.is_active,
                        links: linked.iter().map(|p| link_label(p)).collect(),
                        people: people.get(&place.id).copied().unwrap_or(0),
                        kassas: kassas.get(&place.id).copied().unwrap_or(0),
                    }
                })
                .collect();
            if let Some(locale) = export {
                return Ok(Outcome::File(places_book(conn, company_id, &items, &rows, locale)?));
            }
            let (warehouses, stores): (Vec<&PlaceRow>, Vec<&PlaceRow>) =
                rows.iter().partition(|row| by_id.get(&row.id).is_some_and(|p| p.is_warehouse()));
            let owners: Vec<User> = users_user::table
                .filter(users_user::company_id.eq(company_id))
                .filter(users_user::role.eq(role::COMPANY))
                .order(users_user::id.asc())
                .select(User::as_select())
                .load(conn)?;
            let owners: Vec<UserRow> = owners.iter().map(UserRow::from).collect();
            Ok(Outcome::Page(minijinja::context! {
                warehouses => Value::from(Serde(&warehouses)),
                stores => Value::from(Serde(&stores)),
                owners => Value::from(Serde(&owners)),
                form => form.value(),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/places.html", outcome).await
}

/// Места другого вида компании: к ним подключают магазин или склад. Закрытое место новой связи
/// не даст (перемещения с ним невозможны), поэтому в списке только уже подключённое: иначе
/// снятая из списка галочка молча удалила бы связь.
fn candidates(conn: &mut PgConnection, company_id: i64, kind: &str, linked: &[i64]) -> AppResult<Vec<Location>> {
    let other = if kind == place_kind::STORE { place_kind::WAREHOUSE } else { place_kind::STORE };
    Ok(companies_location::table
        .filter(companies_location::company_id.eq(company_id))
        .filter(companies_location::kind.eq(other))
        .filter(companies_location::is_active.eq(true).or(companies_location::id.eq_any(linked)))
        .order((companies_location::name.asc(), companies_location::id.asc()))
        .select(Location::as_select())
        .load(conn)?)
}

/// Название места в списках связей: закрытое помечено, чтобы было видно, почему связь не работает.
/// Склады и магазины в Excel: лист мест и лист всех входов компании.
fn places_book(
    conn: &mut PgConnection,
    company_id: i64,
    places: &[Location],
    rows: &[PlaceRow],
    locale: Locale,
) -> AppResult<Vec<u8>> {
    let mut sheet = Table::new(locale, "Склады и магазины")
        .col("Название", 28.0, Kind::Text)
        .col("Вид", 11.0, Kind::Text)
        .col("Адрес", 32.0, Kind::Text)
        .col("Телефон", 16.0, Kind::Text)
        .col("Работает", 10.0, Kind::Text)
        .col("Связан с", 40.0, Kind::Text)
        .col("Входов", 9.0, Kind::Qty)
        .col("Касс", 9.0, Kind::Qty);
    let (yes, no) = (sheet.t("да").into_owned(), sheet.t("нет").into_owned());
    for (place, row) in places.iter().zip(rows) {
        let kind = sheet.t(place.kind_label()).into_owned();
        sheet.push(vec![
            place.name.as_str().into(),
            kind.into(),
            place.address.as_str().into(),
            place.phone.as_str().into(),
            if place.is_active { yes.as_str() } else { no.as_str() }.into(),
            row.links.join(", ").into(),
            row.people.into(),
            if place.is_store() { V::from(row.kassas) } else { V::Empty },
        ]);
    }
    let users: Vec<User> = users_user::table
        .filter(users_user::company_id.eq(company_id))
        .order((users_user::location_id.asc().nulls_first(), users_user::username.asc()))
        .select(User::as_select())
        .load(conn)?;
    let names: HashMap<i64, &str> = places.iter().map(|p| (p.id, p.name.as_str())).collect();
    let mut logins = Table::new(locale, "Входы")
        .col("Имя", 24.0, Kind::Text)
        .col("Логин", 20.0, Kind::Text)
        .col("Где", 26.0, Kind::Text)
        .col("Менеджер", 11.0, Kind::Text)
        .col("Работает", 10.0, Kind::Text)
        .col("Последний вход", 17.0, Kind::Time);
    let company = logins.t("Вся компания").into_owned();
    for user in &users {
        let place = user.location_id.and_then(|id| names.get(&id).copied()).unwrap_or(company.as_str());
        logins.push(vec![
            user.name.as_str().into(),
            user.username.as_str().into(),
            place.into(),
            if user.is_manager { yes.as_str().into() } else { V::Empty },
            if user.is_active { yes.as_str() } else { no.as_str() }.into(),
            user.last_login.into(),
        ]);
    }
    sheets::book(&[sheet, logins])
}

fn link_label(place: &Location) -> String {
    if place.is_active { place.name.clone() } else { format!("{name} (закрыт)", name = place.name) }
}

/// Связанные места: у магазина его склады, у склада его магазины.
fn linked_ids(conn: &mut PgConnection, place: &Location) -> AppResult<Vec<i64>> {
    Ok(if place.is_store() {
        links::table.filter(links::from_location_id.eq(place.id)).select(links::to_location_id).load(conn)?
    } else {
        links::table.filter(links::to_location_id.eq(place.id)).select(links::from_location_id).load(conn)?
    })
}

/// PlaceForm: название, адрес, телефон, работает ли (у существующего) и связи.
fn place_form(place: Option<&Location>, kind: &str, others: &[Location], linked: &[i64]) -> Form {
    let label = if kind == place_kind::STORE {
        "С каких складов заказывает"
    } else {
        "Какие магазины снабжает"
    };
    let choices: Vec<(String, String)> = others.iter().map(|p| (p.id.to_string(), link_label(p))).collect();
    let text = |value: Option<&str>| Data::Text(value.map(str::to_string));
    let mut fields = vec![
        Field::new("name", "Название", Widget::Input("text")).max_length(200).initial(text(place.map(|p| p.name.as_str()))),
        Field::new("address", "Адрес", Widget::Input("text"))
            .optional()
            .max_length(300)
            .initial(text(place.map(|p| p.address.as_str()))),
        Field::new("phone", "Телефон", Widget::Input("text"))
            .optional()
            .max_length(30)
            .initial(text(place.map(|p| p.phone.as_str()))),
    ];
    if let Some(place) = place {
        fields.push(Field::new("is_active", "Работает", Widget::Checkbox).optional().initial(Data::Flag(place.is_active)));
    }
    let initial = if place.is_some() { linked.iter().map(|id| id.to_string()).collect() } else { Vec::new() };
    fields.push(Field::new("links", label, Widget::Checkboxes(choices)).optional().initial(Data::List(initial)));
    Form::new(fields)
}

/// Проверенные поля места.
struct PlaceData {
    name: String,
    address: String,
    phone: String,
    is_active: bool,
    links: Vec<i64>,
}

/// ModelMultipleChoiceField: каждое значение — целое и среди вариантов, записанное так же.
fn clean_links(form: &mut Form, others: &[Location]) -> Option<Vec<i64>> {
    let field = form.field("links");
    let mut values: Vec<String> = Vec::new();
    for value in field.list() {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    if let Some(bad) = values.iter().find(|v| py::parse_int(v, 10).is_none()) {
        field.error(format!("“{bad}” является неверным значением."));
        return None;
    }
    let known: Vec<String> = others.iter().map(|p| p.id.to_string()).collect();
    if let Some(bad) = values.iter().find(|v| !known.contains(v)) {
        field.error(format!("Выберите корректный вариант. {bad} нет среди допустимых значений."));
        return None;
    }
    Some(values.iter().filter_map(|v| v.parse().ok()).collect())
}

fn clean_place(
    conn: &mut PgConnection,
    form: &mut Form,
    company_id: i64,
    kind: &str,
    place: Option<&Location>,
    others: &[Location],
) -> AppResult<Option<PlaceData>> {
    let name = form.field("name").clean_text(Some(200), true);
    let address = form.field("address").clean_text(Some(300), true);
    let phone = form.field("phone").clean_text(Some(30), true);
    let is_active = form.get("is_active").map(|f| f.flag()).unwrap_or(true);
    let links = clean_links(form, others);
    // UniqueConstraint(company, kind, name): «Такое название уже есть.» (ошибка формы).
    if let Some(name) = &name {
        let mut same = companies_location::table
            .filter(companies_location::company_id.eq(company_id))
            .filter(companies_location::kind.eq(kind))
            .filter(companies_location::name.eq(name))
            .into_boxed();
        if let Some(place) = place {
            same = same.filter(companies_location::id.ne(place.id));
        }
        if diesel::select(diesel::dsl::exists(same)).get_result::<bool>(conn)? {
            form.non_field_errors.push("Такое название уже есть.".into());
        }
    }
    if form.has_errors() {
        return Ok(None);
    }
    Ok(match (name, address, phone, links) {
        (Some(name), Some(address), Some(phone), Some(links)) => Some(PlaceData { name, address, phone, is_active, links }),
        _ => None,
    })
}

/// PlaceForm.save(): место и связи (warehouses.set или stores.set).
fn save_place(
    conn: &mut PgConnection,
    company_id: i64,
    kind: &str,
    place: Option<&Location>,
    data: &PlaceData,
) -> AppResult<Location> {
    conn.transaction(|conn| {
        let saved: Location = match place {
            Some(place) => diesel::update(companies_location::table.find(place.id))
                .set((
                    companies_location::name.eq(&data.name),
                    companies_location::address.eq(&data.address),
                    companies_location::phone.eq(&data.phone),
                    companies_location::is_active.eq(data.is_active),
                ))
                .returning(Location::as_returning())
                .get_result(conn)?,
            None => diesel::insert_into(companies_location::table)
                .values((
                    companies_location::company_id.eq(company_id),
                    companies_location::kind.eq(kind),
                    companies_location::name.eq(&data.name),
                    companies_location::address.eq(&data.address),
                    companies_location::phone.eq(&data.phone),
                    companies_location::is_active.eq(true),
                    companies_location::created_at.eq(time::now()),
                ))
                .returning(Location::as_returning())
                .get_result(conn)?,
        };
        let current = linked_ids(conn, &saved)?;
        let gone: Vec<i64> = current.iter().filter(|id| !data.links.contains(id)).copied().collect();
        let added: Vec<i64> = data.links.iter().filter(|id| !current.contains(id)).copied().collect();
        if saved.is_store() {
            diesel::delete(links::table.filter(links::from_location_id.eq(saved.id)).filter(links::to_location_id.eq_any(&gone)))
                .execute(conn)?;
            let rows: Vec<_> =
                added.iter().map(|id| (links::from_location_id.eq(saved.id), links::to_location_id.eq(*id))).collect();
            diesel::insert_into(links::table).values(&rows).execute(conn)?;
        } else {
            diesel::delete(links::table.filter(links::to_location_id.eq(saved.id)).filter(links::from_location_id.eq_any(&gone)))
                .execute(conn)?;
            let rows: Vec<_> =
                added.iter().map(|id| (links::from_location_id.eq(*id), links::to_location_id.eq(saved.id))).collect();
            diesel::insert_into(links::table).values(&rows).execute(conn)?;
        }
        // Программы этого места и мест, которые подключили или отключили, сразу берут новый
        // список складов (иначе он обновится только при полном обмене, до 5 минут).
        events::notify_stock(conn, &saved)?;
        for id in gone.iter().chain(&added) {
            events::notify(conn, &events::group::place(*id), events::what::STOCK)?;
        }
        Ok(saved)
    })
}

/// Сохранение места; занятое соседним запросом название показывается как ошибка формы.
fn try_save_place(
    conn: &mut PgConnection,
    form: &mut Form,
    company_id: i64,
    kind: &str,
    place: Option<&Location>,
    data: &PlaceData,
) -> AppResult<Option<Location>> {
    match save_place(conn, company_id, kind, place, data) {
        Ok(saved) => Ok(Some(saved)),
        Err(AppError::Db(e)) if db::is_unique_violation(&e) => {
            form.non_field_errors.push("Такое название уже есть.".into());
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Новый склад или магазин.
pub async fn place_new(mut web: Web, Path(kind): Path<String>, body: Bytes) -> Response {
    if !matches!(kind.as_str(), place_kind::WAREHOUSE | place_kind::STORE) {
        return not_found(&web);
    }
    let cab = match common::enter(&mut web, &body, "places_new", COMPANY_ONLY).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (company_id, post, is_post) = (cab.company.id, cab.post.clone(), cab.is_post);
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let others = candidates(conn, company_id, &kind, &[])?;
            let mut form = place_form(None, &kind, &others, &[]);
            if !post.is_empty() {
                form.bind(&post);
            }
            if is_post
                && form.bound
                && let Some(data) = clean_place(conn, &mut form, company_id, &kind, None, &others)?
                && let Some(place) = try_save_place(conn, &mut form, company_id, &kind, None, &data)?
            {
                return Ok(Outcome::Done {
                    level: "success",
                    message: format!("«{name}» создан. Теперь добавьте вход для сотрудника.", name = place.name),
                    to: path("places_detail", &[&place.id]),
                });
            }
            Ok(Outcome::Page(minijinja::context! {
                form => form.value(),
                has_links => !others.is_empty(),
                place => minijinja::context! { is_store => kind == place_kind::STORE },
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/place_new.html", outcome).await
}

#[derive(Serialize)]
struct DeviceRow {
    id: i64,
    name: String,
    is_active: bool,
    last_seen: Option<Moment>,
    app_version: String,
}

/// Карточка места: его поля и связи, входы сотрудников, компьютеры с программой.
pub async fn place_detail(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "places_detail", COMPANY_ONLY).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (company_id, post) = (cab.company.id, cab.post.clone());
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let place: Option<Location> = companies_location::table
                .filter(companies_location::id.eq(pk))
                .filter(companies_location::company_id.eq(company_id))
                .select(Location::as_select())
                .first(conn)
                .optional()?;
            let Some(place) = place else { return Ok(Outcome::Missing) };
            let which = post.get("form").unwrap_or_default().to_string();
            let linked = linked_ids(conn, &place)?;
            let others = candidates(conn, company_id, &place.kind, &linked)?;
            let mut form = place_form(Some(&place), &place.kind, &others, &linked);
            let mut account = account_form(Some("new"));
            let back = path("places_detail", &[&pk]);
            if which == "place" {
                form.bind(&post);
                if let Some(data) = clean_place(conn, &mut form, company_id, &place.kind, Some(&place), &others)?
                    && try_save_place(conn, &mut form, company_id, &place.kind, Some(&place), &data)?.is_some()
                {
                    return Ok(Outcome::Done { level: "success", message: "Сохранено.".into(), to: back });
                }
            }
            if which == "account" {
                account.bind(&post);
                if let Some(data) = clean_account(conn, &mut account)?
                    && let Some(user) = save_account(conn, &mut account, &data, company_id, Some(&place))?
                {
                    return Ok(Outcome::Done {
                        level: "success",
                        message: format!("Вход «{login}» создан.", login = user.username),
                        to: back,
                    });
                }
            }
            let users: Vec<User> = users_user::table
                .filter(users_user::location_id.eq(place.id))
                .order(users_user::id.asc())
                .select(User::as_select())
                .load(conn)?;
            let users: Vec<UserRow> = users.iter().map(UserRow::from).collect();
            let devices: Vec<Device> = companies_device::table
                .filter(companies_device::location_id.eq(place.id))
                .order((companies_device::name.asc(), companies_device::id.asc()))
                .select(Device::as_select())
                .load(conn)?;
            let devices: Vec<DeviceRow> = devices
                .into_iter()
                .map(|d| DeviceRow {
                    id: d.id,
                    name: d.name,
                    is_active: d.is_active,
                    last_seen: d.last_seen,
                    app_version: d.app_version,
                })
                .collect();
            Ok(Outcome::Page(minijinja::context! {
                place => Value::from(Serde(&common::PlaceView::from(&place))),
                title => place.name.clone(),
                form => form.value(),
                has_links => !others.is_empty(),
                account => account.value(),
                users => Value::from(Serde(&users)),
                devices => Value::from(Serde(&devices)),
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/place_detail.html", outcome).await
}

/// После действия со входом: на карточку его места или к списку мест.
fn back_to(user: &User) -> String {
    match user.location_id {
        Some(id) => path("places_detail", &[&id]),
        None => path("places", &[]),
    }
}

fn company_user(conn: &mut PgConnection, pk: i64, company_id: i64) -> AppResult<Option<User>> {
    Ok(users_user::table
        .filter(users_user::id.eq(pk))
        .filter(users_user::company_id.eq(company_id))
        .select(User::as_select())
        .first(conn)
        .optional()?)
}

/// Новый пароль входа; все его сессии в кабинете и кассах завершаются.
pub async fn user_password(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "places_password", COMPANY_ONLY).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    let (company_id, me, post, is_post) = (cab.company.id, cab.user.id, cab.post.clone(), cab.is_post);
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let Some(target) = company_user(conn, pk, company_id)? else { return Ok(Outcome::Missing) };
            let mut form = Form::new(vec![forms::password_field(None)]);
            if !post.is_empty() {
                form.bind(&post);
            }
            if is_post
                && form.bound
                && let Some(password) = forms::clean_password(&mut form)
            {
                conn.transaction(|conn| -> AppResult<()> {
                    diesel::update(users_user::table.find(target.id))
                        .set(users_user::password.eq(auth::password::make(&password)))
                        .execute(conn)?;
                    sessions::end_everywhere(conn, &target)?;
                    Ok(())
                })?;
                let message =
                    format!("Пароль «{login}» изменён. Все его сессии завершены, войти нужно заново.", login = target.username);
                if target.id == me {
                    return Ok(Outcome::Relogin { message });
                }
                return Ok(Outcome::Done { level: "success", message, to: back_to(&target) });
            }
            Ok(Outcome::Page(minijinja::context! {
                form => form.value(),
                target => minijinja::context! { username => target.username.clone() },
            }))
        })
        .await;
    finish(&mut web, &cab, "cabinet/user_password.html", outcome).await
}

/// Включить или отключить вход. Отключение завершает все его сессии.
pub async fn user_toggle(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "places_user_toggle", COMPANY_ONLY).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    if !cab.is_post {
        return not_allowed(&web, "POST");
    }
    let (company_id, me) = (cab.company.id, cab.user.id);
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let Some(target) = company_user(conn, pk, company_id)? else { return Ok(Outcome::Missing) };
            if target.id == me {
                return Ok(Outcome::Done {
                    level: "error", message: "Себя отключить нельзя.".into(), to: back_to(&target)
                });
            }
            let active = !target.is_active;
            conn.transaction(|conn| -> AppResult<()> {
                diesel::update(users_user::table.find(target.id)).set(users_user::is_active.eq(active)).execute(conn)?;
                if !active {
                    sessions::end_everywhere(conn, &target)?;
                }
                Ok(())
            })?;
            Ok(Outcome::Done {
                level: "success",
                message: if active {
                    format!("Вход «{login}» включён.", login = target.username)
                } else {
                    format!("Вход «{login}» отключён.", login = target.username)
                },
                to: back_to(&target),
            })
        })
        .await;
    finish(&mut web, &cab, "cabinet/places.html", outcome).await
}

/// Сделать вход склада или магазина менеджером или снять отметку. Менеджер добавляет и списывает
/// товар в программе своего места; остальным программа просит его логин и пароль.
pub async fn user_manager(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "places_user_manager", COMPANY_ONLY).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    if !cab.is_post {
        return not_allowed(&web, "POST");
    }
    let company_id = cab.company.id;
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let Some(target) = company_user(conn, pk, company_id)? else { return Ok(Outcome::Missing) };
            if !can_be_manager(&target) {
                return Ok(Outcome::Done {
                    level: "error",
                    message: "Менеджер бывает только у склада или магазина.".into(),
                    to: back_to(&target),
                });
            }
            let manager = !target.is_manager;
            // Права проверяются при каждом запросе программы, поэтому сессии не трогаем.
            diesel::update(users_user::table.find(target.id)).set(users_user::is_manager.eq(manager)).execute(conn)?;
            let message = if manager {
                format!("«{name}» теперь менеджер: добавляет и списывает товар в программе.", name = target.display_name())
            } else {
                format!("«{name}» больше не менеджер.", name = target.display_name())
            };
            Ok(Outcome::Done { level: "success", message, to: back_to(&target) })
        })
        .await;
    finish(&mut web, &cab, "cabinet/places.html", outcome).await
}

/// Подключить или отключить компьютер. Отключённый сразу получает отказ по WebSocket.
pub async fn device_toggle(mut web: Web, Path(pk): Path<String>, body: Bytes) -> Response {
    let Some(pk) = common::pk(&pk) else { return not_found(&web) };
    let cab = match common::enter(&mut web, &body, "places_device_toggle", COMPANY_ONLY).await {
        Ok(cab) => cab,
        Err(response) => return response,
    };
    if !cab.is_post {
        return not_allowed(&web, "POST");
    }
    let company_id = cab.company.id;
    let outcome = web
        .state
        .db
        .run(move |conn| {
            let device: Option<Device> = companies_device::table
                .inner_join(companies_location::table)
                .filter(companies_device::id.eq(pk))
                .filter(companies_location::company_id.eq(company_id))
                .select(Device::as_select())
                .first(conn)
                .optional()?;
            let Some(device) = device else { return Ok(Outcome::Missing) };
            let active = !device.is_active;
            conn.transaction(|conn| -> AppResult<()> {
                diesel::update(companies_device::table.find(device.id))
                    .set(companies_device::is_active.eq(active))
                    .execute(conn)?;
                if !active {
                    events::notify_device_off(conn, device.id)?;
                }
                Ok(())
            })?;
            Ok(Outcome::Done {
                level: "success",
                message: if active {
                    format!("{name} подключена.", name = device.name)
                } else {
                    format!("{name} отключена.", name = device.name)
                },
                to: path("places_detail", &[&device.location_id]),
            })
        })
        .await;
    finish(&mut web, &cab, "cabinet/place_detail.html", outcome).await
}

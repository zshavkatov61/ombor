//! Кто что видит и от чьего имени действует (companies/access.py). Нужно и кабинету, и API кассы.
//!
//! Связь магазина со складом лежит в companies_location_warehouses: from_location_id — магазин,
//! to_location_id — склад (Location.warehouses, обратная сторона — stores).

use diesel::pg::Pg;
use diesel::prelude::*;

use crate::error::AppResult;
use crate::models::{Location, User};
use crate::schema::companies_location as places;
use crate::schema::companies_location_warehouses as links;

/// Запрос мест, к которому можно добавить свои условия и сортировку, как к QuerySet.
pub type LocationQuery = places::BoxedQuery<'static, Pg>;

fn of_company(user: &User) -> LocationQuery {
    // company_id = NULL ничего не находит, как фильтр Django по пустой компании.
    places::table.filter(places::company_id.nullable().eq(user.company_id)).into_boxed()
}

/// Места, от имени которых пользователь может проводить документы.
pub fn own_locations_query(user: &User) -> LocationQuery {
    let query = of_company(user);
    if user.is_company() { query } else { query.filter(places::id.nullable().eq(user.location_id)) }
}

/// Места, чьи остатки пользователь может смотреть.
///
/// Магазин видит себя и подключённые склады, склад видит себя и подключённые магазины.
pub fn visible_locations_query(user: &User) -> LocationQuery {
    let query = of_company(user);
    if user.is_company() {
        return query;
    }
    let Some(here) = user.location_id else {
        // Склад и магазин всегда привязаны к месту (ограничение в базе).
        return query.filter(places::id.is_null());
    };
    // stores=here: склады, к которым подключён магазин; warehouses=here: магазины склада.
    let warehouses_of_store = links::table.filter(links::from_location_id.eq(here)).select(links::to_location_id);
    let stores_of_warehouse = links::table.filter(links::to_location_id.eq(here)).select(links::from_location_id);
    query.filter(places::id.eq(here).or(places::id.eq_any(warehouses_of_store)).or(places::id.eq_any(stores_of_warehouse)))
}

/// own_locations(user) в порядке Location.Meta.ordering (по названию).
pub fn own_locations(conn: &mut PgConnection, user: &User) -> AppResult<Vec<Location>> {
    Ok(own_locations_query(user).order((places::name.asc(), places::id.asc())).select(Location::as_select()).load(conn)?)
}

/// visible_locations(user) в порядке Location.Meta.ordering (по названию).
pub fn visible_locations(conn: &mut PgConnection, user: &User) -> AppResult<Vec<Location>> {
    Ok(visible_locations_query(user).order((places::name.asc(), places::id.asc())).select(Location::as_select()).load(conn)?)
}

/// Может ли пользователь проводить документы от имени места.
pub fn can_act_for(user: &User, location: &Location) -> bool {
    if user.company_id != Some(location.company_id) {
        return false;
    }
    user.is_company() || user.location_id == Some(location.id)
}

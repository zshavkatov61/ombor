//! Главная админки: разделы, показатели сервиса и последние действия; страница раздела.

use axum::response::Response;
use chrono::TimeDelta;
use diesel::prelude::*;
use diesel::sql_types::{BigInt, Integer, Nullable, Numeric, Text, Timestamptz};
use rust_decimal::Decimal;
use serde::Serialize;

use super::perms::Perms;
use super::registry::{self, APPS, NAV, capfirst};
use super::{Ctx, crumb, error_page, guard, render};
use crate::error::{AppError, AppResult};
use crate::time;
use crate::web::Web;

#[derive(Serialize)]
struct ModelEntry {
    name: String,
    url: Option<String>,
    add_url: Option<String>,
    icon: &'static str,
    can_change: bool,
}

#[derive(Serialize)]
struct AppEntry {
    label: &'static str,
    name: &'static str,
    url: String,
    icon: &'static str,
    models: Vec<ModelEntry>,
}

/// Разделы и модели, как app_list в Django: что видно и что можно добавить.
fn app_list(perms: &Perms, only: Option<&str>) -> Vec<AppEntry> {
    APPS.iter()
        .filter(|app| only.is_none_or(|label| label == app.label))
        .filter_map(|app| {
            let models: Vec<ModelEntry> = NAV
                .iter()
                .filter_map(|key| registry::model(key))
                .filter(|m| m.app == app.label && perms.sees(m))
                .map(|m| ModelEntry {
                    name: capfirst(m.plural),
                    url: (perms.can_view(m) || perms.can_change(m)).then(|| m.url()),
                    add_url: perms.can_add(m).then(|| format!("{}add/", m.url())),
                    icon: m.admin().icon,
                    can_change: perms.can_change(m),
                })
                .collect();
            (!models.is_empty()).then(|| AppEntry {
                label: app.label,
                name: app.name,
                url: format!("/admin/{}/", app.label),
                icon: app.icon,
                models,
            })
        })
        .collect()
}

#[derive(Serialize)]
struct Recent {
    kind: &'static str,
    label: &'static str,
    repr: String,
    url: Option<String>,
    model: String,
    when: String,
}

#[derive(QueryableByName)]
struct RecentRow {
    #[diesel(sql_type = Integer)]
    action_flag: i32,
    #[diesel(sql_type = Text)]
    object_repr: String,
    #[diesel(sql_type = Nullable<Text>)]
    object_id: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    app_label: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    model: Option<String>,
    #[diesel(sql_type = Timestamptz)]
    action_time: time::Moment,
}

#[derive(QueryableByName)]
struct Totals {
    #[diesel(sql_type = BigInt)]
    companies: i64,
    #[diesel(sql_type = BigInt)]
    active_companies: i64,
    #[diesel(sql_type = BigInt)]
    pending_companies: i64,
    #[diesel(sql_type = BigInt)]
    devices_online: i64,
    #[diesel(sql_type = BigInt)]
    devices: i64,
    #[diesel(sql_type = BigInt)]
    sales: i64,
    #[diesel(sql_type = Nullable<Numeric>)]
    revenue: Option<Decimal>,
}

#[derive(Serialize)]
struct Card {
    title: &'static str,
    value: String,
    note: String,
    url: String,
    icon: &'static str,
}

/// «Мои действия»: последние 10 записей журнала текущего пользователя.
fn recent_actions(conn: &mut PgConnection, user_id: i64) -> QueryResult<Vec<Recent>> {
    let rows: Vec<RecentRow> = diesel::sql_query(
        "SELECT l.action_flag::int AS action_flag, l.object_repr, l.object_id, ct.app_label, ct.model, l.action_time
         FROM django_admin_log l LEFT JOIN django_content_type ct ON ct.id = l.content_type_id
         WHERE l.user_id = $1 ORDER BY l.action_time DESC, l.id DESC LIMIT 10",
    )
    .bind::<BigInt, _>(user_id)
    .load(conn)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let (kind, label) = match row.action_flag {
                1 => ("added", "Создано:"),
                2 => ("changed", "Изменено:"),
                _ => ("deleted", "Удалено:"),
            };
            let target = match (&row.app_label, &row.model) {
                (Some(app), Some(name)) => registry::find(app, name),
                _ => None,
            };
            let model = match (&row.app_label, &row.model) {
                (Some(app), Some(name)) => {
                    target.map(|m| capfirst(m.verbose)).unwrap_or_else(|| capfirst(&registry::content_type_label(app, name)))
                }
                _ => "Неизвестный тип".to_string(),
            };
            // Удалённое и незарегистрированное показывается без ссылки.
            let url = match (target, &row.object_id) {
                (Some(m), Some(id)) if row.action_flag != 3 && m.is_registered() => Some(format!("{}{id}/change/", m.url())),
                _ => None,
            };
            Recent { kind, label, repr: row.object_repr, url, model, when: super::i18n::datetime(row.action_time) }
        })
        .collect())
}

/// Показатели: компании, программы на связи за сутки, продажи сегодня (по Ташкенту).
fn totals(conn: &mut PgConnection) -> QueryResult<Totals> {
    let now = time::now();
    let local = time::local(now);
    let midnight = local.date_naive().and_time(chrono::NaiveTime::MIN);
    let start = chrono::TimeZone::from_local_datetime(&time::ZONE, &midnight)
        .single()
        .map(|d| d.with_timezone(&chrono::Utc))
        .unwrap_or(now - TimeDelta::hours(24));
    diesel::sql_query(
        "SELECT
           (SELECT count(*) FROM companies_company) AS companies,
           (SELECT count(*) FROM companies_company WHERE is_active) AS active_companies,
           (SELECT count(*) FROM companies_company WHERE NOT is_approved) AS pending_companies,
           (SELECT count(*) FROM companies_device WHERE is_active AND last_seen > $1) AS devices_online,
           (SELECT count(*) FROM companies_device WHERE is_active) AS devices,
           (SELECT count(*) FROM sales_sale WHERE kind = 'sale' AND sold_at >= $2) AS sales,
           (SELECT sum(CASE WHEN kind = 'return' THEN -total ELSE total END) FROM sales_sale WHERE sold_at >= $2) AS revenue",
    )
    .bind::<Timestamptz, _>(now - TimeDelta::hours(24))
    .bind::<Timestamptz, _>(start)
    .get_result(conn)
}

fn money(value: Decimal) -> String {
    let rounded = crate::num::quantize(value, 2);
    let text = rounded.to_string();
    let (int, frac) = text.split_once('.').unwrap_or((&text, "00"));
    let grouped = crate::web::templates::group(int);
    if frac.trim_end_matches('0').is_empty() { grouped } else { format!("{grouped},{frac}") }
}

pub async fn index(mut web: Web) -> Response {
    let ctx = match guard(&mut web).await {
        Ok(ctx) => ctx,
        Err(response) => return response,
    };
    match build_index(&mut web, &ctx).await {
        Ok(response) => response,
        Err(e) => error_page(&mut web, Some(&ctx), e).await,
    }
}

async fn build_index(web: &mut Web, ctx: &Ctx) -> AppResult<Response> {
    let user_id = ctx.user.id;
    let perms = ctx.perms.clone();
    let (recent, totals) = web
        .state
        .db
        .run(move |conn| {
            let recent = recent_actions(conn, user_id)?;
            let totals = totals(conn)?;
            Ok((recent, totals))
        })
        .await?;
    let mut cards = Vec::new();
    let see = |app: &str, name: &str| registry::find(app, name).is_some_and(|m| perms.can_view(m));
    let see_companies = see("companies", "company");
    if see_companies {
        let mut note = format!("активных: {}", totals.active_companies);
        if totals.pending_companies > 0 {
            note.push_str(&format!(", ждут одобрения: {}", totals.pending_companies));
        }
        cards.push(Card {
            title: "Компании",
            value: totals.companies.to_string(),
            note,
            url: "/admin/companies/company/".into(),
            icon: "building",
        });
    }
    if see("companies", "device") {
        cards.push(Card {
            title: "Кассы и склады на связи",
            value: totals.devices_online.to_string(),
            note: format!("за 24 часа из {} подключённых", totals.devices),
            url: "/admin/companies/device/".into(),
            icon: "monitor",
        });
    }
    if see("sales", "sale") {
        cards.push(Card {
            title: "Продажи сегодня",
            value: totals.sales.to_string(),
            note: format!("выручка {} сум", money(totals.revenue.unwrap_or_default())),
            url: "/admin/sales/sale/".into(),
            icon: "receipt",
        });
    }
    let apps = app_list(&ctx.perms, None);
    let page = minijinja::context! {
        apps => super::ser(&apps),
        cards => super::ser(&cards),
        // Заявки с сайта: компании, которые ждут одобрения (companies_company.is_approved).
        pending => if see_companies { totals.pending_companies } else { 0 },
        recent => super::ser(&recent),
        nothing => apps.is_empty(),
    };
    let crumbs = vec![crumb("Начало", None)];
    Ok(render(web, ctx, "admin/index.html", "Администрирование сайта", crumbs, None, page).await)
}

/// /admin/<app>/: модели раздела; 404, если в разделе ничего не видно.
pub async fn app_index(web: &mut Web, ctx: &Ctx, label: &str) -> AppResult<Response> {
    let apps = app_list(&ctx.perms, Some(label));
    let Some(app) = apps.first() else { return Err(AppError::NotFound) };
    let title = format!("Администрирование приложения «{}»", app.name);
    let crumbs = vec![crumb("Начало", Some("/admin/".into())), crumb(app.name, None)];
    let page = minijinja::context! { apps => super::ser(&apps), single => true };
    Ok(render(web, ctx, "admin/app_index.html", &title, crumbs, None, page).await)
}

//! Удаление объекта и выбранных объектов: страница подтверждения с деревом каскада,
//! запрет при PROTECT и при нехватке прав, запись в журнал, события и файлы после удаления.

use axum::extract::Request;
use axum::response::Response;

use super::collector::{Collector, Effects};
use super::forms::FormData;
use super::log;
use super::query;
use super::registry::Model;
use super::{Ctx, Redirects, crumb, model_crumbs, permission_denied, read_form, render, storage};
use crate::error::{AppError, AppResult};
use crate::web::{self, Web};

/// Предупреждение о несуществующем объекте и переход на главную (_get_obj_does_not_exist_redirect).
pub async fn missing(web: &mut Web, model: &Model, pk: &str) -> AppResult<Response> {
    web.message("warning", format!("{} с ID “{pk}“ не существует. Возможно оно было удалено?", model.verbose)).await?;
    Ok(web.found("/admin/"))
}

/// Адрес возврата в список с сохранёнными фильтрами (_changelist_filters).
pub fn changelist_url(web: &Web, model: &Model) -> String {
    match web.param("_changelist_filters").filter(|f| !f.is_empty()) {
        Some(filters) => format!("{}?{filters}", model.url()),
        None => model.url(),
    }
}

/// /admin/<app>/<model>/<pk>/delete/
pub async fn view(web: &mut Web, ctx: &Ctx, model: &'static Model, pk: &str, request: Request) -> AppResult<Response> {
    if !ctx.perms.can_delete(model) {
        return Err(permission_denied());
    }
    if !query::valid_pk(model, pk) {
        return missing(web, model, pk).await;
    }
    let data: Option<FormData> = if web.method == axum::http::Method::POST {
        let data = read_form(request).await?;
        web.check_csrf(data.get(web::CSRF_FIELD))?;
        Some(data)
    } else {
        None
    };
    let key = pk.to_string();
    let collector = web
        .state
        .db
        .run(move |conn| {
            if !super::forms::exists(conn, model, &key)? {
                return Ok(None);
            }
            Ok(Some(Collector::collect(conn, model, &[key])?))
        })
        .await?;
    let Some(mut collector) = collector else { return missing(web, model, pk).await };
    let (nested, perms_needed) = collector.nested(&ctx.perms);
    let protected = collector.protected_nodes(&ctx.perms);
    let repr = collector.root_reprs().first().map(|(_, repr)| repr.clone()).unwrap_or_default();
    if data.is_some() && protected.is_empty() {
        if !perms_needed.is_empty() {
            return Err(permission_denied());
        }
        let (user_id, key, display) = (ctx.user.id, pk.to_string(), repr.clone());
        let effects = web
            .state
            .db
            .tx(move |conn| {
                // Пересобираем внутри транзакции: между страницами данные могли измениться.
                let collector = Collector::collect(conn, model, std::slice::from_ref(&key))?;
                if !collector.protected.is_empty() {
                    return Err(AppError::Forbidden("Объект защищён от удаления.".into()));
                }
                log::write(conn, user_id, model, &key, &display, log::DELETION, "")?;
                Ok(collector.delete(conn)?)
            })
            .await?;
        after_delete(web, effects).await;
        web.message("success", format!("{} “{repr}“ был успешно удален.", model.verbose)).await?;
        let to = if ctx.perms.can_change(model) { changelist_url(web, model) } else { "/admin/".to_string() };
        return Ok(web.found(&to));
    }
    let blocked = !perms_needed.is_empty() || !protected.is_empty();
    let title =
        if blocked { format!("Не удается удалить {}", model.verbose) } else { "Удалить".to_string() };
    let mut crumbs = model_crumbs(model, true);
    crumbs.push(crumb(super::i18n::truncate_words(&repr, 18), Some(format!("{}{pk}/change/", model.url()))));
    crumbs.push(crumb("Удалить", None));
    let page = minijinja::context! {
        object_name => model.verbose,
        object => repr,
        nested => super::ser(&nested),
        truncated => collector.truncated,
        counts => collector.counts(),
        perms_lacking => perms_needed,
        protected => super::ser(&protected),
        multiple => false,
        back => format!("{}{pk}/change/", model.url()),
    };
    Ok(render(web, ctx, "admin/delete_confirmation.html", &title, crumbs, Some(model), page).await)
}

/// Действие «Удалить выбранные»: подтверждение или удаление.
#[allow(clippy::too_many_arguments)]
pub async fn selected(
    web: &mut Web,
    ctx: &Ctx,
    model: &'static Model,
    mut collector: Collector,
    pks: Vec<String>,
    confirmed: bool,
    _across: bool,
    back: String,
) -> AppResult<Response> {
    let (nested, perms_needed) = collector.nested(&ctx.perms);
    let protected = collector.protected_nodes(&ctx.perms);
    let roots = collector.root_reprs();
    if confirmed && protected.is_empty() {
        if !perms_needed.is_empty() {
            return Err(permission_denied());
        }
        let count = roots.len();
        if count > 0 {
            let user_id = ctx.user.id;
            let keys = pks.clone();
            let effects = web
                .state
                .db
                .tx(move |conn| {
                    let collector = Collector::collect(conn, model, &keys)?;
                    if !collector.protected.is_empty() {
                        return Err(AppError::Forbidden("Объекты защищены от удаления.".into()));
                    }
                    for (pk, repr) in collector.root_reprs() {
                        log::write(conn, user_id, model, &pk, &repr, log::DELETION, "")?;
                    }
                    Ok(collector.delete(conn)?)
                })
                .await?;
            after_delete(web, effects).await;
            let items = if count == 1 { model.verbose } else { model.plural };
            web.message("success", format!("Успешно удалены {count} {items}.")).await?;
        }
        return Ok(web.found(&back));
    }
    let objects_name = if roots.len() == 1 { model.verbose } else { model.plural };
    let blocked = !perms_needed.is_empty() || !protected.is_empty();
    let title = if blocked {
        format!("Не удается удалить {objects_name}")
    } else {
        "Удалить несколько объектов".to_string()
    };
    let mut crumbs = model_crumbs(model, true);
    crumbs.push(crumb("Удалить несколько объектов", None));
    let page = minijinja::context! {
        objects_name => objects_name,
        nested => super::ser(&nested),
        truncated => collector.truncated,
        counts => collector.counts(),
        perms_lacking => perms_needed,
        protected => super::ser(&protected),
        multiple => true,
        selected => roots.iter().map(|(pk, _)| pk.clone()).collect::<Vec<_>>(),
        back => back,
    };
    Ok(render(web, ctx, "admin/delete_confirmation.html", &title, crumbs, Some(model), page).await)
}

/// После фиксации: файлы удалённых объектов убираются из хранилища.
pub async fn after_delete(web: &Web, effects: Effects) {
    if !effects.files.is_empty() {
        storage::delete_quietly(&web.state.config.s3, effects.files).await;
    }
}

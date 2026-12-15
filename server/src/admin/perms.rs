//! Права в админке, как ModelBackend и ModelAdmin в Django.
//!
//! Суперпользователь может всё. Остальным нужны права из auth_permission: свои
//! (users_user_user_permissions) и групп (users_user_groups -> auth_group_permissions).

use std::collections::HashSet;

use diesel::prelude::*;
use diesel::sql_types::{BigInt, Text};

use super::registry::Model;
use crate::models::User;

#[derive(Debug, Clone, Default)]
pub struct Perms {
    superuser: bool,
    /// «app_label.codename».
    codes: HashSet<String>,
}

#[derive(QueryableByName)]
struct Code {
    #[diesel(sql_type = Text)]
    code: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    View,
    Add,
    Change,
    Delete,
}

impl Action {
    fn codename(self) -> &'static str {
        match self {
            Action::View => "view",
            Action::Add => "add",
            Action::Change => "change",
            Action::Delete => "delete",
        }
    }
}

impl Perms {
    /// Права пользователя. У неактивного прав нет, как у ModelBackend.
    pub fn load(conn: &mut PgConnection, user: &User) -> QueryResult<Perms> {
        if !user.is_active {
            return Ok(Perms::default());
        }
        if user.is_superuser {
            return Ok(Perms { superuser: true, codes: HashSet::new() });
        }
        let rows: Vec<Code> = diesel::sql_query(
            "SELECT ct.app_label || '.' || p.codename AS code
             FROM auth_permission p JOIN django_content_type ct ON ct.id = p.content_type_id
             WHERE p.id IN (
                 SELECT permission_id FROM users_user_user_permissions WHERE user_id = $1
                 UNION
                 SELECT gp.permission_id FROM auth_group_permissions gp
                 JOIN users_user_groups ug ON ug.group_id = gp.group_id WHERE ug.user_id = $1)",
        )
        .bind::<BigInt, _>(user.id)
        .load(conn)?;
        Ok(Perms { superuser: false, codes: rows.into_iter().map(|r| r.code).collect() })
    }

    pub fn superuser() -> Perms {
        Perms { superuser: true, codes: HashSet::new() }
    }

    pub fn is_superuser(&self) -> bool {
        self.superuser
    }

    pub fn has_perm(&self, code: &str) -> bool {
        self.superuser || self.codes.contains(code)
    }

    /// has_module_perms: есть хоть одно право в приложении.
    pub fn has_module(&self, app: &str) -> bool {
        self.superuser || self.codes.iter().any(|code| code.split_once('.').is_some_and(|(a, _)| a == app))
    }

    fn model_perm(&self, model: &Model, action: Action) -> bool {
        self.has_perm(&format!("{}.{}_{}", model.app, action.codename(), model.name))
    }

    pub fn can_add(&self, model: &Model) -> bool {
        model.admin().can_add && self.model_perm(model, Action::Add)
    }

    pub fn can_change(&self, model: &Model) -> bool {
        model.admin().can_change && self.model_perm(model, Action::Change)
    }

    pub fn can_delete(&self, model: &Model) -> bool {
        model.admin().can_delete && self.model_perm(model, Action::Delete)
    }

    /// has_view_permission: право на просмотр или на изменение (само право, без запретов ModelAdmin).
    pub fn can_view(&self, model: &Model) -> bool {
        self.model_perm(model, Action::View) || self.model_perm(model, Action::Change)
    }

    /// Модель видна в админке: есть права на приложение и хоть какое-то действие.
    pub fn sees(&self, model: &Model) -> bool {
        model.is_registered()
            && self.has_module(model.app)
            && (self.can_view(model) || self.can_add(model) || self.can_change(model) || self.can_delete(model))
    }
}

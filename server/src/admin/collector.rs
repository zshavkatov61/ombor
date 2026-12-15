//! Что удалится вместе с объектом: обход связей как у Collector/NestedObjects в Django.
//!
//! Внешние ключи в базе без ON DELETE, поэтому каскады делает приложение: CASCADE удаляет
//! зависимые строки, SET_NULL обнуляет ссылку, PROTECT запрещает удаление. Порядок обхода
//! связей и строк тот же, что у Django, поэтому дерево на странице подтверждения совпадает.

use std::collections::{HashMap, HashSet};

use diesel::prelude::*;
use serde::Serialize;

use super::perms::Perms;
use super::query::{self, Sql, q};
use super::registry::{Hooks, Kind, Model, OnDelete, capfirst, reverse_relations};

/// Объект: таблица модели и ключ.
type Obj = (&'static str, String);

/// Сколько строк дерева показывать: огромные каскады (тысячи движений) не рисуются целиком.
pub const MAX_NODES: usize = 1000;

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Node {
    pub label: String,
    pub text: String,
    pub url: Option<String>,
    pub children: Vec<Node>,
}

#[derive(Default)]
pub struct Collector {
    edges: HashMap<Option<Obj>, Vec<Obj>>,
    roots: Vec<Obj>,
    /// Объекты по моделям в порядке первого появления (model_objs у NestedObjects).
    seen_models: Vec<&'static str>,
    objects: HashMap<&'static str, Vec<String>>,
    object_set: HashSet<Obj>,
    /// Добавленные в удаление (data у Collector).
    data: HashSet<Obj>,
    reprs: HashMap<Obj, String>,
    pub protected: Vec<Obj>,
    /// SET_NULL: (модель, столбец, ключи строк).
    updates: Vec<(&'static str, &'static str, Vec<String>)>,
    nodes: usize,
    pub truncated: usize,
}

/// Модель по имени таблицы (у каждой модели своя таблица).
fn by_table(table: &str) -> Option<&'static Model> {
    super::registry::MODELS.iter().copied().find(|m| m.table == table)
}

impl Collector {
    /// Собирает всё, что удалится вместе с объектами модели. Корни идут в заданном порядке
    /// (порядок queryset в Django), несуществующие ключи пропускаются.
    pub fn collect(conn: &mut PgConnection, model: &'static Model, pks: &[String]) -> QueryResult<Collector> {
        let mut collector = Collector::default();
        let mut found = load_reprs(conn, model, pks)?;
        let mut roots = Vec::with_capacity(found.len());
        for pk in pks {
            if let Some(at) = found.iter().position(|(key, _)| key == pk) {
                roots.push(found.swap_remove(at));
            }
        }
        for (pk, repr) in &roots {
            collector.reprs.insert((model.table, pk.clone()), repr.clone());
        }
        let items: Vec<(String, Option<Obj>)> = roots.into_iter().map(|(pk, _)| (pk, None)).collect();
        collector.add(conn, model, items)?;
        Ok(collector)
    }

    fn add(&mut self, conn: &mut PgConnection, model: &'static Model, items: Vec<(String, Option<Obj>)>) -> QueryResult<()> {
        let mut new = Vec::new();
        for (pk, parent) in items {
            let obj: Obj = (model.table, pk.clone());
            match &parent {
                Some(parent) => self.edges.entry(Some(parent.clone())).or_default().push(obj.clone()),
                None => {
                    self.edges.entry(None).or_default().push(obj.clone());
                    self.roots.push(obj.clone());
                }
            }
            if !self.seen_models.contains(&model.table) {
                self.seen_models.push(model.table);
            }
            if self.object_set.insert(obj.clone()) {
                self.objects.entry(model.table).or_default().push(pk.clone());
            }
            if self.data.insert(obj) {
                new.push(pk);
            }
        }
        if new.is_empty() {
            return Ok(());
        }
        for (child, field) in reverse_relations(model) {
            let Kind::Fk { on_delete, .. } = field.kind else { continue };
            let rows = children(conn, child, field.column, &new)?;
            if rows.is_empty() {
                continue;
            }
            match on_delete {
                OnDelete::Cascade => {
                    let items = rows
                        .into_iter()
                        .map(|(pk, parent, repr)| {
                            self.reprs.insert((child.table, pk.clone()), repr);
                            (pk, Some((model.table, parent)))
                        })
                        .collect();
                    self.add(conn, child, items)?;
                }
                OnDelete::Protect => {
                    for (pk, _, repr) in rows {
                        let obj = (child.table, pk);
                        self.reprs.insert(obj.clone(), repr);
                        if !self.protected.contains(&obj) {
                            self.protected.push(obj);
                        }
                    }
                }
                OnDelete::SetNull => {
                    self.updates.push((child.table, field.column, rows.into_iter().map(|(pk, _, _)| pk).collect()));
                }
            }
        }
        Ok(())
    }

    fn format(&self, obj: &Obj, perms: &Perms, perms_needed: &mut Vec<String>) -> Node {
        let model = by_table(obj.0);
        let label = model.map(|m| capfirst(m.verbose)).unwrap_or_default();
        let text = self.reprs.get(obj).cloned().unwrap_or_default();
        let mut url = None;
        if let Some(model) = model
            && model.is_registered()
        {
            // Модели, которых не было в админке Django, удалялись без проверки прав.
            if !model.extra && !perms.can_delete(model) && !perms_needed.contains(&model.verbose.to_string()) {
                perms_needed.push(model.verbose.to_string());
            }
            url = Some(format!("{}{}/change/", model.url(), obj.1));
        }
        Node { label, text, url, children: Vec::new() }
    }

    fn nested_from(&mut self, obj: &Obj, seen: &mut HashSet<Obj>, perms: &Perms, perms_needed: &mut Vec<String>) -> Vec<Node> {
        if !seen.insert(obj.clone()) {
            return Vec::new();
        }
        // Права проверяются у каждого объекта, даже если строка уже не помещается на страницу.
        let mut node = self.format(obj, perms, perms_needed);
        let shown = self.nodes < MAX_NODES;
        if shown {
            self.nodes += 1;
        } else {
            self.truncated += 1;
        }
        let mut children = Vec::new();
        for child in self.edges.get(&Some(obj.clone())).cloned().unwrap_or_default() {
            children.extend(self.nested_from(&child, seen, perms, perms_needed));
        }
        if !shown {
            return Vec::new();
        }
        node.children = children;
        vec![node]
    }

    /// Дерево удаляемых объектов и типы, на удаление которых не хватает прав.
    pub fn nested(&mut self, perms: &Perms) -> (Vec<Node>, Vec<String>) {
        let mut seen = HashSet::new();
        let mut perms_needed = Vec::new();
        let mut out = Vec::new();
        for root in self.edges.get(&None).cloned().unwrap_or_default() {
            out.extend(self.nested_from(&root, &mut seen, perms, &mut perms_needed));
        }
        (out, perms_needed)
    }

    /// Краткая статистика: «Компании: 1».
    pub fn counts(&self) -> Vec<(String, usize)> {
        self.seen_models
            .iter()
            .filter_map(|table| {
                let model = by_table(table)?;
                Some((capfirst(model.plural), self.objects.get(table).map(Vec::len).unwrap_or(0)))
            })
            .collect()
    }

    /// Объекты, которые мешают удалению (PROTECT), для показа.
    pub fn protected_nodes(&self, perms: &Perms) -> Vec<Node> {
        let mut ignored = Vec::new();
        self.protected.iter().map(|obj| self.format(obj, perms, &mut ignored)).collect()
    }

    pub fn root_reprs(&self) -> Vec<(String, String)> {
        self.roots.iter().map(|obj| (obj.1.clone(), self.reprs.get(obj).cloned().unwrap_or_default())).collect()
    }

    /// Удаляет собранное в текущей транзакции. Возвращает, что сделать после фиксации.
    pub fn delete(&self, conn: &mut PgConnection) -> QueryResult<Effects> {
        let mut effects = Effects::default();
        for (table, column, pks) in &self.updates {
            let Some(model) = by_table(table) else { continue };
            let mut sql = Sql::new(format!("UPDATE {} SET {} = NULL WHERE {} = ANY(", q(table), q(column), q(model.pk.column())));
            sql.bind(Some(array(pks)), &format!("{}[]", model.pk.sql_type()));
            sql.push(")");
            sql.execute(conn)?;
        }
        for table in &self.seen_models {
            let Some(model) = by_table(table) else { continue };
            let pks: Vec<String> = self.objects.get(table).cloned().unwrap_or_default();
            if pks.is_empty() {
                continue;
            }
            side_effects(conn, model, &pks, &mut effects)?;
            let mut sql = Sql::new(format!("DELETE FROM {} WHERE {} = ANY(", q(table), q(model.pk.column())));
            sql.bind(Some(array(&pks)), &format!("{}[]", model.pk.sql_type()));
            sql.push(")");
            sql.execute(conn)?;
        }
        Ok(effects)
    }
}

/// Что сделать после удаления: файлы в хранилище удаляются после фиксации (django-cleanup).
#[derive(Default, Debug)]
pub struct Effects {
    pub files: Vec<String>,
}

fn array(pks: &[String]) -> String {
    let quoted: Vec<String> = pks.iter().map(|pk| format!("\"{}\"", pk.replace('\\', "\\\\").replace('"', "\\\""))).collect();
    format!("{{{}}}", quoted.join(","))
}

/// Сигналы Django при удалении: события кассам, завершение сессий, файлы.
fn side_effects(conn: &mut PgConnection, model: &Model, pks: &[String], effects: &mut Effects) -> QueryResult<()> {
    let column_values = |conn: &mut PgConnection, column: &str| -> QueryResult<Vec<String>> {
        let mut sql = Sql::new(format!(
            "SELECT DISTINCT {}::text AS v FROM {} WHERE {} = ANY(",
            q(column),
            q(model.table),
            q(model.pk.column())
        ));
        sql.bind(Some(array(pks)), &format!("{}[]", model.pk.sql_type()));
        sql.push(")");
        Ok(sql.strings(conn)?.into_iter().flatten().filter(|v| !v.is_empty()).collect())
    };
    match model.hooks {
        Hooks::Catalog => {
            for company in column_values(conn, "company_id")? {
                if let Ok(company) = company.parse::<i64>() {
                    crate::events::notify_catalog(conn, company)?;
                }
            }
        }
        Hooks::DeviceToken => {
            for pk in pks {
                if let Ok(id) = pk.parse::<i64>() {
                    crate::events::notify_session_ended(conn, id)?;
                }
            }
        }
        Hooks::WebSession => {
            // Удаление сессии кабинета завершает и саму сессию браузера (end_web).
            let keys = column_values(conn, "session_id")?;
            crate::web::end_sessions(conn, &keys)?;
        }
        Hooks::Release => effects.files.extend(column_values(conn, "installer")?),
        _ => {}
    }
    if model.app == "users" && model.name == "user" {
        for picture in column_values(conn, "picture")? {
            effects.files.extend(super::storage::with_variations(&picture));
        }
    }
    Ok(())
}

/// Ключи и str(obj) корневых объектов в порядке модели.
fn load_reprs(conn: &mut PgConnection, model: &Model, pks: &[String]) -> QueryResult<Vec<(String, String)>> {
    if pks.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = Sql::new(format!(
        "SELECT t.{}::text AS pk, ({}) AS repr FROM {} t WHERE t.{} = ANY(",
        q(model.pk.column()),
        query::repr_expr(model, "t"),
        q(model.table),
        q(model.pk.column())
    ));
    sql.bind(Some(array(pks)), &format!("{}[]", model.pk.sql_type()));
    sql.push(&format!(") ORDER BY {}", query::meta_order(model, "t")));
    let rows = sql.rows(conn)?;
    Ok(rows
        .into_iter()
        .map(|row| (query::text_of(row.get("pk")), query::finish_repr(model, &query::text_of(row.get("repr")))))
        .collect())
}

/// Строки модели child, ссылающиеся столбцом column на ключи parents: (ключ, родитель, str).
fn children(
    conn: &mut PgConnection,
    child: &Model,
    column: &str,
    parents: &[String],
) -> QueryResult<Vec<(String, String, String)>> {
    let parent_type = child.fields.iter().find(|f| f.column == column).map(|f| f.sql_type()).unwrap_or("bigint");
    let mut sql = Sql::new(format!(
        "SELECT t.{}::text AS pk, t.{}::text AS parent, ({}) AS repr FROM {} t WHERE t.{} = ANY(",
        q(child.pk.column()),
        q(column),
        query::repr_expr(child, "t"),
        q(child.table),
        q(column)
    ));
    sql.bind(Some(array(parents)), &format!("{parent_type}[]"));
    sql.push(&format!(") ORDER BY {}", query::meta_order(child, "t")));
    let rows = sql.rows(conn)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                query::text_of(row.get("pk")),
                query::text_of(row.get("parent")),
                query::finish_repr(child, &query::text_of(row.get("repr"))),
            )
        })
        .collect())
}

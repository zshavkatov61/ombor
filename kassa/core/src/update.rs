//! Обновление кассы.
//!
//! Новую версию загружают на сервер (админка, «Версии кассы»). Касса узнаёт о ней при обмене,
//! скачивает установщик и ставит его, только если подпись сделана нашим ключом.
//! Кассир может один раз отложить обновление на час. Потом касса не пускает в работу,
//! пока её не обновят. Незаконченный чек это не прерывает: экран ждёт пустой корзины.

use crate::db::{Db, Res, now};
use chrono::{DateTime, Local, TimeDelta};
use serde::Serialize;

/// Через сколько отложенное обновление станет обязательным.
pub fn remind_after() -> TimeDelta {
    TimeDelta::hours(1)
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Спросить: обновить сейчас или напомнить позже.
    Ask,
    /// Отложено, работать можно до remind_at.
    Later,
    /// Второе напоминание: без обновления работать нельзя.
    Must,
}

#[derive(Serialize, Debug)]
pub struct Offer {
    pub version: String,
    pub notes: String,
    pub stage: Stage,
    pub remind_at: Option<String>,
}

pub fn offer(db: &Db, version: &str, notes: &str, at: DateTime<Local>) -> Res<Offer> {
    let mut offer = Offer { version: version.into(), notes: notes.into(), stage: Stage::Ask, remind_at: None };
    if db.text("update_postponed")? != version {
        return Ok(offer);
    }
    let postponed = DateTime::parse_from_rfc3339(&db.text("update_postponed_at")?).ok();
    offer.stage = Stage::Must;
    if let Some(postponed) = postponed {
        let remind = postponed + remind_after();
        // Часы перевели назад: отсрочку этим не продлить.
        if postponed <= at && at < remind {
            offer.stage = Stage::Later;
            offer.remind_at = Some(remind.to_rfc3339());
        }
    }
    Ok(offer)
}

/// «Напомнить позже» доступно один раз на каждую версию.
pub fn postpone(db: &Db, version: &str) -> Res<()> {
    if db.text("update_postponed")? == version {
        return Err(crate::t!("Обновление уже откладывали. Обновите кассу, чтобы продолжить работу."));
    }
    db.set("update_postponed", version)?;
    db.set("update_postponed_at", &now())
}

/// Адрес, по которому updater Tauri спрашивает сервер. Переменные подставляет сам плагин.
pub fn endpoint(server: &str) -> String {
    format!("{server}/api/v1/kassa/update?version={{{{current_version}}}}&target={{{{target}}}}&arch={{{{arch}}}}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Db {
        Db::memory().unwrap()
    }

    #[test]
    fn later_only_once_then_must() {
        let db = db();
        let start = Local::now();
        assert_eq!(offer(&db, "0.2.0", "", start).unwrap().stage, Stage::Ask);
        postpone(&db, "0.2.0").unwrap();
        assert_eq!(offer(&db, "0.2.0", "", Local::now()).unwrap().stage, Stage::Later);
        assert!(postpone(&db, "0.2.0").is_err());
        let after = Local::now() + remind_after() + TimeDelta::seconds(1);
        assert_eq!(offer(&db, "0.2.0", "", after).unwrap().stage, Stage::Must);
        // Перевод часов назад не продлевает отсрочку.
        let before = Local::now() - TimeDelta::hours(3);
        assert_eq!(offer(&db, "0.2.0", "", before).unwrap().stage, Stage::Must);
    }

    #[test]
    fn next_version_can_be_postponed_again() {
        let db = db();
        postpone(&db, "0.2.0").unwrap();
        assert_eq!(offer(&db, "0.3.0", "", Local::now()).unwrap().stage, Stage::Ask);
        postpone(&db, "0.3.0").unwrap();
        assert_eq!(offer(&db, "0.3.0", "", Local::now()).unwrap().stage, Stage::Later);
    }

    #[test]
    fn endpoint_keeps_plugin_variables() {
        assert_eq!(
            endpoint("https://ombor.uz"),
            "https://ombor.uz/api/v1/kassa/update?version={{current_version}}&target={{target}}&arch={{arch}}"
        );
    }
}

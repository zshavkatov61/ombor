//! Профиль вошедшего: окно по щелчку на имени в верхней строке.
//!
//! На связи всё берётся с сервера (GET profile). Без связи окно показывает то, что программа
//! запомнила при входе, и честно говорит, что это данные с прошлого входа. Пароль меняет только
//! сервер (POST password): старый и новый пароль уходят этим запросом и нигде не сохраняются.

use crate::api::Fail;
use crate::db::{Db, Res};
use crate::{msg, t};
use serde_json::{Value, json};

/// Ключи перевода; на экран — kassa::i18n::t(…).
pub const OFFLINE_NOTE: &str = msg!("Нет связи: данные с прошлого входа");
const REFUSED_NOTE: &str = msg!("Сервер не прислал профиль: данные с прошлого входа");
/// Смену пароля проверяет сервер, без связи её не сделать.
pub const PASSWORD_OFFLINE: &str = msg!("Нет связи с сервером: пароль меняется только на связи");

/// Как назвать вошедшего, так же, как сервер: «Кассир» или «Менеджер» в магазине,
/// «Сотрудник склада» или «Менеджер» на складе.
pub fn role_label(role: &str, manager: bool) -> String {
    match (role, manager) {
        (_, true) => t!("Менеджер"),
        ("warehouse", false) => t!("Сотрудник склада"),
        _ => t!("Кассир"),
    }
}

/// Что программа запомнила при входе.
#[derive(Debug, Default, PartialEq)]
pub struct Local {
    pub name: String,
    pub role: String,
    pub manager: bool,
    pub place: String,
    pub company: String,
    pub device: String,
    /// Номер компьютера (device_uuid): по нему компьютер ищут в админке.
    pub device_uuid: String,
    pub server: String,
}

impl Local {
    pub fn read(db: &Db) -> Res<Local> {
        Ok(Local {
            name: db.text("cashier")?,
            // Старые входы без роли были кассами.
            role: if db.text("role")? == "warehouse" { "warehouse".into() } else { "store".into() },
            manager: crate::sync::is_manager(db)?,
            place: db.text("store")?,
            company: db.text("company")?,
            device: db.text("device")?,
            device_uuid: db.text("device_uuid")?,
            server: db.text("server")?,
        })
    }

    fn json(&self, note: &str) -> Value {
        json!({
            "online": false, "note": crate::i18n::t(note),
            "name": self.name, "username": "", "role": self.role, "role_label": role_label(&self.role, self.manager),
            "manager": self.manager, "place": self.place, "place_kind": self.role, "company": self.company,
            "device": self.device, "device_uuid": self.device_uuid, "server": self.server, "logged_in_at": null, "last_login": null,
        })
    }
}

/// Профиль для окна. Сервер ответил — его данные и адрес сервера; нет связи или сервер профиль
/// не отдал (например, старый сервер) — запомненное при входе с пометкой. Завершённая сессия —
/// ошибка: обмен сам вернёт программу на вход.
pub fn shown(local: &Local, answer: Result<Value, Fail>) -> Res<Value> {
    match answer {
        Ok(mut fresh) if fresh.is_object() => {
            fresh["online"] = true.into();
            fresh["note"] = "".into();
            fresh["server"] = local.server.clone().into();
            fresh["device_uuid"] = local.device_uuid.clone().into();
            Ok(fresh)
        }
        Ok(_) | Err(Fail::Refused(_)) => Ok(local.json(REFUSED_NOTE)),
        Err(Fail::Offline(_)) => Ok(local.json(OFFLINE_NOTE)),
        Err(Fail::Denied(reason)) => Err(reason),
    }
}

/// Тело смены пароля. Живёт, только пока идёт запрос.
pub fn password_body(old: &str, new: &str) -> Value {
    json!({"old_password": old, "new_password": new})
}

/// Ошибка смены пароля для окна: тексты сервера как есть, без связи объясняем, почему нельзя.
pub fn password_fail(problem: Fail) -> String {
    match problem {
        Fail::Offline(_) => crate::i18n::t(PASSWORD_OFFLINE),
        other => other.text(),
    }
}

/// Что сказать после смены: ответ сервера, а если он пустой, то своими словами.
pub fn changed(answer: &Value) -> String {
    answer["detail"].as_str().filter(|text| !text.is_empty()).map_or_else(|| t!("Пароль изменён."), str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remembered() -> Local {
        let db = Db::memory().unwrap();
        for (key, value) in [
            ("cashier", "Анна"),
            ("role", "store"),
            ("manager", ""),
            ("store", "Магазин Чиланзар"),
            ("company", "ООО Омбор"),
            ("device", "Касса 1"),
            ("device_uuid", "d3fda260-10dd-439b-aba4-cb79c39a3b7b"),
            ("server", "https://ombor.uz"),
        ] {
            db.set(key, value).unwrap();
        }
        Local::read(&db).unwrap()
    }

    #[test]
    fn roles_are_named_like_on_the_server() {
        assert_eq!(role_label("store", false), "Кассир");
        assert_eq!(role_label("store", true), "Менеджер");
        assert_eq!(role_label("warehouse", false), "Сотрудник склада");
        assert_eq!(role_label("warehouse", true), "Менеджер");
        // Вход до того, как программа узнала роль, был кассой.
        let db = Db::memory().unwrap();
        assert_eq!(Local::read(&db).unwrap().role, "store");
    }

    #[test]
    fn online_profile_comes_from_the_server() {
        let local = remembered();
        let server = json!({"name": "Анна Каримова", "username": "anna", "role_label": "Менеджер", "manager": true, "logged_in_at": "2026-12-16T05:00:00+00:00"});
        let profile = shown(&local, Ok(server)).unwrap();
        assert_eq!(
            (&profile["online"], &profile["note"], &profile["server"]),
            (&json!(true), &json!(""), &json!("https://ombor.uz"))
        );
        // Номер компьютера сервер в профиле не присылает: он свой, с этого компьютера.
        assert_eq!(profile["device_uuid"], "d3fda260-10dd-439b-aba4-cb79c39a3b7b");
        assert_eq!(
            (&profile["name"], &profile["role_label"], &profile["manager"]),
            (&json!("Анна Каримова"), &json!("Менеджер"), &json!(true))
        );
    }

    #[test]
    fn offline_profile_is_what_the_login_remembered() {
        let local = remembered();
        let profile = shown(&local, Err(Fail::Offline("Нет связи с сервером (timeout)".into()))).unwrap();
        assert_eq!(
            profile,
            json!({
                "online": false, "note": OFFLINE_NOTE, "name": "Анна", "username": "", "role": "store", "role_label": "Кассир",
                "manager": false, "place": "Магазин Чиланзар", "place_kind": "store", "company": "ООО Омбор", "device": "Касса 1",
                "device_uuid": "d3fda260-10dd-439b-aba4-cb79c39a3b7b", "server": "https://ombor.uz", "logged_in_at": null, "last_login": null,
            })
        );
        // Старый сервер без профиля: тоже запомненное, но с другой пометкой.
        let old = shown(&local, Err(Fail::Refused("Нет такого адреса".into()))).unwrap();
        assert_eq!((&old["online"], &old["note"]), (&json!(false), &json!(REFUSED_NOTE)));
        assert_eq!(shown(&local, Ok(json!(null))).unwrap()["note"], REFUSED_NOTE);
        // Сессию завершили: это ошибка, а не профиль.
        assert_eq!(
            shown(&local, Err(Fail::Denied("Сессия кассы завершена. Войдите заново".into()))),
            Err("Сессия кассы завершена. Войдите заново".into())
        );
    }

    #[test]
    fn password_change_needs_the_server() {
        assert_eq!(password_body("old 1", " new "), json!({"old_password": "old 1", "new_password": " new "}));
        assert_eq!(password_fail(Fail::Offline("Связь прервалась, сервер мог не получить запрос".into())), PASSWORD_OFFLINE);
        let refused = "Ваш старый пароль введен неправильно. Пожалуйста, введите его снова";
        assert_eq!(password_fail(Fail::Refused(refused.into())), refused);
        assert_eq!(changed(&json!({"detail": "Пароль изменён."})), "Пароль изменён.");
        assert_eq!(changed(&json!({})), "Пароль изменён.");
    }
}

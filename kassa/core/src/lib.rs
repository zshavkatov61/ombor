//! Касса Ombor без экрана: база, обмен с сервером, связь, печать и сама касса (app::Kassa),
//! которой пользуется окно программы (src-tauri) и пользуется любой другой экран.

pub mod api;
pub mod app;
pub mod db;
pub mod fiscal;
pub mod goods;
pub mod i18n;
pub mod link;
pub mod num;
pub mod printer;
pub mod profile;
pub mod receive;
pub mod supply;
pub mod sync;
pub mod update;

use std::sync::OnceLock;
use tokio::runtime::Runtime;

/// Потоки tokio кассы: в них работает сокет (link.rs). Окно на Tauri отдаёт их себе
/// (tauri::async_runtime::set), и команды экрана выполняются в них же.
pub fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| Runtime::new().expect("не удалось запустить потоки tokio"))
}

//! Значки линиями 24×24, как lineIcon и TAB_ICONS в app.js: вкладки (видны в оформлениях с меню из
//! значков), «Убрать» (×), «Стереть» на цифрах «Ленты» и коробка товара у Деловой. Без заливки,
//! линия цвета текста.

use crate::shell::Tab;

pub const REMOVE: &str = "kassa/icon-remove.svg";
pub const ERASE: &str = "kassa/icon-erase.svg";
pub const PACKAGE: &str = "kassa/icon-package.svg";

/// Путь значка вкладки для svg().path(..).
pub fn tab(tab: Tab) -> &'static str {
    match tab {
        Tab::Sale => "kassa/tab-sale.svg",
        Tab::Order => "kassa/tab-order.svg",
        Tab::Supply => "kassa/tab-supply.svg",
        Tab::Goods => "kassa/tab-goods.svg",
        Tab::History => "kassa/tab-history.svg",
        Tab::Settings => "kassa/tab-settings.svg",
        Tab::Receive => "kassa/tab-receive.svg",
        Tab::Docs => "kassa/tab-docs.svg",
    }
}

/// Линии значка (атрибут d у path).
fn paths(path: &str) -> Option<&'static [&'static str]> {
    Some(match path {
        "kassa/tab-sale.svg" => &["M6 3h12v18l-3-2-3 2-3-2-3 2z", "M9 8h6M9 12h6"],
        "kassa/tab-order.svg" => &[
            "M3 7h11v9H3z",
            "M14 10h4l3 3v3h-7",
            "M5.4 18a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0",
            "M15.4 18a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0",
        ],
        "kassa/tab-supply.svg" => &["M4 13l2-8h12l2 8v6H4z", "M4 13h5l1 2h4l1-2h5"],
        "kassa/tab-goods.svg" => &["M3 12V4h8l10 10-8 8z", "M7.5 8.5h.01"],
        "kassa/tab-history.svg" => &["M4 3h16v18H4z", "M8 8h8M8 12h8M8 16h4"],
        "kassa/tab-settings.svg" => &[
            "M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6",
            "M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1",
        ],
        "kassa/tab-receive.svg" | PACKAGE => &["M21 8l-9-5-9 5 9 5 9-5z", "M3 8v8l9 5 9-5V8", "M12 13v8"],
        "kassa/tab-docs.svg" => &["M7 3h8l4 4v14H7z", "M15 3v4h4", "M10 12h6M10 16h6"],
        REMOVE => &["M6 6l12 12M18 6L6 18"],
        // Клавиша «стереть» (⌫): стрелка-плашка с крестиком.
        ERASE => &["M9 5h11a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H9l-6-7z", "M12 9l6 6M18 9l-6 6"],
        _ => return None,
    })
}

/// SVG значка по пути (AssetSource в main.rs); чужой путь — None.
pub fn svg(path: &str) -> Option<String> {
    let lines = paths(path)?;
    let body: String = lines.iter().map(|d| format!(r#"<path d="{d}"/>"#)).collect();
    Some(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#
    ))
}

#[cfg(test)]
mod tests {
    use super::{ERASE, PACKAGE, REMOVE, svg, tab};
    use crate::shell::Tab;

    #[test]
    fn every_tab_and_button_has_its_icon() {
        let tabs = [Tab::Sale, Tab::Order, Tab::Supply, Tab::Goods, Tab::History, Tab::Settings, Tab::Receive, Tab::Docs];
        for path in tabs.map(tab).into_iter().chain([REMOVE, ERASE, PACKAGE]) {
            let text = svg(path).unwrap_or_default();
            assert!(text.starts_with("<svg") && text.contains("<path d="), "{path}");
        }
        assert!(svg("icons/check.svg").is_none());
    }
}

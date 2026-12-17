//! Тема кабинета: светлая, тёмная или как в системе. Выбор лежит в cookie браузера.

mod common;
#[path = "cabinet_support/mod.rs"]
mod support;

use common::*;
use support::*;

const SYSTEM: &str = "media=\"screen and (prefers-color-scheme: dark)\" data-dark>";
const DARK: &str = "media=\"screen\" data-dark>";
const LIGHT: &str = "media=\"not all\" data-dark>";

fn pressed(page: &Page, theme: &str) -> bool {
    page.contains(&format!("name=\"theme\" value=\"{theme}\" title=\"")) && {
        let at = page.text.find(&format!("value=\"{theme}\"")).unwrap();
        page.text[at..].split('>').next().unwrap().contains("aria-pressed=\"true\"")
    }
}

fn theme_cookie(page: &Page) -> Option<String> {
    page.headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("ombor_theme="))
        .map(str::to_string)
}

#[tokio::test]
async fn without_a_choice_the_page_follows_the_system() {
    let page = Browser::new().get("/login/").await;
    assert!(page.contains(SYSTEM), "{}", page.text);
    assert!(page.contains("<meta name=\"color-scheme\" content=\"light dark\">"), "{}", page.text);
    // На входе — значки темы рядом с языком; выбран «как в системе».
    assert!(page.contains("<div class=\"entry-tools\">") && page.contains("<form class=\"theme entry-theme\""), "{}", page.text);
    assert!(pressed(&page, "system") && !pressed(&page, "dark") && !pressed(&page, "light"), "{}", page.text);
}

#[tokio::test]
async fn choice_is_kept_in_a_cookie_and_shown_on_every_page() {
    let w = make_world();
    let boss = Browser::force_login(&w.boss);
    let page = boss.post("/theme/", &[("theme", "dark"), ("next", "/stock/?q=tea")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(page.location.as_deref(), Some("/stock/?q=tea"));
    let cookie = theme_cookie(&page).unwrap();
    assert!(cookie.starts_with("ombor_theme=dark;") && cookie.contains("Max-Age=31536000") && cookie.contains("SameSite=Lax"), "{cookie}");

    let stock = boss.get("/stock/").await;
    assert!(stock.contains(DARK) && stock.contains("content=\"dark\""), "{}", stock.text);
    // Меню слева: переключатель после языка, тёмная нажата.
    assert!(stock.contains("<form class=\"theme\" method=\"post\" action=\"/theme/\""), "{}", stock.text);
    assert!(pressed(&stock, "dark") && !pressed(&stock, "system"));
    // В профиле — с подписями.
    let profile = boss.get("/profile/").await;
    assert!(profile.contains("Тема кабинета") && profile.contains("class=\"theme profile-theme\""), "{}", profile.text);

    let page = boss.post("/theme/", &[("theme", "light"), ("next", "/profile/")]).await;
    assert!(theme_cookie(&page).unwrap().starts_with("ombor_theme=light;"));
    let profile = boss.get("/profile/").await;
    assert!(profile.contains(LIGHT) && profile.contains("content=\"light\"") && pressed(&profile, "light"));

    // «Как в системе» стирает cookie.
    let page = boss.post("/theme/", &[("theme", "system"), ("next", "/profile/")]).await;
    let cookie = theme_cookie(&page).unwrap();
    assert!(cookie.starts_with("ombor_theme=;") && cookie.contains("Max-Age=0"), "{cookie}");
    let profile = boss.get("/profile/").await;
    assert!(profile.contains(SYSTEM) && pressed(&profile, "system"), "{}", profile.text);
}

#[tokio::test]
async fn switch_is_a_csrf_post_with_a_safe_return() {
    let guest = Browser::new();
    assert_eq!(guest.get("/theme/").await.status, 405);
    // Чужой адрес возврата и непонятная тема: на главную, cookie не трогается.
    let page = guest.post("/theme/", &[("theme", "sepia"), ("next", "https://evil.example/")]).await;
    assert_eq!(page.status, 302);
    assert_eq!(page.location.as_deref(), Some("/"));
    assert!(theme_cookie(&page).is_none());
    // Без CSRF — отказ, как у остальных форм.
    let page = guest.post_raw("/theme/", &[("theme", "dark")]).await;
    assert_eq!(page.status, 403);
    assert!(theme_cookie(&page).is_none());
    // Гость тоже выбирает тему: страница входа уже тёмная.
    let page = guest.post("/theme/", &[("theme", "dark"), ("next", "/login/")]).await;
    assert_eq!(page.location.as_deref(), Some("/login/"));
    let login = guest.get("/login/").await;
    assert!(login.contains(DARK) && pressed(&login, "dark"), "{}", login.text);
    // Испорченная cookie — как в системе.
    let other = Browser::new();
    other.jar.add_cookie_str("ombor_theme=purple; Path=/", &server().base.parse().unwrap());
    assert!(other.get("/login/").await.contains(SYSTEM));
}

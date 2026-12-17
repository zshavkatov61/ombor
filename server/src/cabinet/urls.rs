//! Адреса кабинета: те же пути и имена, что в cabinet/urls.py.
//!
//! Имя адреса нужно шаблонам (функция `url`, как `{% url %}` в Django) и меню: пункт меню
//! подсвечивается по первому слову имени текущего адреса («receipts_new» → «receipts»).

/// Имя адреса и путь. `{pk}` — число (`<int:pk>`), `{kind}` — один из видов маршрута.
pub const URLS: &[(&str, &str)] = &[
    ("home", "/"),
    ("login", "/login/"),
    ("logout", "/logout/"),
    ("signup", "/signup/"),
    ("signup_sent", "/signup/sent/"),
    ("stock", "/stock/"),
    ("goods", "/goods/"),
    ("lookup", "/lookup/"),
    ("lines_import", "/lines/import/"),
    ("lines_template", "/lines/template/"),
    ("products", "/products/"),
    ("products_new", "/products/new/"),
    ("products_excel", "/products/excel/"),
    ("products_import", "/products/import/"),
    ("products_edit", "/products/{pk}/"),
    ("receipts", "/receipts/"),
    ("receipts_new", "/receipts/new/"),
    ("receipts_detail", "/receipts/{pk}/"),
    ("receipts_cancel", "/receipts/{pk}/cancel/"),
    ("transfers", "/transfers/"),
    ("transfers_new", "/transfers/new/"),
    ("transfers_detail", "/transfers/{pk}/"),
    ("adjustments", "/adjustments/"),
    ("adjustments_new", "/adjustments/new/{kind}/"),
    ("adjustments_detail", "/adjustments/{pk}/"),
    ("sales", "/sales/"),
    ("sales_detail", "/sales/{pk}/"),
    ("places", "/places/"),
    ("places_new", "/places/new/{kind}/"),
    ("places_detail", "/places/{pk}/"),
    ("places_password", "/places/users/{pk}/password/"),
    ("places_user_toggle", "/places/users/{pk}/toggle/"),
    ("places_user_manager", "/places/users/{pk}/manager/"),
    ("places_device_toggle", "/places/devices/{pk}/toggle/"),
    ("sessions", "/sessions/"),
    ("sessions_end", "/sessions/{kind}/{pk}/end/"),
    ("sessions_others", "/sessions/end-others/"),
    ("profile", "/profile/"),
    ("language", "/language/"),
    ("theme", "/theme/"),
];

/// Допустимые виды в адресе (re_path в Django).
pub fn kinds(name: &str) -> &'static [&'static str] {
    match name {
        "adjustments_new" => &["writeoff", "count", "add"],
        "places_new" => &["warehouse", "store"],
        "sessions_end" => &["web", "app"],
        _ => &[],
    }
}

fn is_pk(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// reverse(): путь по имени и аргументам. None, если имени нет или аргументы не подходят
/// (NoReverseMatch в Django).
pub fn reverse(name: &str, args: &[String]) -> Option<String> {
    let pattern = URLS.iter().find(|(n, _)| *n == name)?.1;
    let mut args = args.iter();
    let mut out = String::new();
    for part in pattern.split_inclusive('/') {
        let (segment, slash) = part.strip_suffix('/').map(|s| (s, "/")).unwrap_or((part, ""));
        match segment {
            "{pk}" => {
                let value = args.next()?;
                if !is_pk(value) {
                    return None;
                }
                out.push_str(value);
            }
            "{kind}" => {
                let value = args.next()?;
                if !kinds(name).contains(&value.as_str()) {
                    return None;
                }
                out.push_str(value);
            }
            other => out.push_str(other),
        }
        out.push_str(slash);
    }
    if args.next().is_some() {
        return None;
    }
    Some(out)
}

/// Имя адреса, которому соответствует путь (resolve). Нужен для APPEND_SLASH.
pub fn resolve(path: &str) -> Option<&'static str> {
    let parts: Vec<&str> = path.split('/').collect();
    URLS.iter()
        .find(|(name, pattern)| {
            let expected: Vec<&str> = pattern.split('/').collect();
            expected.len() == parts.len()
                && expected.iter().zip(&parts).all(|(want, got)| match *want {
                    "{pk}" => is_pk(got),
                    "{kind}" => kinds(name).contains(got),
                    literal => literal == *got,
                })
        })
        .map(|(name, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_and_resolve_like_django() {
        assert_eq!(reverse("home", &[]).as_deref(), Some("/"));
        assert_eq!(reverse("products_edit", &["12".into()]).as_deref(), Some("/products/12/"));
        assert_eq!(reverse("sessions_end", &["web".into(), "7".into()]).as_deref(), Some("/sessions/web/7/end/"));
        assert_eq!(reverse("places_new", &["store".into()]).as_deref(), Some("/places/new/store/"));
        assert_eq!(reverse("places_new", &["shop".into()]), None);
        assert_eq!(reverse("products_edit", &["x".into()]), None);
        assert_eq!(reverse("products_edit", &[]), None);
        assert_eq!(reverse("stock", &["1".into()]), None);
        assert_eq!(reverse("nope", &[]), None);
        assert_eq!(resolve("/products/12/"), Some("products_edit"));
        assert_eq!(resolve("/products/new/"), Some("products_new"));
        assert_eq!(resolve("/adjustments/new/count/"), Some("adjustments_new"));
        assert_eq!(resolve("/adjustments/new/other/"), None);
        assert_eq!(resolve("/adjustments/new/add/"), Some("adjustments_new"));
        assert_eq!(reverse("places_user_manager", &["7".into()]).as_deref(), Some("/places/users/7/manager/"));
        assert_eq!(resolve("/sessions/end-others/"), Some("sessions_others"));
        assert_eq!(resolve("/stock"), None);
        assert_eq!(resolve("/"), Some("home"));
    }
}

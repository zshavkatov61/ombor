//! Проверка новых паролей, как AUTH_PASSWORD_VALIDATORS в Django: похожесть на логин,
//! длина не меньше 8, не из списка распространённых, не только цифры. Тексты те же.

use std::sync::OnceLock;

pub const MIN_LENGTH: usize = 8;
const MAX_SIMILARITY: f64 = 0.7;

/// Список CommonPasswordValidator из Django, в нижнем регистре и отсортирован побайтно.
static COMMON: &str = include_str!("common-passwords.txt");

fn common() -> &'static [&'static str] {
    static LIST: OnceLock<Vec<&'static str>> = OnceLock::new();
    LIST.get_or_init(|| COMMON.lines().collect())
}

/// Ошибки по порядку валидаторов Django. Пустой список: пароль подходит.
/// username передают формы, которые знают пользователя (админка); кабинет вызывает без него.
pub fn validate(password: &str, username: Option<&str>) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some(username) = username
        && too_similar(password, username)
    {
        errors.push("Введённый пароль слишком похож на Имя пользователя.".to_string());
    }
    if password.chars().count() < MIN_LENGTH {
        errors.push(format!("Введённый пароль слишком короткий. Он должен состоять из как минимум {MIN_LENGTH} символов."));
    }
    let lowered = password.trim().to_lowercase();
    if common().binary_search(&lowered.as_str()).is_ok() {
        errors.push("Введённый пароль слишком широко распространён.".to_string());
    }
    if !password.is_empty() && password.chars().all(char::is_numeric) {
        errors.push("Введённый пароль состоит только из цифр.".to_string());
    }
    errors
}

/// UserAttributeSimilarityValidator: части логина и логин целиком против пароля, quick_ratio ≥ 0.7.
fn too_similar(password: &str, value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let password = password.to_lowercase();
    let value = value.to_lowercase();
    let mut parts: Vec<String> = value.split(|c: char| !(c.is_alphanumeric() || c == '_')).map(str::to_string).collect();
    parts.push(value.clone());
    parts.iter().any(|part| !exceeds_length_ratio(&password, part) && quick_ratio(&password, part) >= MAX_SIMILARITY)
}

fn exceeds_length_ratio(password: &str, value: &str) -> bool {
    let pwd_len = password.chars().count() as f64;
    let value_len = value.chars().count() as f64;
    pwd_len >= 10.0 * value_len && value_len < MAX_SIMILARITY / 2.0 * pwd_len
}

/// difflib.SequenceMatcher(a, b).quick_ratio(): верхняя оценка по совпадающим символам.
fn quick_ratio(a: &str, b: &str) -> f64 {
    use std::collections::HashMap;
    let mut available: HashMap<char, i64> = HashMap::new();
    for ch in b.chars() {
        *available.entry(ch).or_default() += 1;
    }
    let mut matches = 0;
    for ch in a.chars() {
        let left = available.entry(ch).or_default();
        if *left > 0 {
            matches += 1;
        }
        *left -= 1;
    }
    let length = a.chars().count() + b.chars().count();
    if length == 0 { 1.0 } else { 2.0 * matches as f64 / length as f64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ответы Django 5.2 (ru) на те же пароли для пользователя magazin1.
    #[test]
    fn same_answers_as_django() {
        let user = Some("magazin1");
        assert_eq!(
            validate("abc", user),
            [
                "Введённый пароль слишком короткий. Он должен состоять из как минимум 8 символов.",
                "Введённый пароль слишком широко распространён."
            ]
        );
        assert_eq!(
            validate("12345678", user),
            ["Введённый пароль слишком широко распространён.", "Введённый пароль состоит только из цифр."]
        );
        assert_eq!(validate("password", user), ["Введённый пароль слишком широко распространён."]);
        assert_eq!(validate("magazin1x", user), ["Введённый пароль слишком похож на Имя пользователя."]);
        assert!(validate("Ахмад1234", user).is_empty());
        assert_eq!(validate("Qw", user), ["Введённый пароль слишком короткий. Он должен состоять из как минимум 8 символов."]);
        assert!(validate("magazin1x", None).is_empty());
    }
}

//! Тексты для перевода в исходниках кассы и чтение каталогов. Общее для проверки (tests/i18n.rs)
//! и для сборки каталогов (examples/i18n.rs).
//!
//! Ищутся вызовы с ключом в кавычках: в ui/*.js — t("…") и tn(n, "…"); в Rust (core, src-tauri,
//! gpui) — t!("…"), tn!(n, "…") и msg!("…"). Комментарии и строки пропускаются. Вызов без
//! строки в кавычках (t(name), t(`…${x}`)) — ошибка: такой текст в каталог не попадёт.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Папка kassa/.
pub fn kassa_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

pub const LOCALES: [&str; 4] = ["en", "uz", "uz-Cyrl", "uz-new"];

pub fn catalog_path(locale: &str) -> PathBuf {
    kassa_dir().join("i18n").join(format!("{locale}.json"))
}

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

/// Исходники, где ищутся тексты: экран Tauri, core, оболочка Tauri и окно на GPUI.
pub fn sources() -> Vec<PathBuf> {
    let kassa = kassa_dir();
    let mut out = vec![];
    files(&kassa.join("ui"), "js", &mut out);
    for dir in ["core/src", "src-tauri/src", "gpui/src"] {
        files(&kassa.join(dir), "rs", &mut out);
    }
    out
}

/// Найденный ключ: текст, файл и строка.
#[derive(Debug, Clone)]
pub struct Found {
    pub msgid: String,
    pub file: String,
    pub line: usize,
}

/// Все ключи из исходников и ошибки (вызов без строки в кавычках).
pub fn scan_all() -> (Vec<Found>, Vec<String>) {
    let (mut found, mut problems) = (vec![], vec![]);
    let kassa = kassa_dir();
    for path in sources() {
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.strip_prefix(&kassa).unwrap_or(&path).display().to_string();
        let rust = path.extension().is_some_and(|e| e == "rs");
        let (keys, bad) = scan(&text, rust);
        found.extend(keys.into_iter().map(|(msgid, line)| Found { msgid, file: name.clone(), line }));
        problems.extend(bad.into_iter().map(|line| format!("{name}:{line}: ключ перевода не строка в кавычках")));
    }
    (found, problems)
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Строка в кавычках с позиции i (там стоит "). Возвращает текст и позицию после закрывающей.
fn literal(chars: &[char], mut i: usize) -> (String, usize) {
    let quote = chars[i];
    let mut text = String::new();
    i += 1;
    while i < chars.len() && chars[i] != quote {
        if chars[i] == '\\' && i + 1 < chars.len() {
            i += 1;
            text.push(match chars[i] {
                'n' => '\n',
                't' => '\t',
                other => other,
            });
        } else {
            text.push(chars[i]);
        }
        i += 1;
    }
    (text, i + 1)
}

/// Ключи файла: (текст, номер строки) и номера строк с ошибками.
pub fn scan(text: &str, rust: bool) -> (Vec<(String, usize)>, Vec<usize>) {
    let chars: Vec<char> = text.chars().collect();
    let line_of = |i: usize| chars[..i].iter().filter(|c| **c == '\n').count() + 1;
    let (mut keys, mut bad) = (vec![], vec![]);
    // JS: шаблонные строки, внутри ${…} снова код. None — шаблонная строка, Some(n) — код с n
    // открытыми фигурными скобками.
    let mut stack: Vec<Option<usize>> = vec![Some(0)];
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let Some(braces) = *stack.last().unwrap() else {
            match c {
                '`' => {
                    stack.pop();
                    i += 1;
                }
                '\\' => i += 2,
                '$' if next == Some('{') => {
                    stack.push(Some(0));
                    i += 2;
                }
                _ => i += 1,
            }
            continue;
        };
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if c == '"' || (!rust && c == '\'') {
            i = literal(&chars, i).1;
            continue;
        }
        if !rust {
            match c {
                '`' => stack.push(None),
                '{' => *stack.last_mut().unwrap() = Some(braces + 1),
                '}' if braces == 0 && stack.len() > 1 => {
                    stack.pop();
                }
                '}' => *stack.last_mut().unwrap() = Some(braces.saturating_sub(1)),
                _ => {}
            }
            if matches!(c, '`' | '{' | '}') {
                i += 1;
                continue;
            }
        }
        if rust && c == 'r' && !chars[..i].last().is_some_and(|p| ident(*p)) && matches!(next, Some('"' | '#')) {
            // r"…" и r#"…"#
            let hashes = chars[i + 1..].iter().take_while(|c| **c == '#').count();
            if chars.get(i + 1 + hashes) == Some(&'"') {
                let mut j = i + 2 + hashes;
                while j < chars.len()
                    && !(chars[j] == '"' && chars[j + 1..].iter().take(hashes).filter(|c| **c == '#').count() == hashes)
                {
                    j += 1;
                }
                i = j + 1 + hashes;
                continue;
            }
        }
        if rust && c == '\'' {
            // Знак '"' или '\'' — не начало строки; 'a — время жизни.
            if next == Some('\\') {
                i += 2;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
                i += 1;
            } else if chars.get(i + 2) == Some(&'\'') {
                i += 3;
            } else {
                i += 1;
            }
            continue;
        }
        if ident(c) && !chars[..i].last().is_some_and(|p| ident(*p) || *p == '.') {
            let start = i;
            while i < chars.len() && ident(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let call = if rust {
                matches!(word.as_str(), "t" | "tn" | "msg") && chars.get(i) == Some(&'!') && chars.get(i + 1) == Some(&'(')
            } else {
                let before: String = chars[start.saturating_sub(12)..start].iter().collect();
                matches!(word.as_str(), "t" | "tn") && chars.get(i) == Some(&'(') && !before.trim_end().ends_with("function")
            };
            if !call {
                continue;
            }
            let mut j = i + if rust { 2 } else { 1 };
            if word == "tn" {
                // Первый аргумент — число: до запятой на верхнем уровне.
                let mut depth = 0;
                while j < chars.len() {
                    match chars[j] {
                        '(' | '[' | '{' => depth += 1,
                        ')' | ']' | '}' => depth -= 1,
                        ',' if depth == 0 => break,
                        _ => {}
                    }
                    j += 1;
                }
                j += 1;
            }
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if chars.get(j) == Some(&'"') {
                let (msgid, end) = literal(&chars, j);
                keys.push((msgid, line_of(start)));
                i = end;
            } else if !(rust && chars.get(j) == Some(&'$')) {
                // $msgid — определение макроса.
                bad.push(line_of(start));
            }
            continue;
        }
        i += 1;
    }
    (keys, bad)
}

/// Подстановки {name} в тексте.
pub fn placeholders(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) if close > 0 && after[..close].chars().all(|c| c.is_alphanumeric() || c == '_') => {
                out.insert(after[..close].to_string());
                rest = &after[close + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

/// Каталог в порядке файла.
pub fn read_catalog(locale: &str) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(catalog_path(locale)).unwrap_or_else(|_| "{}".into());
    parse_ordered(&text).unwrap_or_else(|e| panic!("{locale}.json: {e}"))
}

pub fn parse_ordered(text: &str) -> Result<Vec<(String, String)>, String> {
    use serde::de::{Deserializer, MapAccess, Visitor};
    struct Ordered;
    impl<'de> Visitor<'de> for Ordered {
        type Value = Vec<(String, String)>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("объект { \"ключ\": \"перевод\" }")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = vec![];
            while let Some(pair) = map.next_entry::<String, String>()? {
                out.push(pair);
            }
            Ok(out)
        }
    }
    let mut de = serde_json::Deserializer::from_str(text);
    de.deserialize_map(Ordered).map_err(|e| e.to_string())
}

/// Каталог в файл: по ключу на строку, без экранирования кириллицы.
pub fn write_catalog(locale: &str, entries: &[(String, String)]) {
    let mut out = String::from("{\n");
    for (n, (key, value)) in entries.iter().enumerate() {
        let comma = if n + 1 < entries.len() { "," } else { "" };
        out.push_str(&format!("  {}: {}{comma}\n", serde_json::to_string(key).unwrap(), serde_json::to_string(value).unwrap()));
    }
    out.push_str("}\n");
    std::fs::write(catalog_path(locale), out).unwrap();
}

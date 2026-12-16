//! Фильтры и функции шаблонов кабинета (templatetags/ombor.py, humanize.naturaltime, {% url %}).
//!
//! Общие фильтры `qty` и `money` из web/templates.rs форматируют иначе (узкий пробел, копейки
//! с нулями), поэтому числа кабинета идут через `cab_qty` и `cab_money` с правилами Django:
//! неразрывный пробел между разрядами, запятая, «−» вместо минуса, без лишних нулей.

use std::str::FromStr;

use chrono::{Datelike, NaiveDate, Timelike};
use minijinja::value::{Kwargs, Rest, Value};
use minijinja::{Environment, Error, ErrorKind, State};
use rust_decimal::{Decimal, RoundingStrategy};

use super::pyfmt::{escape, urlencode};
use super::urls;
use crate::i18n::{self, Locale};
use crate::time::{self, Moment};

pub fn register(env: &mut Environment<'static>) {
    env.add_function("url", url);
    env.add_function("query", query);
    env.add_filter("cab_qty", qty);
    env.add_filter("cab_money", money);
    env.add_filter("rounded", rounded);
    env.add_filter("plain", plain);
    env.add_filter("at", at);
    env.add_filter("peak", peak);
    env.add_filter("naturaltime", naturaltime);
}

/// Число из значения шаблона: строки (Decimal из serde) и целые.
fn decimal_of(value: &Value) -> Option<Decimal> {
    if value.is_none() || value.is_undefined() {
        return None;
    }
    let text = value.to_string();
    Decimal::from_str(&text).ok().or_else(|| Decimal::from_scientific(&text).ok())
}

/// _group(): f"{number:,.{places}f}", для дробных без хвостовых нулей, затем русские знаки.
pub fn group(number: Decimal, places: u32) -> String {
    // Python печатает знак и у нуля, который получился из отрицательного числа: «-0».
    let negative = number.is_sign_negative();
    let mut rounded = number.abs().round_dp_with_strategy(places, RoundingStrategy::MidpointNearestEven);
    rounded.rescale(places);
    let text = rounded.to_string();
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let mut grouped = String::new();
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push('\u{a0}');
        }
        grouped.push(ch);
    }
    let frac = frac.trim_end_matches('0');
    let body = if frac.is_empty() { grouped } else { format!("{grouped},{frac}") };
    if negative { format!("\u{2212}{body}") } else { body }
}

/// 12.500 → «12,5». Пусто для None.
fn qty(value: Value) -> String {
    decimal_of(&value).map(|d| group(d, 3)).unwrap_or_default()
}

/// 1234567.00 → «1 234 567».
fn money(value: Value) -> String {
    decimal_of(&value).map(|d| group(d, 2)).unwrap_or_default()
}

/// Для сводок: до целых сумов.
fn rounded(value: Value) -> String {
    decimal_of(&value).map(|d| group(d, 0)).unwrap_or_default()
}

/// Число для value="" у <input type="number">: без пробелов и лишних нулей.
fn plain(value: Value) -> String {
    if value.as_str() == Some("") {
        return String::new();
    }
    decimal_of(&value).map(crate::num::fmt).unwrap_or_default()
}

/// mapping.get(key)
fn at(mapping: Value, key: Value) -> Value {
    mapping.get_item(&key).ok().filter(|v| !v.is_undefined()).unwrap_or(Value::from(()))
}

/// Самый высокий столбик графика (0 для пустого).
fn peak(chart: Value) -> Result<Value, Error> {
    let mut best: Option<Decimal> = None;
    for day in chart.try_iter()? {
        if let Some(revenue) = day.get_attr("revenue").ok().as_ref().and_then(decimal_of) {
            best = Some(best.map_or(revenue, |b| b.max(revenue)));
        }
    }
    Ok(match best {
        Some(value) => Value::from(value.to_string()),
        None => Value::from(0),
    })
}

/// {{ url('products_edit', p.id) }}: путь по имени адреса. Неизвестное имя — ошибка шаблона.
fn url(name: String, args: Rest<Value>) -> Result<Value, Error> {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    urls::reverse(&name, &args)
        .map(Value::from_safe_string)
        .ok_or_else(|| Error::new(ErrorKind::InvalidOperation, format!("нет адреса {name} с аргументами {args:?}")))
}

/// Параметры строки запроса по ключам, как QueryDict: порядок первого появления ключа.
pub fn query_lists(query: &str) -> Vec<(String, Vec<String>)> {
    let mut lists: Vec<(String, Vec<String>)> = Vec::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match lists.iter_mut().find(|(k, _)| *k == key) {
            Some((_, values)) => values.push(value.into_owned()),
            None => lists.push((key.into_owned(), vec![value.into_owned()])),
        }
    }
    lists
}

/// {% query page=2 %}: текущий адрес с изменёнными параметрами, фильтры не теряются при листании.
/// Пустое значение убирает параметр.
fn query(state: &State, kwargs: Kwargs) -> Result<Value, Error> {
    let current = state.lookup("request").and_then(|r| r.get_attr("query").ok()).map(|q| q.to_string()).unwrap_or_default();
    let mut lists = query_lists(if current == "undefined" || current == "none" { "" } else { &current });
    for key in kwargs.args() {
        let value: Value = kwargs.get(key)?;
        if value.is_none() || value.is_undefined() || value.as_str() == Some("") {
            lists.retain(|(k, _)| k != key);
        } else {
            let text = value.to_string();
            match lists.iter_mut().find(|(k, _)| k == key) {
                Some((_, values)) => *values = vec![text],
                None => lists.push((key.to_string(), vec![text])),
            }
        }
    }
    kwargs.assert_all_used()?;
    let pairs: Vec<(String, String)> =
        lists.into_iter().flat_map(|(k, values)| values.into_iter().map(move |v| (k.clone(), v))).collect();
    Ok(Value::from_safe_string(escape(&format!("?{}", urlencode(&pairs)))))
}

/// naturaltime из django.contrib.humanize: «5 минут назад», «через 1 день».
fn naturaltime(value: Value) -> String {
    if value.is_none() || value.is_undefined() {
        return String::new();
    }
    match time::parse_aware(&value.to_string()) {
        Some(moment) => natural_time(moment, time::now()),
        None => value.to_string(),
    }
}

const YEAR: [&str; 3] = ["год", "года", "лет"];
const MONTH: [&str; 3] = ["месяц", "месяца", "месяцев"];
const WEEK: [&str; 3] = ["неделю", "недели", "недель"];
const DAY: [&str; 3] = ["день", "дня", "дней"];
const HOUR: [&str; 3] = ["час", "часа", "часов"];
const MINUTE: [&str; 3] = ["минуту", "минуты", "минут"];
const SECOND: [&str; 3] = ["секунду", "секунды", "секунд"];

/// «5 минут»: число и слово через неразрывный пробел (avoid_wrapping). Форма слова по
/// правилам языка: у русского три, у английского две, у узбекского одна (i18n::plural).
fn amount(locale: Locale, n: i64, forms: [&'static str; 3]) -> String {
    format!("{n}\u{a0}{}", i18n::plural(locale, n, forms))
}

/// MONTHS_DAYS из django.utils.timesince: февраль всегда 28.
const MONTHS_DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// django.utils.timesince.timesince(d, now) с глубиной 2: «1 год, 2 месяца».
fn timesince(locale: Locale, d: Moment, now: Moment) -> String {
    // since = delta.days * 86400 + delta.seconds: целые секунды с округлением вниз.
    let since = (now - d).num_microseconds().map_or(i64::MAX, |micros| micros.div_euclid(1_000_000));
    if since <= 0 {
        return amount(locale, 0, MINUTE);
    }
    let mut total_months = (now.year() - d.year()) as i64 * 12 + (now.month() as i64 - d.month() as i64);
    if d.day() > now.day() || (d.day() == now.day() && d.time() > now.time()) {
        total_months -= 1;
    }
    let (years, months) = (total_months.div_euclid(12), total_months.rem_euclid(12));
    let pivot = if years != 0 || months != 0 {
        let mut year = d.year() as i64 + years;
        let mut month = d.month() as i64 + months;
        if month > 12 {
            month -= 12;
            year += 1;
        }
        let day = MONTHS_DAYS[(month - 1) as usize].min(d.day());
        NaiveDate::from_ymd_opt(year as i32, month as u32, day)
            .and_then(|date| date.and_hms_opt(d.hour(), d.minute(), d.second()))
            .map(|naive| naive.and_utc())
            .unwrap_or(d)
    } else {
        d
    };
    let mut remaining = (now - pivot).num_microseconds().unwrap_or(i64::MAX);
    let mut partials = vec![years, months];
    for chunk in [604_800i64, 86_400, 3_600, 60] {
        let size = chunk * 1_000_000;
        let count = remaining.div_euclid(size);
        partials.push(count);
        remaining -= size * count;
    }
    let names = [YEAR, MONTH, WEEK, DAY, HOUR, MINUTE];
    let Some(first) = partials.iter().position(|v| *v != 0) else {
        return amount(locale, 0, MINUTE);
    };
    let mut parts = Vec::new();
    for i in first..(first + 2).min(partials.len()) {
        if partials[i] == 0 {
            break;
        }
        parts.push(amount(locale, partials[i], names[i]));
    }
    parts.join(", ")
}

/// NaturalTimeFormatter.string_for(value) при текущем времени now (оба в UTC, как из базы),
/// на языке запроса.
pub fn natural_time(value: Moment, now: Moment) -> String {
    natural_time_in(i18n::current(), value, now)
}

pub fn natural_time_in(locale: Locale, value: Moment, now: Moment) -> String {
    let ago = |text: String| i18n::tf(locale, "{time} назад", &[("time", &text)]);
    let later = |text: String| i18n::tf(locale, "через {time}", &[("time", &text)]);
    let past = value < now;
    let delta = if past { now - value } else { value - now };
    let micros = delta.num_microseconds().unwrap_or(i64::MAX);
    let (days, seconds) = (micros.div_euclid(86_400_000_000), micros.rem_euclid(86_400_000_000) / 1_000_000);
    if days != 0 {
        return if past { ago(timesince(locale, value, now)) } else { later(timesince(locale, now, value)) };
    }
    let text = if seconds == 0 {
        return i18n::t(locale, "сейчас").to_string();
    } else if seconds < 60 {
        amount(locale, seconds, SECOND)
    } else if seconds / 60 < 60 {
        amount(locale, seconds / 60, MINUTE)
    } else {
        amount(locale, seconds / 3600, HOUR)
    };
    if past { ago(text) } else { later(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_like_ombor_filters() {
        let d = |s: &str| Decimal::from_str(s).unwrap();
        assert_eq!(group(d("1250000.000"), 3), "1\u{a0}250\u{a0}000");
        assert_eq!(group(d("2.500"), 3), "2,5");
        assert_eq!(group(d("-2.000"), 3), "\u{2212}2");
        assert_eq!(group(d("15000.50"), 2), "15\u{a0}000,5");
        assert_eq!(group(d("1454500.00000"), 2), "1\u{a0}454\u{a0}500");
        assert_eq!(group(d("0.005"), 2), "0");
        assert_eq!(group(d("0.015"), 2), "0,02");
        assert_eq!(group(d("2.5"), 0), "2");
        assert_eq!(group(d("3.5"), 0), "4");
        assert_eq!(group(d("-0.001"), 2), "\u{2212}0");
        assert_eq!(group(d("999.9996"), 3), "1\u{a0}000");
        assert_eq!(group(Decimal::ZERO, 0), "0");
        assert_eq!(qty(Value::from(())), "");
        assert_eq!(qty(Value::from(0)), "0");
        assert_eq!(money(Value::from("10000.00")), "10\u{a0}000");
        assert_eq!(plain(Value::from("5.000")), "5");
        assert_eq!(plain(Value::from(())), "");
        assert_eq!(plain(Value::from("")), "");
    }

    #[test]
    fn naturaltime_like_django() {
        let cases: Vec<(String, String, String)> = serde_json::from_str(include_str!("naturaltime_cases.json")).unwrap();
        assert!(cases.len() > 200);
        for (now, value, want) in cases {
            let now = time::parse_aware(&now).unwrap();
            let value = time::parse_aware(&value).unwrap();
            assert_eq!(natural_time(value, now), want, "now={now} value={value}");
        }
    }
}

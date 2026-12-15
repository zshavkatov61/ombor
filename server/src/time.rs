//! Время в тех же форматах, что у Django: isoformat() при выдаче, parse_datetime при приёме.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Utc};

pub type Moment = DateTime<Utc>;

/// Часовой пояс кабинета (TIME_ZONE в Django).
pub const ZONE: chrono_tz::Tz = chrono_tz::Asia::Tashkent;

pub fn now() -> Moment {
    // Postgres хранит микросекунды: время сразу в той же точности, чтобы сравнения
    // с прочитанным из базы значением совпадали.
    let now = Utc::now();
    now - TimeDelta::nanoseconds(i64::from(now.timestamp_subsec_nanos() % 1000))
}

/// datetime.isoformat() для времени из базы (UTC): 2026-12-14T09:38:48.123456+00:00,
/// без дробной части, если микросекунд нет.
pub fn isoformat(moment: Moment) -> String {
    let micros = moment.timestamp_subsec_micros();
    if micros == 0 {
        moment.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
    } else {
        format!("{}.{:06}+00:00", moment.format("%Y-%m-%dT%H:%M:%S"), micros)
    }
}

/// django.utils.dateparse.parse_datetime: сначала datetime.fromisoformat, потом шаблон Django.
/// Возвращает None, если строка не время. Время без пояса возвращается как Naive.
#[derive(Debug, PartialEq)]
pub enum ParsedTime {
    Aware(DateTime<FixedOffset>),
    Naive(NaiveDateTime),
}

pub fn parse_datetime(text: &str) -> Option<ParsedTime> {
    from_isoformat(text).or_else(|| django_pattern(text))
}

/// datetime.fromisoformat() Python 3.11+: даты YYYY-MM-DD, YYYYMMDD и недельные (YYYY-Www-D),
/// любой один символ между датой и временем, время HH[:MM[:SS[.f]]] или HHMMSS, пояс Z,
/// ±HH, ±HHMM, ±HH:MM, ±HH:MM:SS. Дробная часть длиннее 6 цифр обрезается.
fn from_isoformat(s: &str) -> Option<ParsedTime> {
    let chars: Vec<char> = s.chars().collect();
    let split = date_length(&chars)?;
    // «2026-1-1»: date_length даёт 10 и для строки из 8-9 знаков. Срез в Python просто
    // короче, разбор даты падает, и Django берёт свой шаблон; здесь так же None.
    let date = iso_date(&chars.get(..split)?.iter().collect::<String>())?;
    let rest: String = chars.get(split + 1..).map(|c| c.iter().collect()).unwrap_or_default();
    if rest.is_empty() {
        // Ни разделителя, ни времени: полночь без пояса.
        return (chars.len() == split).then(|| ParsedTime::Naive(date.and_time(NaiveTime::MIN)));
    }
    let (time, offset) = iso_time(&rest)?;
    let naive = date.and_time(time);
    match offset {
        None => Some(ParsedTime::Naive(naive)),
        Some(offset) => naive.and_local_timezone(offset).single().map(ParsedTime::Aware),
    }
}

/// _find_isoformat_datetime_separator из CPython: где кончается дата.
fn date_length(c: &[char]) -> Option<usize> {
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    match c.len() {
        0..=6 => return None,
        7 => return Some(7),
        _ => {}
    }
    if c[4] == '-' {
        if c[5] == 'W' {
            if c.len() > 8 && c[8] == '-' {
                if c.len() == 9 {
                    return None;
                }
                return Some(if c.len() > 10 && digit(10) { 8 } else { 10 });
            }
            return Some(8);
        }
        return Some(10);
    }
    if c[4] == 'W' {
        let mut idx = 7;
        while idx < c.len() && digit(idx) {
            idx += 1;
        }
        return Some(if idx < 9 {
            idx
        } else if idx % 2 == 0 {
            7
        } else {
            8
        });
    }
    Some(8)
}

/// _parse_isoformat_date: YYYY-MM-DD, YYYYMMDD, YYYY-Www[-D], YYYYWww[D].
fn iso_date(s: &str) -> Option<NaiveDate> {
    if !s.is_ascii() {
        return None;
    }
    let num = |part: &str| -> Option<u32> { part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok()).flatten() };
    let year = num(s.get(..4)?)? as i32;
    let mut pos = 4;
    let extended = s.as_bytes().get(pos) == Some(&b'-');
    if extended {
        pos += 1;
    }
    if s.as_bytes().get(pos) == Some(&b'W') {
        pos += 1;
        let week = num(s.get(pos..pos + 2)?)?;
        pos += 2;
        let mut weekday = 1;
        if pos < s.len() {
            if extended {
                if s.as_bytes()[pos] != b'-' {
                    return None;
                }
                pos += 1;
            }
            weekday = num(s.get(pos..pos + 1)?)?;
            pos += 1;
        }
        if pos != s.len() || !(1..=7).contains(&weekday) {
            return None;
        }
        let day = chrono::Weekday::try_from((weekday - 1) as u8).ok()?;
        return NaiveDate::from_isoywd_opt(year, week, day);
    }
    let month = num(s.get(pos..pos + 2)?)?;
    pos += 2;
    if extended {
        if s.as_bytes().get(pos) != Some(&b'-') {
            return None;
        }
        pos += 1;
    }
    let day = num(s.get(pos..pos + 2)?)?;
    if pos + 2 != s.len() {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day)
}

/// _parse_isoformat_time: время и пояс.
fn iso_time(s: &str) -> Option<(NaiveTime, Option<FixedOffset>)> {
    if s.chars().count() < 2 || !s.is_ascii() {
        return None;
    }
    // Как в CPython: сначала ищется '-', потом '+', потом 'Z'.
    let tz_pos = s.find('-').or_else(|| s.find('+')).or_else(|| s.find('Z'));
    let time_part = match tz_pos {
        Some(at) => &s[..at],
        None => s,
    };
    let [hour, minute, second, micro] = hh_mm_ss_ff(time_part)?;
    let mut offset = None;
    if let Some(at) = tz_pos {
        let zone = &s[at + 1..];
        if s.as_bytes()[at] == b'Z' {
            if !zone.is_empty() {
                return None;
            }
            offset = FixedOffset::east_opt(0);
        } else {
            if matches!(zone.len(), 0 | 1 | 3) || zone.contains('Z') {
                return None;
            }
            let [h, m, sec, _] = hh_mm_ss_ff(zone)?;
            let total = (h * 3600 + m * 60 + sec) as i32;
            let sign = if s.as_bytes()[at] == b'-' { -1 } else { 1 };
            offset = Some(FixedOffset::east_opt(sign * total)?);
        }
    }
    // 24:00 Django не принимает (datetime() падает с ValueError): from_hms его не пропустит.
    Some((NaiveTime::from_hms_micro_opt(hour, minute, second, micro)?, offset))
}

/// _parse_hh_mm_ss_ff: HH[:?MM[:?SS[{.,}ffffff]]].
fn hh_mm_ss_ff(s: &str) -> Option<[u32; 4]> {
    let b = s.as_bytes();
    let mut comps = [0u32; 4];
    let mut pos = 0;
    let mut has_sep = false;
    for (index, slot) in comps.iter_mut().take(3).enumerate() {
        let part = s.get(pos..pos + 2)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
        pos += 2;
        let next = b.get(pos).copied();
        if index == 0 {
            has_sep = next == Some(b':');
        }
        if next.is_none() || index >= 2 {
            break;
        }
        if has_sep && next != Some(b':') {
            return None;
        }
        if has_sep {
            pos += 1;
        }
    }
    if pos < b.len() {
        if b[pos] != b'.' && b[pos] != b',' {
            return None;
        }
        pos += 1;
        let digits = &s[pos..];
        if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let kept: String = digits.chars().take(6).collect();
        comps[3] = format!("{kept:0<6}").parse().ok()?;
    }
    Some(comps)
}

/// Запасной шаблон Django (datetime_re): 2026-12-14 9:05, пробел перед поясом, ±HHMM.
fn django_pattern(s: &str) -> Option<ParsedTime> {
    fn digits(s: &str, min: usize, max: usize) -> Option<(u32, &str)> {
        let count = s.bytes().take_while(u8::is_ascii_digit).count().min(max);
        if count < min {
            return None;
        }
        Some((s[..count].parse().ok()?, &s[count..]))
    }
    let (year, rest) = digits(s, 4, 4)?;
    let rest = rest.strip_prefix('-')?;
    let (month, rest) = digits(rest, 1, 2)?;
    let rest = rest.strip_prefix('-')?;
    let (day, rest) = digits(rest, 1, 2)?;
    let rest = rest.strip_prefix(['T', ' '])?;
    let (hour, rest) = digits(rest, 1, 2)?;
    let rest = rest.strip_prefix(':')?;
    let (minute, mut rest) = digits(rest, 1, 2)?;
    let (mut second, mut micro) = (0, 0);
    if let Some(after) = rest.strip_prefix(':') {
        let (sec, after) = digits(after, 1, 2)?;
        second = sec;
        rest = after;
        if let Some(after) = rest.strip_prefix(['.', ',']) {
            let count = after.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=12).contains(&count) {
                return None;
            }
            let kept: String = after[..count.min(6)].to_string();
            micro = format!("{kept:0<6}").parse().ok()?;
            rest = &after[count..];
        }
    }
    let rest = rest.trim_start();
    let date = NaiveDate::from_ymd_opt(year as i32, month, day)?;
    let naive = date.and_time(NaiveTime::from_hms_micro_opt(hour, minute, second, micro)?);
    if rest.is_empty() {
        return Some(ParsedTime::Naive(naive));
    }
    let offset = if rest == "Z" {
        FixedOffset::east_opt(0)?
    } else {
        let sign = match rest.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let body = &rest[1..];
        // Пояс из цифр ASCII, иначе это не пояс: срез по байтам ниже попал бы внутрь буквы.
        if !body.is_ascii() {
            return None;
        }
        let (hours, minutes) = match body.len() {
            2 => (body, "0"),
            4 => (&body[..2], &body[2..]),
            5 if body.as_bytes()[2] == b':' => (&body[..2], &body[3..]),
            _ => return None,
        };
        if !hours.bytes().chain(minutes.bytes()).all(|c| c.is_ascii_digit()) {
            return None;
        }
        FixedOffset::east_opt(sign * (hours.parse::<i32>().ok()? * 3600 + minutes.parse::<i32>().ok()? * 60))?
    };
    naive.and_local_timezone(offset).single().map(ParsedTime::Aware)
}

/// Время с поясом или None. Наивное время в API кассы не принимается.
pub fn parse_aware(text: &str) -> Option<Moment> {
    match parse_datetime(text)? {
        ParsedTime::Aware(moment) => Some(moment.with_timezone(&Utc)),
        ParsedTime::Naive(_) => None,
    }
}

/// Дата и время в поясе кабинета: «14.12.2026 14:38».
pub fn local(moment: Moment) -> DateTime<chrono_tz::Tz> {
    moment.with_timezone(&ZONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isoformat_like_python() {
        let moment = DateTime::parse_from_rfc3339("2026-12-14T09:38:48.123456Z").unwrap().with_timezone(&Utc);
        assert_eq!(isoformat(moment), "2026-12-14T09:38:48.123456+00:00");
        let whole = DateTime::parse_from_rfc3339("2026-12-14T09:38:48Z").unwrap().with_timezone(&Utc);
        assert_eq!(isoformat(whole), "2026-12-14T09:38:48+00:00");
        let small = DateTime::parse_from_rfc3339("2026-12-14T09:38:48.120Z").unwrap().with_timezone(&Utc);
        assert_eq!(isoformat(small), "2026-12-14T09:38:48.120000+00:00");
    }

    #[test]
    fn parses_what_kassas_and_cursors_send() {
        let kassa = parse_aware("2026-12-14T14:38:48+05:00").unwrap();
        assert_eq!(isoformat(kassa), "2026-12-14T09:38:48+00:00");
        let cursor = parse_aware("2026-12-14T09:38:48.123456+00:00").unwrap();
        assert_eq!(cursor.timestamp_subsec_micros(), 123456);
        assert!(parse_aware("2026-12-14T09:38:48.123456789Z").is_some());
        assert!(parse_aware("2026-12-14 09:38+0500").is_some());
        assert_eq!(parse_aware("2026-12-14T09:38:48"), None);
        assert_eq!(parse_aware("2026-12-14"), None);
        assert_eq!(parse_aware("вчера"), None);
        assert_eq!(parse_aware("2026-13-14T09:38:48Z"), None);
        assert_eq!(parse_aware(""), None);
        // Остальные формы, которые принимает fromisoformat в Python 3.13 и шаблон Django.
        assert_eq!(isoformat(parse_aware("20261214T093848Z").unwrap()), "2026-12-14T09:38:48+00:00");
        assert_eq!(isoformat(parse_aware("2026-W51-1T09:38:48Z").unwrap()), "2026-12-14T09:38:48+00:00");
        assert_eq!(isoformat(parse_aware("2026-12-14T14:38:48+05:00:15").unwrap()), "2026-12-14T09:38:33+00:00");
        assert_eq!(parse_aware("2026-12-14T24:00Z"), None);
        assert_eq!(isoformat(parse_aware("2026-12-14 9:5:7 +0500").unwrap()), "2026-12-14T04:05:07+00:00");
        assert_eq!(isoformat(parse_aware("2026-12-14T09:38:48,5Z").unwrap()), "2026-12-14T09:38:48.500000+00:00");
        assert_eq!(parse_aware("2026-12-14T24:01Z"), None);
        assert_eq!(parse_aware("2026-12-14T09:38:48+5"), None);
    }

    #[test]
    fn broken_input_is_not_a_time_and_never_panics() {
        // Django: parse_datetime даёт None (проверено на Django 5.2), сервер не падает.
        for text in [
            "2026-12-14T09:38+1é2",
            "2026-12-14T09:38+1€",
            "2026-12-14T09:38+😀",
            "2026-12-14T09:38 +1é",
            "2026-12-14T09:38+é1:00",
            "2026-12-14T09:38:00+05é0",
            "2026-1-1",
            "2026-12-1",
            "2026-1-1T",
            "1234-5678",
        ] {
            assert_eq!(parse_datetime(text), None, "{text}");
            assert_eq!(parse_aware(text), None, "{text}");
        }
        // Короткая дата с временем и поясом проходит по шаблону Django.
        assert_eq!(isoformat(parse_aware("2026-1-1T10:00+05:00").unwrap()), "2026-01-01T05:00:00+00:00");
    }
}

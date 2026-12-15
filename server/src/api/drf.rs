//! JSON так, как его читали и писали DRF и Python.
//!
//! * [`data`] — request.data: пустое тело даёт {}, тело не JSON — 415, ошибка разбора — 400
//!   с текстом модуля json Python («JSON parse error - Expecting value: line 1 column 6 (char 5)»).
//! * [`render`] — JSONRenderer: компактно, UTF-8 как есть, U+2028 и U+2029 экранированы.
//! * [`dumps`] — json.dumps() по умолчанию, которым Channels писал сообщения сокета:
//!   «, » и «: » между элементами, всё не-ASCII в виде \uXXXX.

use std::borrow::Cow;
use std::fmt::Write;

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::auth::{header, latin1};
use super::{Body, Call, budget};
use crate::domain::py;
use crate::error::{AppError, AppResult};

/// request.data у DRF. Ошибки как исключения DRF: ParseError (400) и UnsupportedMediaType (415).
/// Тело сокета уже разобрано и отдаётся как есть, без копии: в нём бывают мегабайты чеков.
pub fn data(call: &Call) -> AppResult<Cow<'_, Value>> {
    let bytes = match &call.body {
        Body::Socket(value) => return Ok(Cow::Borrowed(value)),
        Body::Http(bytes) => bytes,
    };
    // Без CONTENT_LENGTH (или с нулём) DRF тело не читает вовсе, даже если оно пришло частями.
    if content_length(call) == 0 {
        return Ok(Cow::Owned(json!({})));
    }
    let media = latin1(&header(&call.headers, "content-type"));
    if !is_json(&media) {
        return Err(AppError::Reply(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({"detail": format!("Неподдерживаемый тип данных \"{media}\" в запросе.")}),
        ));
    }
    parse(bytes).map(Cow::Owned).map_err(|message| AppError::BadRequest(format!("JSON parse error - {message}")))
}

/// Сколько памяти займёт [`data`], если обработчик прочтёт тело (budget::cost); 0 — разбора не будет.
pub fn parse_cost(call: &Call) -> usize {
    match &call.body {
        Body::Http(bytes) if content_length(call) > 0 && is_json(&latin1(&header(&call.headers, "content-type"))) => {
            budget::cost(bytes)
        }
        _ => 0,
    }
}

/// int(META["CONTENT_LENGTH"]), 0 если заголовка нет или он не число.
fn content_length(call: &Call) -> u64 {
    let value = latin1(&header(&call.headers, "content-length"));
    match py::parse_int(&value, 10) {
        Some((false, length)) => u64::try_from(length).unwrap_or(u64::MAX),
        _ => 0,
    }
}

/// Подходит ли Content-Type к JSONParser (media_type_matches с «application/json»).
pub fn is_json(content_type: &str) -> bool {
    let main = content_type.split(';').next().unwrap_or_default();
    let main = py::strip(main).to_lowercase();
    let (kind, sub) = main.split_once('/').unwrap_or((main.as_str(), ""));
    matches!(kind, "application" | "*") && matches!(sub, "json" | "*")
}

/// Тело в JSON. Ошибка — текст исключения Python (то, что DRF пишет после «JSON parse error - »).
pub fn parse(bytes: &[u8]) -> Result<Value, String> {
    let text = decode(bytes)?;
    if text.starts_with('\u{feff}') {
        return Err("Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".into());
    }
    match serde_json::from_str(text) {
        Ok(value) => Ok(value),
        // Текст ошибки берётся у сканера, повторяющего модуль json. Если по правилам Python
        // ошибки нет (одиночный суррогат \ud800, 1e400, вложенность глубже 128), такого JSON
        // здесь не принять: остаётся сообщение serde.
        Err(error) => Err(python_error(text).unwrap_or_else(|| error.to_string())),
    }
}

/// codecs.getreader("utf-8"): ошибка как у UnicodeDecodeError. Незаконченный знак в самом
/// конце StreamReader откладывает до следующего чтения, а его нет: эти байты просто теряются.
fn decode(bytes: &[u8]) -> Result<&str, String> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) => {
            let at = error.valid_up_to();
            match error.error_len() {
                None => Ok(std::str::from_utf8(&bytes[..at]).unwrap_or_default()),
                Some(length) => {
                    let first = bytes[at];
                    let reason = if matches!(first, 0x80..=0xC1 | 0xF5..=0xFF) {
                        "invalid start byte"
                    } else {
                        "invalid continuation byte"
                    };
                    Err(if length == 1 {
                        format!("'utf-8' codec can't decode byte 0x{first:02x} in position {at}: {reason}")
                    } else {
                        format!("'utf-8' codec can't decode bytes in position {at}-{}: {reason}", at + length - 1)
                    })
                }
            }
        }
    }
}

/// Чем кончился разбор у сканера Python.
enum Stop {
    /// StopIteration(idx): значение не найдено, «Expecting value».
    Value(usize),
    /// JSONDecodeError(сообщение, idx).
    At(&'static str, usize),
    /// ValueError от strict_constant DRF: NaN, Infinity, -Infinity.
    Constant(&'static str),
    /// Глубже, чем стоит проверять (у Python RecursionError).
    Deep,
}

const MAX_DEPTH: usize = 1000;

/// Сканер модуля json Python 3.13 (_json.c): только чтобы найти первую ошибку и её место.
/// Позиции считаются в знаках, а не в байтах, как в str Python.
struct Scanner {
    s: Vec<char>,
}

impl Scanner {
    fn len(&self) -> usize {
        self.s.len()
    }

    fn is(&self, idx: usize, c: char) -> bool {
        self.s.get(idx) == Some(&c)
    }

    fn digit(&self, idx: usize) -> bool {
        self.s.get(idx).is_some_and(char::is_ascii_digit)
    }

    /// Пробелы JSON: только пробел, \t, \n, \r.
    fn ws(&self, mut idx: usize) -> usize {
        while matches!(self.s.get(idx), Some(' ' | '\t' | '\n' | '\r')) {
            idx += 1;
        }
        idx
    }

    fn word(&self, idx: usize, word: &str) -> bool {
        (idx..).zip(word.chars()).all(|(at, c)| self.is(at, c))
    }

    /// scan_once_unicode: индекс после значения.
    fn value(&self, idx: usize, depth: usize) -> Result<usize, Stop> {
        let Some(&c) = self.s.get(idx) else {
            return Err(Stop::Value(idx));
        };
        if depth > MAX_DEPTH {
            return Err(Stop::Deep);
        }
        match c {
            '"' => return self.string(idx + 1),
            '{' => return self.object(idx + 1, depth + 1),
            '[' => return self.array(idx + 1, depth + 1),
            'n' if self.word(idx + 1, "ull") => return Ok(idx + 4),
            't' if self.word(idx + 1, "rue") => return Ok(idx + 4),
            'f' if self.word(idx + 1, "alse") => return Ok(idx + 5),
            'N' if self.word(idx + 1, "aN") => return Err(Stop::Constant("NaN")),
            'I' if self.word(idx + 1, "nfinity") => return Err(Stop::Constant("Infinity")),
            '-' if self.word(idx + 1, "Infinity") => return Err(Stop::Constant("-Infinity")),
            _ => {}
        }
        self.number(idx)
    }

    /// _match_number_unicode: «1.» и «1e» читаются как 1, остальное разберёт вызывающий.
    fn number(&self, start: usize) -> Result<usize, Stop> {
        let len = self.len();
        let mut idx = start;
        if self.is(idx, '-') {
            idx += 1;
            if idx >= len {
                return Err(Stop::Value(start));
            }
        }
        match self.s.get(idx) {
            Some('1'..='9') => {
                idx += 1;
                while self.digit(idx) {
                    idx += 1;
                }
            }
            Some('0') => idx += 1,
            _ => return Err(Stop::Value(start)),
        }
        if idx + 1 < len && self.is(idx, '.') && self.digit(idx + 1) {
            idx += 2;
            while self.digit(idx) {
                idx += 1;
            }
        }
        if idx + 1 < len && (self.is(idx, 'e') || self.is(idx, 'E')) {
            let e_start = idx;
            idx += 1;
            if idx + 1 < len && (self.is(idx, '-') || self.is(idx, '+')) {
                idx += 1;
            }
            while self.digit(idx) {
                idx += 1;
            }
            if !self.digit(idx - 1) {
                idx = e_start;
            }
        }
        Ok(idx)
    }

    /// scanstring_unicode (strict): end — индекс после открывающей кавычки.
    ///
    /// Пары суррогатов на ошибки не влияют: вторая половина проверяется на тех же местах,
    /// склеена она или нет, поэтому здесь каждая \uXXXX проверяется отдельно.
    fn string(&self, end: usize) -> Result<usize, Stop> {
        let len = self.len();
        let begin = end - 1;
        let mut end = end;
        loop {
            let mut next = end;
            let mut c = '\0';
            while next < len {
                c = self.s[next];
                if c == '"' || c == '\\' {
                    break;
                }
                if u32::from(c) <= 0x1f {
                    return Err(Stop::At("Invalid control character at", next));
                }
                next += 1;
            }
            if next >= len {
                return Err(Stop::At("Unterminated string starting at", begin));
            }
            next += 1;
            if c == '"' {
                return Ok(next);
            }
            let Some(&escape) = self.s.get(next) else {
                return Err(Stop::At("Unterminated string starting at", begin));
            };
            if escape != 'u' {
                end = next + 1;
                if !matches!(escape, '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') {
                    return Err(Stop::At("Invalid \\escape", end - 2));
                }
            } else {
                next += 1;
                end = next + 4;
                if end > len {
                    return Err(Stop::At("Invalid \\uXXXX escape", next - 1));
                }
                if !self.s[next..end].iter().all(char::is_ascii_hexdigit) {
                    return Err(Stop::At("Invalid \\uXXXX escape", end - 5));
                }
            }
        }
    }

    /// _parse_object_unicode: idx — после «{».
    fn object(&self, idx: usize, depth: usize) -> Result<usize, Stop> {
        let mut idx = self.ws(idx);
        if !self.is(idx, '}') {
            loop {
                if !self.is(idx, '"') {
                    return Err(Stop::At("Expecting property name enclosed in double quotes", idx));
                }
                idx = self.ws(self.string(idx + 1)?);
                if !self.is(idx, ':') {
                    return Err(Stop::At("Expecting ':' delimiter", idx));
                }
                idx = self.ws(self.value(self.ws(idx + 1), depth)?);
                if self.is(idx, '}') {
                    break;
                }
                if !self.is(idx, ',') {
                    return Err(Stop::At("Expecting ',' delimiter", idx));
                }
                let comma = idx;
                idx = self.ws(idx + 1);
                if self.is(idx, '}') {
                    return Err(Stop::At("Illegal trailing comma before end of object", comma));
                }
            }
        }
        Ok(idx + 1)
    }

    /// _parse_array_unicode: idx — после «[».
    fn array(&self, idx: usize, depth: usize) -> Result<usize, Stop> {
        let mut idx = self.ws(idx);
        if !self.is(idx, ']') {
            loop {
                idx = self.ws(self.value(idx, depth)?);
                if self.is(idx, ']') {
                    break;
                }
                if !self.is(idx, ',') {
                    return Err(Stop::At("Expecting ',' delimiter", idx));
                }
                let comma = idx;
                idx = self.ws(idx + 1);
                if self.is(idx, ']') {
                    return Err(Stop::At("Illegal trailing comma before end of array", comma));
                }
            }
        }
        Ok(idx + 1)
    }

    /// JSONDecodeError.__str__: «сообщение: line N column M (char K)».
    fn at(&self, message: &str, pos: usize) -> String {
        let before = &self.s[..pos.min(self.len())];
        let line = before.iter().filter(|c| **c == '\n').count() + 1;
        let column = match before.iter().rposition(|c| *c == '\n') {
            Some(newline) => pos - newline,
            None => pos + 1,
        };
        format!("{message}: line {line} column {column} (char {pos})")
    }
}

/// Текст ошибки json.loads(text, parse_constant=strict_constant) или None, если Python бы его принял.
fn python_error(text: &str) -> Option<String> {
    // Ровно 4 байта на знак: collect() растил бы вектор удвоением, до 8 байт и копии при росте.
    let mut chars = Vec::with_capacity(text.chars().count());
    chars.extend(text.chars());
    let scanner = Scanner { s: chars };
    let stop = match scanner.value(scanner.ws(0), 0) {
        Ok(end) => {
            let end = scanner.ws(end);
            if end == scanner.len() {
                return None;
            }
            Stop::At("Extra data", end)
        }
        Err(stop) => stop,
    };
    match stop {
        Stop::Value(pos) => Some(scanner.at("Expecting value", pos)),
        Stop::At(message, pos) => Some(scanner.at(message, pos)),
        Stop::Constant(name) => Some(format!("Out of range float values are not JSON compliant: '{name}'")),
        Stop::Deep => None,
    }
}

/// Тело ответа HTTP как у JSONRenderer DRF.
pub fn render(value: &Value) -> String {
    let text = value.to_string();
    // Python json и serde экранируют одинаково, кроме этих двух знаков: их DRF экранирует сам.
    if text.contains(['\u{2028}', '\u{2029}']) {
        text.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
    } else {
        text
    }
}

/// json.dumps(value) с настройками по умолчанию.
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                out.push_str(&number.to_string());
            } else {
                // float.__repr__, как json.dumps для float.
                out.push_str(&py::float_repr(number.as_f64().unwrap_or_default()));
            }
        }
        Value::String(text) => write_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_string(out, key);
                out.push_str(": ");
                write_value(out, item);
            }
            out.push('}');
        }
    }
}

/// Строка с ensure_ascii: печатные знаки ASCII как есть, остальное \uXXXX (суррогатными парами).
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ожидания сняты с Python 3.13 и DRF 3.18 в контейнере Django.
    #[test]
    fn parse_errors_like_python_json() {
        let cases: &[(&[u8], &str)] = &[
            (b" ", "Expecting value: line 1 column 2 (char 1)"),
            (b"{\"a\":", "Expecting value: line 1 column 6 (char 5)"),
            (b"{\"a\"", "Expecting ':' delimiter: line 1 column 5 (char 4)"),
            (b"{", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"),
            (b"[", "Expecting value: line 1 column 2 (char 1)"),
            (b"[1", "Expecting ',' delimiter: line 1 column 3 (char 2)"),
            (b"[1,]", "Illegal trailing comma before end of array: line 1 column 3 (char 2)"),
            (b"{\"a\":1,}", "Illegal trailing comma before end of object: line 1 column 7 (char 6)"),
            (b"{\"a\" 1}", "Expecting ':' delimiter: line 1 column 6 (char 5)"),
            (b"{a:1}", "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"),
            (b"{\"a\":1 \"b\":2}", "Expecting ',' delimiter: line 1 column 8 (char 7)"),
            (b"\"abc", "Unterminated string starting at: line 1 column 1 (char 0)"),
            (b"\"a\\x\"", "Invalid \\escape: line 1 column 3 (char 2)"),
            (b"\"\\u12x4\"", "Invalid \\uXXXX escape: line 1 column 3 (char 2)"),
            (b"\"\\u12", "Invalid \\uXXXX escape: line 1 column 3 (char 2)"),
            (b"\"\\ud800\\u12\"", "Invalid \\uXXXX escape: line 1 column 9 (char 8)"),
            (b"\"\\ud800\\udc00", "Unterminated string starting at: line 1 column 1 (char 0)"),
            (b"\"\\u1234", "Unterminated string starting at: line 1 column 1 (char 0)"),
            (b"\"\\ud800\\udc0", "Invalid \\uXXXX escape: line 1 column 9 (char 8)"),
            (b"\"\\ud800\\x", "Invalid \\escape: line 1 column 8 (char 7)"),
            (b"\"\\ud800\\uzzzz\"", "Invalid \\uXXXX escape: line 1 column 9 (char 8)"),
            (b"\"\\\"", "Unterminated string starting at: line 1 column 1 (char 0)"),
            (b"\"\\", "Unterminated string starting at: line 1 column 1 (char 0)"),
            (b"\"\\u", "Invalid \\uXXXX escape: line 1 column 3 (char 2)"),
            (b"01", "Extra data: line 1 column 2 (char 1)"),
            (b"1.", "Extra data: line 1 column 2 (char 1)"),
            (b"1e", "Extra data: line 1 column 2 (char 1)"),
            (b"1e+", "Extra data: line 1 column 2 (char 1)"),
            (b"-", "Expecting value: line 1 column 1 (char 0)"),
            (b"-x", "Expecting value: line 1 column 1 (char 0)"),
            (b"tru", "Expecting value: line 1 column 1 (char 0)"),
            (b"nul", "Expecting value: line 1 column 1 (char 0)"),
            (b"NaN", "Out of range float values are not JSON compliant: 'NaN'"),
            (b"[1, NaN]", "Out of range float values are not JSON compliant: 'NaN'"),
            (b"-Infinity", "Out of range float values are not JSON compliant: '-Infinity'"),
            (b"Infinity", "Out of range float values are not JSON compliant: 'Infinity'"),
            (b"{\"a\": -Inf}", "Expecting value: line 1 column 7 (char 6)"),
            (b"\xef\xbb\xbf{}", "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)"),
            (b"{} x", "Extra data: line 1 column 4 (char 3)"),
            (b"{}\n\n  x", "Extra data: line 3 column 3 (char 6)"),
            (b"\"a\x01\"", "Invalid control character at: line 1 column 3 (char 2)"),
            (b"\"\xd0\xb0\x01\"", "Invalid control character at: line 1 column 3 (char 2)"),
            (b"[\n1,\n2\n", "Expecting ',' delimiter: line 4 column 1 (char 7)"),
            (b"\xff{}", "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"),
            (b"{\"a\":\"\xe2(\xa1\"}", "'utf-8' codec can't decode byte 0xe2 in position 6: invalid continuation byte"),
            (b"{\"a\":\"\xf0\x90(\"}", "'utf-8' codec can't decode bytes in position 6-7: invalid continuation byte"),
            (b"{\"a\":\"\xd0\"}", "'utf-8' codec can't decode byte 0xd0 in position 6: invalid continuation byte"),
            (b"\xed\xa0\x80", "'utf-8' codec can't decode byte 0xed in position 0: invalid continuation byte"),
            (b"{\"a\":[1,2,{\"b\":tru}]}", "Expecting value: line 1 column 16 (char 15)"),
            (b"  \t\r\n", "Expecting value: line 2 column 1 (char 5)"),
            (b"{\"a\":1}}", "Extra data: line 1 column 8 (char 7)"),
            (b"[1]]", "Extra data: line 1 column 4 (char 3)"),
            (b"{\"\xd0\xb0\":1,", "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)"),
            (b"\x00", "Expecting value: line 1 column 1 (char 0)"),
        ];
        for (raw, expected) in cases {
            assert_eq!(parse(raw).err().as_deref(), Some(*expected), "{}", String::from_utf8_lossy(raw));
        }
        // Незаконченный знак в конце тела Python молча отбрасывает.
        assert_eq!(parse(b"{\"a\":1}\xd0"), Ok(json!({"a": 1})));
        assert_eq!(parse("{\"имя\": [1, 2.5, null]}".as_bytes()), Ok(json!({"имя": [1, 2.5, null]})));
    }

    #[test]
    fn media_types_like_drf() {
        for good in
            ["application/json", "application/json; charset=utf-8", " APPLICATION/JSON ", "*/*", "application/*", "*/json"]
        {
            assert!(is_json(good), "{good}");
        }
        for bad in ["", "text/plain", "application", "application/xml", "text/json", "application/json5"] {
            assert!(!is_json(bad), "{bad}");
        }
    }

    #[test]
    fn dumps_like_python_json() {
        let value = json!({"type": "response", "id": 2.5, "status": 200, "body": {"name": "Склад 1", "x": [1, null, true]}});
        assert_eq!(
            dumps(&value),
            r#"{"type": "response", "id": 2.5, "status": 200, "body": {"name": "\u0421\u043a\u043b\u0430\u0434 1", "x": [1, null, true]}}"#
        );
        assert_eq!(
            dumps(&json!("a\"b\\c\n\t\u{8}\u{c}\u{1}\u{7f}\u{2028}😀")),
            r#""a\"b\\c\n\t\b\f\u0001\u007f\u2028\ud83d\ude00""#
        );
        assert_eq!(dumps(&json!([1e16, -0.5, 12345678901234567890u64])), "[1e+16, -0.5, 12345678901234567890]");
        assert_eq!(dumps(&json!({})), "{}");
    }

    #[test]
    fn render_like_drf() {
        assert_eq!(render(&json!({"detail": "Метод \"GET\" не разрешен."})), r#"{"detail":"Метод \"GET\" не разрешен."}"#);
        assert_eq!(render(&json!({"a": "x\u{2028}y\u{2029}\u{1}"})), r#"{"a":"x\u2028y\u2029\u0001"}"#);
    }
}

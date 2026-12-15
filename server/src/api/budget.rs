//! Память на тела запросов API.
//!
//! Сервер живёт в 256 МиБ, а разобранный JSON (serde_json::Value с preserve_order) больше
//! своего текста в десятки раз: `[1,1,1,...]` в 10 МиБ — это около 400 МБ. Поэтому тело
//! разбирается, только когда на него есть место в общем бюджете, а место оценивается по
//! тексту ([`cost`]) ещё до разбора. Тела HTTP, пока их читают и обрабатывают, тоже в своём
//! бюджете: иначе много одновременных больших запросов, даже без токена, заняли бы память
//! раньше, чем дошло бы до проверки входа.
//!
//! Место занимается в одном порядке: сначала тело, потом разбор, а держит его [`Ticket`]
//! вместе с телом в [`super::Call`]. Кто ждёт места, сам ничего не держит, поэтому взаимной
//! блокировки нет.

use tokio::sync::{Semaphore, SemaphorePermit};

/// Разбираемые одновременно тела (оценка [`cost`]). Тело дороже всего бюджета не разбирается:
/// HTTP отвечает 413, сокет закрывается с 1009.
pub const PARSE_BUDGET: usize = 128 << 20;
/// Тела HTTP адресов со входом, которые сейчас в памяти.
pub const BODY_BUDGET: usize = 32 << 20;

/// Счёт в КиБ: так бюджет помещается в разрешения семафора с запасом.
static PARSES: Semaphore = Semaphore::const_new(PARSE_BUDGET >> 10);
static BODIES: Semaphore = Semaphore::const_new(BODY_BUDGET >> 10);

/// Занятое место. Освобождается, когда пропадает тело запроса, вместе с которым оно лежит.
#[derive(Debug, Default)]
pub struct Ticket(Vec<SemaphorePermit<'static>>);

impl Ticket {
    pub fn add(&mut self, other: Ticket) {
        self.0.extend(other.0);
    }
}

/// Оценка сверху памяти на serde_json::from_str, а если тело не JSON, то и на поиск ошибки,
/// как у Python (drf::parse держит текст по знаку в 4 байта). Замерено на serde_json с
/// preserve_order, с запасом на рост векторов (перевыделение копирует старый в новый):
/// каждый `[` и `{` вне строк — вектор или таблица, до 384 байт; каждая `,` и `:` — ещё одно
/// значение (Value 72 байта, при росте втрое) и короткая строка, до 256 байт; строки и
/// числа не больше своего текста; 4 КиБ на заголовки кусков памяти и текст ошибки.
/// Настоящий JSON кассы стоит около 30 байт на байт текста.
pub fn cost(text: &[u8]) -> usize {
    let (mut containers, mut items) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for &byte in text {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' | b'{' => containers += 1,
            b',' | b':' => items += 1,
            _ => {}
        }
    }
    let parsed = text.len().saturating_mul(4).saturating_add(containers.saturating_mul(384));
    parsed.saturating_add(items.saturating_mul(256)).saturating_add(4096)
}

/// Место под тело HTTP длиной до `len` байт: ждёт, пока другие тела не освободят бюджет.
pub async fn body(len: usize) -> Ticket {
    take(&BODIES, len.min(BODY_BUDGET)).await
}

/// Место под разбор тела ценой `cost` (см. [`cost`]). None — тело дороже всего бюджета.
pub async fn parse(cost: usize) -> Option<Ticket> {
    if cost > PARSE_BUDGET {
        return None;
    }
    Some(take(&PARSES, cost).await)
}

async fn take(pool: &'static Semaphore, bytes: usize) -> Ticket {
    let kib = u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX);
    if kib == 0 {
        return Ticket::default();
    }
    // Семафоры никто не закрывает: ошибки здесь не бывает.
    match pool.acquire_many(kib).await {
        Ok(permit) => Ticket(vec![permit]),
        Err(_) => Ticket::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_counts_structure_outside_strings() {
        let text = |text: &[u8], containers: usize, items: usize| 4096 + text.len() * 4 + containers * 384 + items * 256;
        assert_eq!(cost(b""), 4096);
        assert_eq!(cost(b"1"), 4100);
        assert_eq!(cost(b"[1,2]"), text(b"[1,2]", 1, 1));
        assert_eq!(cost(br#"{"a":[]}"#), text(br#"{"a":[]}"#, 2, 1));
        // Скобки, запятые и двоеточия внутри строк не считаются, в том числе после \".
        assert_eq!(cost(br#"["a,b:[{", "\"]"]"#), text(br#"["a,b:[{", "\"]"]"#, 1, 1));
        assert_eq!(cost(br#""\",""#), text(br#""\",""#, 0, 0));
        // А после \\ кавычка закрывает строку.
        assert_eq!(cost(br#""\\",1"#), text(br#""\\",1"#, 0, 1));
        // Касса: 100 чеков по 10 строк — около 30 байт на байт текста.
        let item =
            r#"{"product":1234,"name":"Чай зелёный 100г","qty":"1.000","price":"15000.00","total":"15000.00","mark_code":null}"#;
        let sale = format!(
            r#"{{"uuid":"a1b2c3d4-e5f6-7890-abcd-ef1234567890","total":"150000.00","items":[{}]}}"#,
            [item; 10].join(",")
        );
        let sync = format!(r#"{{"shifts":[],"sales":[{}]}}"#, vec![sale; 100].join(","));
        let ratio = cost(sync.as_bytes()) / sync.len();
        assert!((20..=40).contains(&ratio), "{ratio}");
    }

    #[tokio::test]
    async fn budget_is_returned_with_the_ticket() {
        let before = PARSES.available_permits();
        assert!(parse(PARSE_BUDGET + 1).await.is_none());
        let mut ticket = parse(5 << 20).await.unwrap();
        ticket.add(body(1).await);
        assert_eq!(PARSES.available_permits(), before - (5 << 10));
        drop(ticket);
        assert_eq!(PARSES.available_permits(), before);
        // Тело без разбора (drf::parse_cost == 0) места не занимает.
        assert!(parse(0).await.unwrap().0.is_empty());
    }
}

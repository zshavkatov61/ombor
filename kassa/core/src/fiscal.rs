//! Место подключения фискальной кассы.
//!
//! По ПКМ №943 фискальный чек выдаёт только онлайн-ККМ или виртуальная касса из госреестра.
//! Когда касса выбрана, для неё пишется один драйвер: он получает готовый чек, регистрирует
//! его и возвращает реквизиты, которые печатаются на чеке и уходят на сервер.

use crate::db::Receipt;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FiscalMark {
    pub driver: String,
    pub terminal: String,
    pub number: String,
    pub sign: String,
    /// Ссылка для QR-кода на чеке.
    pub url: String,
}

pub trait FiscalDriver: Send + Sync {
    /// Вызывается до сохранения чека: если регистрация не прошла, продажи нет.
    fn register(&self, receipt: &Receipt) -> Result<Option<FiscalMark>, String>;
}

/// Фискальная касса не подключена: чек печатается с пометкой «нефискальный».
pub struct NoFiscal;

impl FiscalDriver for NoFiscal {
    fn register(&self, _: &Receipt) -> Result<Option<FiscalMark>, String> {
        Ok(None)
    }
}

//! Поддельный справочник товаров для спайка. В полной версии товары придут из kassa/core (SQLite).
// Цены записаны в тийинах как 14_500_00: сумы и тийины разделены подчёркиванием.
#![allow(clippy::inconsistent_digit_grouping)]

use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Product {
    pub id: u32,
    pub barcode: String,
    pub name: String,
    pub unit: &'static str,
    /// Цена в тийинах.
    pub price: i64,
    /// Остаток в тысячных.
    pub stock: i64,
}

const NAMES: &[(&str, &str, i64)] = &[
    ("Молоко «Простоквашино» 2,5% 1 л", "шт", 14_500_00),
    ("Хлеб «Бородинский» нарезной", "шт", 6_000_00),
    ("Сахар-песок", "кг", 13_900_00),
    ("Чай чёрный «Ахмад» 100 пак.", "шт", 42_000_00),
    ("Масло подсолнечное «Шедрый» 1 л", "шт", 24_500_00),
    ("Яйцо куриное С1, 10 шт", "уп", 19_000_00),
    ("Рис «Лазер» ферганский", "кг", 21_000_00),
    ("Сыр «Российский» 45%", "кг", 98_000_00),
    ("Колбаса «Докторская» варёная", "кг", 87_500_00),
    ("Вода «Ташкентская» 1,5 л без газа", "шт", 4_000_00),
    ("Печенье «Юбилейное» молочное", "шт", 9_800_00),
    ("Шоколад «Алёнка» 90 г", "шт", 12_300_00),
    ("Мука пшеничная в/с", "кг", 7_200_00),
    ("Кофе растворимый «Якобс Монарх» 95 г", "шт", 68_000_00),
    ("Йогурт «Нестле» клубника 2,9%", "шт", 8_900_00),
    ("Макароны «Макфа» спагетти 450 г", "шт", 11_500_00),
    ("Сок «Дена» яблочный 1 л", "шт", 15_700_00),
    ("Помидоры тепличные", "кг", 18_000_00),
    ("Огурцы", "кг", 12_000_00),
    ("Картофель молодой", "кг", 6_500_00),
];

pub struct Catalog {
    pub products: Vec<Product>,
    by_barcode: HashMap<String, usize>,
}

impl Catalog {
    /// `count` товаров: первые 20 с «красивыми» кодами 4780000000014.., остальные сгенерированы.
    pub fn fake(count: usize) -> Self {
        let mut products = Vec::with_capacity(count);
        for i in 0..count {
            let (name, unit, price) = NAMES[i % NAMES.len()];
            let series = i / NAMES.len();
            let name = if series == 0 {
                name.to_string()
            } else {
                format!("{name} (партия {series})")
            };
            products.push(Product {
                id: i as u32 + 1,
                barcode: ean13(478_000_000_001 + i as u64),
                name,
                unit,
                price: price + (series as i64 % 7) * 100_00,
                stock: ((i * 37) % 500) as i64 * 1000,
            });
        }
        let by_barcode = products
            .iter()
            .enumerate()
            .map(|(ix, p)| (p.barcode.clone(), ix))
            .collect();
        Self { products, by_barcode }
    }

    pub fn find(&self, code: &str) -> Option<&Product> {
        self.by_barcode.get(code).map(|ix| &self.products[*ix])
    }
}

/// 12 цифр + контрольная цифра EAN-13.
fn ean13(body: u64) -> String {
    let digits = format!("{body:012}");
    let sum: u32 = digits
        .bytes()
        .enumerate()
        .map(|(i, b)| (b - b'0') as u32 * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    format!("{digits}{}", (10 - sum % 10) % 10)
}

#[cfg(test)]
mod tests {
    #[test]
    fn ean() {
        assert_eq!(super::ean13(478_000_000_001), "4780000000014");
    }
}

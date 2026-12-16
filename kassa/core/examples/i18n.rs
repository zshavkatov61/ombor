//! Каталоги переводов кассы (kassa/i18n):
//!   cargo run -p kassa-core --example i18n          — собрать uz-Cyrl.json и uz-new.json из uz.json
//!                                                      и показать, чего не хватает в каталогах;
//!   cargo run -p kassa-core --example i18n -- keys  — все ключи из кода (JSON, в порядке появления);
//!   cargo run -p kassa-core --example i18n -- missing en — ключи без перевода на этот язык (JSON);
//!   … -- translit uz-Cyrl < строки.txt              — строки uz в кириллицу (uz-new — в новую латиницу).
//! en.json и uz.json пишут руками, кириллицу и новую латиницу — только этой командой.

#[path = "../tests/i18n/scan.rs"]
mod scan;

use kassa::i18n::translit;
use std::collections::BTreeSet;

fn code_keys() -> Vec<String> {
    let (found, problems) = scan::scan_all();
    for problem in &problems {
        eprintln!("{problem}");
    }
    let mut seen = BTreeSet::new();
    found.into_iter().map(|f| f.msgid).filter(|k| seen.insert(k.clone())).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("keys") => println!("{}", serde_json::to_string_pretty(&code_keys()).unwrap()),
        Some("translit") => {
            let convert =
                if args.get(1).map(String::as_str) == Some("uz-new") { translit::to_new_latin } else { translit::to_cyrillic };
            for line in std::io::stdin().lines() {
                println!("{}", convert(&line.unwrap()));
            }
        }
        Some("missing") => {
            let locale = args.get(1).expect("укажите язык: en или uz");
            let have: BTreeSet<String> = scan::read_catalog(locale).into_iter().map(|(k, _)| k).collect();
            let missing: Vec<String> = code_keys().into_iter().filter(|k| !have.contains(k)).collect();
            println!("{}", serde_json::to_string_pretty(&missing).unwrap());
        }
        _ => {
            let uz = scan::read_catalog("uz");
            // Кириллица смотрит и на ключ: Ombor латиницей, только если это название программы.
            let convert = |f: fn(&str, &str) -> String| uz.iter().map(|(k, v)| (k.clone(), f(k, v))).collect::<Vec<_>>();
            scan::write_catalog("uz-Cyrl", &convert(translit::cyrillic_entry));
            scan::write_catalog("uz-new", &convert(|_, v| translit::to_new_latin(v)));
            let keys: BTreeSet<String> = code_keys().into_iter().collect();
            for locale in scan::LOCALES {
                let have: BTreeSet<String> = scan::read_catalog(locale).into_iter().map(|(k, _)| k).collect();
                let missing = keys.difference(&have).count();
                let stale = have.difference(&keys).count();
                println!("{locale}: {} переводов, нет {missing}, лишних {stale}", have.len());
            }
        }
    }
}

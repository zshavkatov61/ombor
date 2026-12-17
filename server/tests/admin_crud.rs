//! Админка: добавление, изменение и удаление с записями журнала как у Django, проверки форм,
//! связи многие-ко-многим через raw_id, список (поиск, фильтры, сортировка, страницы),
//! товар со штрихкодами и события кассам.

mod common;
#[path = "admin_support/mod.rs"]
mod support;

use std::time::Duration;

use common::*;
use diesel::prelude::*;
use ombor::models::{Location, Product};
use ombor::schema::{
    catalog_barcode, catalog_category, catalog_product, companies_company, companies_location, companies_location_warehouses,
    stock_supplier,
};
use support::*;

async fn root() -> Browser {
    let p = prefix();
    staff(&mut conn(), &format!("{p}_root"), true, &[]);
    Browser::login(&format!("{p}_root")).await
}

fn company_id(name: &str) -> i64 {
    companies_company::table.filter(companies_company::name.eq(name)).select(companies_company::id).first(&mut conn()).unwrap()
}

async fn post_pairs(browser: &Browser, path: &str, pairs: &[(String, String)]) -> Page {
    let pairs = many(pairs);
    let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    browser.post(path, &refs).await
}

/// «Подключённые склады» — два списка: браузер шлёт каждый выбранный склад отдельным значением. В тестах
/// склады пишутся через запятую и здесь раскрываются в повторы, пустое значение — ни одного.
fn many(pairs: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (key, value) in pairs {
        if key == "warehouses" {
            out.extend(value.split(',').filter(|v| !v.is_empty()).map(|v| (key.clone(), v.to_string())));
        } else {
            out.push((key.clone(), value.clone()));
        }
    }
    out
}

/// Поля формы с заменой и добавлением значений.
fn with(mut pairs: Vec<(String, String)>, changes: &[(&str, &str)]) -> Vec<(String, String)> {
    for (key, value) in changes {
        match pairs.iter_mut().find(|(k, _)| k == key) {
            Some(pair) => pair.1 = value.to_string(),
            None => pairs.push((key.to_string(), value.to_string())),
        }
    }
    pairs
}

/// Подключённые склады магазина из базы.
fn warehouses_of(store: i64) -> Vec<i64> {
    companies_location_warehouses::table
        .filter(companies_location_warehouses::from_location_id.eq(store))
        .select(companies_location_warehouses::to_location_id)
        .order(companies_location_warehouses::to_location_id)
        .load(&mut conn())
        .unwrap()
}

fn place(id: i64) -> Location {
    companies_location::table.find(id).select(Location::as_select()).first(&mut conn()).unwrap()
}

/// Форма места с сохранёнными значениями, как её отправит страница изменения.
fn place_form(place: &Location, changes: &[(&str, &str)]) -> Vec<(String, String)> {
    let linked: Vec<String> = warehouses_of(place.id).iter().map(i64::to_string).collect();
    let pairs = vec![
        ("company".to_string(), place.company_id.to_string()),
        ("kind".to_string(), place.kind.clone()),
        ("name".to_string(), place.name.clone()),
        ("is_active".to_string(), "on".to_string()),
        ("warehouses".to_string(), linked.join(",")),
    ];
    with(pairs, changes)
}

/// Форма товара с сохранёнными значениями, без строк штрихкодов (они не меняются).
fn product_form(product: &Product, changes: &[(&str, &str)]) -> Vec<(String, String)> {
    let pairs = vec![
        ("company".to_string(), product.company_id.to_string()),
        ("category".to_string(), product.category_id.map(|c| c.to_string()).unwrap_or_default()),
        ("name".to_string(), product.name.clone()),
        ("sku".to_string(), product.sku.clone()),
        ("unit".to_string(), product.unit.clone()),
        ("sale_price".to_string(), product.sale_price.to_string()),
        ("cost_price".to_string(), product.cost_price.to_string()),
        ("min_stock".to_string(), product.min_stock.to_string()),
        ("vat_percent".to_string(), product.vat_percent.to_string()),
        ("is_active".to_string(), "on".to_string()),
        ("barcodes-TOTAL_FORMS".to_string(), "0".to_string()),
        ("barcodes-INITIAL_FORMS".to_string(), "0".to_string()),
    ];
    with(pairs, changes)
}

fn product(id: i64) -> Product {
    catalog_product::table.find(id).select(Product::as_select()).first(&mut conn()).unwrap()
}

fn create_category(company: i64, name: &str) -> i64 {
    diesel::insert_into(catalog_category::table)
        .values((catalog_category::company_id.eq(company), catalog_category::name.eq(name)))
        .returning(catalog_category::id)
        .get_result(&mut conn())
        .unwrap()
}

#[tokio::test]
async fn company_crud_is_logged_like_django() {
    let browser = root().await;
    let p = prefix();
    let page = browser
        .post(
            "/admin/companies/company/add/",
            &[("name", ""), ("tin", ""), ("phone", ""), ("is_approved", "on"), ("is_active", "on")],
        )
        .await;
    assert_eq!(page.status, 200);
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибку ниже."), "{text}");
    assert!(text.contains("Обязательное поле."));
    assert!(page.has("<title>Ошибка: Добавить компания | Администрирование сайта Ombor</title>"));
    let long = "x".repeat(201);
    let page = browser
        .post(
            "/admin/companies/company/add/",
            &[("name", &long), ("tin", &"1".repeat(15)), ("is_approved", "on"), ("is_active", "on")],
        )
        .await;
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибки ниже."));
    assert!(text.contains("Убедитесь, что это значение содержит не более 200 символов (сейчас 201)."));
    assert!(text.contains("Убедитесь, что это значение содержит не более 14 символов (сейчас 15)."));

    let name = format!("Новая {p}");
    let page = browser
        .post(
            "/admin/companies/company/add/",
            &[("name", &name), ("tin", ""), ("phone", ""), ("is_approved", "on"), ("is_active", "on"), ("_save", "Сохранить")],
        )
        .await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/companies/company/")));
    let id = company_id(&name);
    let change_url = format!("/admin/companies/company/{id}/change/");
    let list = browser.get("/admin/companies/company/").await;
    assert_eq!(toasts(&list.body), [format!("Компания \"{name}\" был успешно добавлен.")]);
    // Как format_html в Django: название в сообщении ведёт на объект.
    assert!(list.has(&format!("<a href=\"{change_url}\">{name}</a>")), "{}", list.body);

    let renamed = format!("Новая 2 {p}");
    let page = browser
        .post(
            &change_url,
            &[("name", &renamed), ("tin", ""), ("phone", "+998"), ("is_approved", "on"), ("is_active", "on"), ("_continue", "1")],
        )
        .await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some(change_url.as_str())));
    let form = browser.get(&change_url).await;
    assert_eq!(
        toasts(&form.body),
        [format!("Компания “{renamed}“ был изменен успешно. Вы можете отредактировать его снова ниже.")]
    );
    assert!(form.has("<title>Изменить компания | Администрирование сайта Ombor</title>"));

    let page = browser
        .post(
            &change_url,
            &[
                ("name", &renamed),
                ("tin", ""),
                ("phone", "+998"),
                ("is_approved", "on"),
                ("is_active", "on"),
                ("_addanother", "1"),
            ],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/admin/companies/company/add/"));
    assert_eq!(
        browser.messages().await,
        [format!("Компания “{renamed}“ был изменен. Вы можете добавить еще один компания ниже.")]
    );

    let page = browser.post(&change_url, &[("name", &renamed), ("tin", ""), ("phone", "+998"), ("is_approved", "on")]).await;
    assert_eq!(page.location.as_deref(), Some("/admin/companies/company/"));
    assert_eq!(browser.messages().await, [format!("Компания “{renamed}“ был успешно изменен.")]);

    let delete_url = format!("/admin/companies/company/{id}/delete/");
    let confirm = browser.get(&delete_url).await;
    let text = confirm.text();
    assert!(
        text.contains(&format!(
            "Вы уверены, что хотите удалить компания \"{renamed}\"? Все следующие связанные объекты также будут удалены:"
        )),
        "{text}"
    );
    assert!(text.contains("Краткая статистика Компании: 1 Объекты"), "{text}");
    assert!(text.contains(&format!("Компания: {renamed}")));
    let page = browser.post(&delete_url, &[("post", "yes")]).await;
    assert_eq!(page.location.as_deref(), Some("/admin/companies/company/"));
    assert_eq!(browser.messages().await, [format!("Компания “{renamed}“ был успешно удален.")]);

    let page = browser.get(&change_url).await;
    assert_eq!((page.status, page.location.as_deref()), (302, Some("/admin/")));
    assert_eq!(browser.messages().await, [format!("Компания с ID “{id}“ не существует. Возможно оно было удалено?")]);

    let entries = log_entries(&mut conn(), "companies", "company", &id.to_string());
    assert_eq!(
        entries,
        [
            (1, name.clone(), "[{\"added\": {}}]".to_string()),
            (
                2,
                renamed.clone(),
                "[{\"changed\": {\"fields\": [\"\\u041d\\u0430\\u0437\\u0432\\u0430\\u043d\\u0438\\u0435\", \"\\u0422\\u0435\\u043b\\u0435\\u0444\\u043e\\u043d\"]}}]"
                    .to_string()
            ),
            (2, renamed.clone(), "[]".to_string()),
            (2, renamed.clone(), "[{\"changed\": {\"fields\": [\"\\u0410\\u043a\\u0442\\u0438\\u0432\\u043d\\u0430\"]}}]".to_string()),
            (3, renamed.clone(), String::new()),
        ]
    );
}

#[tokio::test]
async fn save_buttons_and_history() {
    let browser = root().await;
    let p = prefix();
    let name = format!("Третья {p}");
    let page = browser
        .post("/admin/companies/company/add/", &[("name", &name), ("is_approved", "on"), ("is_active", "on"), ("_continue", "1")])
        .await;
    let id = company_id(&name);
    let change_url = format!("/admin/companies/company/{id}/change/");
    assert_eq!(page.location.as_deref(), Some(change_url.as_str()));
    let form = browser.get(&change_url).await;
    assert_eq!(
        toasts(&form.body),
        [format!("Компания \"{name}\" был успешно добавлен. Вы можете снова изменить этот объект ниже.")]
    );
    for button in
        ["Сохранить", "Сохранить и добавить другой объект", "Сохранить и продолжить редактирование", "Удалить", "История"]
    {
        assert!(form.text().contains(button), "{button}");
    }
    let other = format!("Четвёртая {p}");
    let page = browser
        .post(
            "/admin/companies/company/add/",
            &[("name", &other), ("is_approved", "on"), ("is_active", "on"), ("_addanother", "1")],
        )
        .await;
    assert_eq!(page.location.as_deref(), Some("/admin/companies/company/add/"));
    assert_eq!(
        browser.messages().await,
        [format!("Компания “{other}“ был успешно добавлен. Вы можете добавить еще один компания ниже.")]
    );
    browser.post(&change_url, &[("name", &format!("{name}!")), ("is_approved", "on"), ("is_active", "on")]).await;
    let history = browser.get(&format!("/admin/companies/company/{id}/history/")).await;
    assert_eq!(history.status, 200);
    let text = history.text();
    assert!(
        history.has(&format!("<title>История изменений: {name}! | Администрирование сайта Ombor</title>")),
        "{}",
        history.body
    );
    let first = text.find("Добавлено.").unwrap();
    let second = text.find("Изменено Название.").unwrap();
    assert!(first < second, "старые записи сверху: {text}");
    assert!(text.contains("2 записи"));
    assert!(text.contains(" г. "), "дата в формате DATETIME_FORMAT: {text}");
    // История удалённого объекта: предупреждение и переход на главную.
    let missing = browser.get("/admin/companies/company/999999999/history/").await;
    assert_eq!((missing.status, missing.location.as_deref()), (302, Some("/admin/")));
}

#[tokio::test]
async fn location_warehouses_through_raw_ids() {
    let w = make_world();
    let browser = root().await;
    let company = w.company.id.to_string();
    let wh = format!("{},{}", w.wh1.id, w.wh2.id);
    let base = |name: &'static str| {
        vec![
            ("company", company.clone()),
            ("kind", "store".to_string()),
            ("name", name.to_string()),
            ("is_active", "on".to_string()),
        ]
    };
    let pairs = |extra: &[(&str, &str)], name: &'static str| -> Vec<(String, String)> {
        let mut all: Vec<(String, String)> = base(name).into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        all.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        all
    };
    async fn post(browser: &Browser, path: &str, pairs: Vec<(String, String)>) -> Page {
        let pairs = many(&pairs);
        let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        browser.post(path, &refs).await
    }
    let page = post(&browser, "/admin/companies/location/add/", pairs(&[("warehouses", &wh)], "Магазин 3")).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let id: i64 = companies_location::table
        .filter(companies_location::company_id.eq(w.company.id))
        .filter(companies_location::name.eq("Магазин 3"))
        .select(companies_location::id)
        .first(&mut conn())
        .unwrap();
    let linked: Vec<i64> = companies_location_warehouses::table
        .filter(companies_location_warehouses::from_location_id.eq(id))
        .select(companies_location_warehouses::to_location_id)
        .order(companies_location_warehouses::to_location_id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(linked, [w.wh1.id, w.wh2.id]);

    let page = post(&browser, "/admin/companies/location/add/", pairs(&[("warehouses", "999999999")], "Магазин 3")).await;
    let text = page.text();
    assert!(text.contains("Пожалуйста, исправьте ошибки ниже."), "{text}");
    assert!(text.contains("Такое название уже есть."));
    assert!(text.contains("Выберите корректный вариант. 999999999 нет среди допустимых значений."));
    let page = post(&browser, "/admin/companies/location/add/", pairs(&[("warehouses", "abc")], "Магазин 4")).await;
    assert!(page.text().contains("“abc” является неверным значением."), "{}", page.text());
    let mut bad_company = pairs(&[], "Магазин 4");
    bad_company[0].1 = "999999999".into();
    let page = post(&browser, "/admin/companies/location/add/", bad_company).await;
    assert!(page.text().contains("Выберите корректный вариант. Вашего варианта нет среди допустимых значений."));
    let mut bad_kind = pairs(&[], "Магазин 4");
    bad_kind[1].1 = "other".into();
    let page = post(&browser, "/admin/companies/location/add/", bad_kind).await;
    assert!(page.text().contains("Выберите корректный вариант. other нет среди допустимых значений."));

    // Изменение: снят «работает», остался один склад.
    let change = format!("/admin/companies/location/{id}/change/");
    let form = browser.get(&change).await;
    for wh in [&w.wh1, &w.wh2] {
        assert!(form.has(&format!("<option value=\"{}\" data-group=\"{}\" selected>", wh.id, wh.company_id)), "{}", form.body);
    }
    assert!(form.has(&format!("<a href=\"/admin/companies/company/{}/change/\">{}</a>", w.company.id, w.company.name)));
    let mut changed = pairs(&[("warehouses", &w.wh1.id.to_string())], "Магазин 3");
    changed.retain(|(k, _)| k != "is_active");
    let page = post(&browser, &change, changed).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let entries = log_entries(&mut conn(), "companies", "location", &id.to_string());
    assert_eq!(entries[0], (1, "Магазин 3".to_string(), "[{\"added\": {}}]".to_string()));
    assert_eq!(
        entries[1].2,
        "[{\"changed\": {\"fields\": [\"\\u0420\\u0430\\u0431\\u043e\\u0442\\u0430\\u0435\\u0442\", \"\\u041f\\u043e\\u0434\\u043a\\u043b\\u044e\\u0447\\u0451\\u043d\\u043d\\u044b\\u0435 \\u0441\\u043a\\u043b\\u0430\\u0434\\u044b\"]}}]"
    );
    let history = browser.get(&format!("/admin/companies/location/{id}/history/")).await;
    assert!(history.text().contains("Изменено Работает и Подключённые склады."), "{}", history.text());
}

/// Окно выбора подключённых складов показывает склады компании магазина, и сохраняются только
/// они: ни чужая компания, ни магазин, ни сам магазин (касса магазина видит остатки этих складов).
#[tokio::test]
async fn store_links_only_to_warehouses_of_its_company() {
    let w = make_world();
    let other = make_world();
    let browser = root().await;
    let shop = format!("/admin/companies/location/{}/change/", w.shop1.id);
    let page = browser.get(&shop).await;
    // Два списка: склады всех компаний с data-group компании (форма показывает только свои),
    // магазинов среди них нет; подключённый склад отмечен.
    let check = |place: &Location| format!("<option value=\"{}\" data-group=\"{}\"", place.id, place.company_id);
    for (place, shown) in [(&w.wh1, true), (&w.wh2, true), (&other.wh1, true), (&w.shop1, false), (&w.shop2, false)] {
        assert_eq!(page.body.contains(&check(place)), shown, "{} {}", place.name, place.id);
    }
    assert!(page.has(&format!("<option value=\"{}\" data-group=\"{}\" selected>", w.wh1.id, w.company.id)), "{}", page.body);
    assert!(!page.has("lookup_id_warehouses"));

    let wrong = "Магазин подключается только к складам своей компании.";
    for bad in [format!("{},{}", w.wh1.id, w.shop2.id), other.wh1.id.to_string(), w.shop1.id.to_string()] {
        let page = post_pairs(&browser, &shop, &place_form(&w.shop1, &[("warehouses", &bad)])).await;
        assert_eq!(page.status, 200, "{bad}");
        assert!(page.text().contains(wrong), "{bad}: {}", page.text());
        assert_eq!(warehouses_of(w.shop1.id), [w.wh1.id], "{bad}");
    }
    let both = format!("{},{}", w.wh1.id, w.wh2.id);
    let page = post_pairs(&browser, &shop, &place_form(&w.shop1, &[("warehouses", &both)])).await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert_eq!(warehouses_of(w.shop1.id), [w.wh1.id, w.wh2.id]);

    // У склада подключённых складов не бывает: ни при изменении, ни при добавлении.
    let only_store = "Склады подключаются только к магазину.";
    let wh1 = format!("/admin/companies/location/{}/change/", w.wh1.id);
    let page = post_pairs(&browser, &wh1, &place_form(&w.wh1, &[("warehouses", &w.wh2.id.to_string())])).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains(only_store), "{}", page.text());
    assert!(warehouses_of(w.wh1.id).is_empty());
    let company = w.company.id.to_string();
    let wh2 = w.wh2.id.to_string();
    let new = |kind: &str, warehouses: &str| {
        with(Vec::new(), &[("company", &company), ("kind", kind), ("name", "Новое место"), ("warehouses", warehouses)])
    };
    let page = post_pairs(&browser, "/admin/companies/location/add/", &new("warehouse", &wh2)).await;
    assert!(page.text().contains(only_store), "{}", page.text());
    let page = post_pairs(&browser, "/admin/companies/location/add/", &new("store", &other.wh2.id.to_string())).await;
    assert!(page.text().contains(wrong), "{}", page.text());
    let page = post_pairs(&browser, "/admin/companies/location/add/", &new("store", &wh2)).await;
    assert_eq!(page.status, 302, "{}", page.text());
}

/// Вид и компанию места с пользователями, кассами, связями, остатками или документами не меняют:
/// роль пользователей перестала бы совпадать с местом, а остатки ушли бы в чужую компанию.
/// Пустое место поменять можно; свои склады магазина задаёт эта же форма.
#[tokio::test]
async fn used_place_keeps_kind_and_company() {
    let w = make_world();
    fill(&w);
    let other = make_world();
    let browser = root().await;
    let path = |place: &Location| format!("/admin/companies/location/{}/change/", place.id);
    let page = post_pairs(&browser, &path(&w.wh2), &place_form(&w.wh2, &[("kind", "store")])).await;
    assert_eq!(page.status, 200);
    let text = page.text();
    assert!(
        text.contains("Вид нельзя изменить: у склада есть подключённые магазины и пользователи. Создайте новый магазин."),
        "{text}"
    );
    let moved = other.company.id.to_string();
    let page =
        post_pairs(&browser, &path(&w.wh1), &place_form(&w.wh1, &[("company", &moved), ("name", "Склад 1 перенос")])).await;
    assert_eq!(page.status, 200);
    let text = page.text();
    assert!(
        text.contains("Компанию нельзя изменить: у склада есть подключённые магазины, пользователи, остатки и документы."),
        "{text}"
    );
    let page = post_pairs(&browser, &path(&w.shop1), &place_form(&w.shop1, &[("kind", "warehouse"), ("warehouses", "")])).await;
    assert!(
        page.text().contains("Вид нельзя изменить: у магазина есть кассы и пользователи. Создайте новый склад."),
        "{}",
        page.text()
    );
    // Скрипт очистил скрытое поле складов, но форма с ошибкой показывает сохранённые связи:
    // вернув вид «Магазин», их не потеряют.
    assert!(page.has(&format!("<option value=\"{}\" data-group=\"{}\" selected>", w.wh1.id, w.company.id)), "{}", page.body);
    assert_eq!((place(w.wh2.id).kind.as_str(), place(w.wh1.id).company_id), ("warehouse", w.company.id));
    assert_eq!((place(w.shop1.id).kind.as_str(), warehouses_of(w.shop1.id)), ("store", vec![w.wh1.id]));

    // Новый магазин, подключённый к складу, но без всего остального: становится складом,
    // связь снимается этой же формой (скрипт очищает скрытое поле), потом меняет компанию.
    let fresh = create_location(&mut conn(), &w.company, "store", "Магазин 9");
    link(&mut conn(), &fresh, &w.wh1);
    let page = post_pairs(&browser, &path(&fresh), &place_form(&fresh, &[("kind", "warehouse"), ("warehouses", "")])).await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert!(warehouses_of(fresh.id).is_empty());
    let page = post_pairs(&browser, &path(&fresh), &place_form(&place(fresh.id), &[("company", &moved)])).await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert_eq!((place(fresh.id).kind.as_str(), place(fresh.id).company_id), ("warehouse", other.company.id));
}

/// Категория товара — только своей компании; окно выбора показывает категории компании товара.
/// Компанию товара с остатками и документами, категории с товарами и поставщика с приходами
/// не меняют; товар без них переходит вместе со штрихкодами, и кассы обеих компаний узнают.
#[tokio::test]
async fn product_category_and_supplier_stay_in_their_company() {
    let w = make_world();
    let other = make_world();
    let browser = root().await;
    let own = create_category(w.company.id, "Напитки");
    let alien = create_category(other.company.id, "Чужая категория");
    let tea = format!("/admin/catalog/product/{}/change/", w.tea.id);
    let page = browser.get(&tea).await;
    let lookup = format!("href=\"/admin/catalog/category/?_to_field=id&_popup=1&company__id__exact={}\"", w.company.id);
    assert!(page.has(&lookup), "{}", page.body);
    let popup = browser.get(&format!("/admin/catalog/category/?_to_field=id&_popup=1&company__id__exact={}", w.company.id)).await;
    assert!(popup.has(&format!("data-lookup-value=\"{own}\"")) && !popup.has(&format!("data-lookup-value=\"{alien}\"")));

    let page = post_pairs(&browser, &tea, &product_form(&w.tea, &[("category", &alien.to_string())])).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Категория другой компании."), "{}", page.text());
    assert_eq!(product(w.tea.id).category_id, None);
    let page = post_pairs(&browser, &tea, &product_form(&w.tea, &[("category", &own.to_string())])).await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert_eq!(product(w.tea.id).category_id, Some(own));
    // Сменили только компанию товара: прежняя категория теперь чужая.
    let moved = other.company.id.to_string();
    let page = post_pairs(&browser, &tea, &product_form(&product(w.tea.id), &[("company", &moved)])).await;
    assert!(page.text().contains("Категория другой компании."), "{}", page.text());

    // Категорию с товарами в другую компанию не переносят.
    let category = format!("/admin/catalog/category/{own}/change/");
    let page = browser.post(&category, &[("company", &moved), ("name", "Напитки")]).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Компанию нельзя изменить: у категории есть товары."), "{}", page.text());

    // Товар с остатками и приходом остаётся в своей компании.
    fill(&w);
    let sugar = format!("/admin/catalog/product/{}/change/", w.sugar.id);
    let page = post_pairs(&browser, &sugar, &product_form(&product(w.sugar.id), &[("company", &moved)])).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Компанию нельзя изменить: у товара есть остатки и документы."), "{}", page.text());
    assert_eq!(product(w.sugar.id).company_id, w.company.id);

    // Товар без остатков и документов переходит, штрихкоды с ним, кассы обеих компаний узнают.
    let salt = create_product(&mut conn(), &w.company, "Соль", "pcs", "3000");
    create_barcode(&mut conn(), &salt, "4780000000555");
    events_ready().await;
    let hub = server().state.hub.clone();
    let mut old_company = hub.join(vec![format!("company.{}", w.company.id)]);
    let mut new_company = hub.join(vec![format!("company.{}", other.company.id)]);
    let page = post_pairs(
        &browser,
        &format!("/admin/catalog/product/{}/change/", salt.id),
        &product_form(&salt, &[("company", &moved)]),
    )
    .await;
    assert_eq!(page.status, 302, "{}", page.text());
    assert_eq!(product(salt.id).company_id, other.company.id);
    let codes: Vec<i64> = catalog_barcode::table
        .filter(catalog_barcode::product_id.eq(salt.id))
        .select(catalog_barcode::company_id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(codes, [other.company.id]);
    for member in [&mut old_company, &mut new_company] {
        let got = tokio::time::timeout(Duration::from_secs(3), member.events.recv()).await.unwrap();
        assert_eq!(got.as_deref(), Some("catalog"));
    }

    // Поставщика с приходами в другую компанию не переносят.
    let supplier: ombor::models::Supplier = diesel::insert_into(stock_supplier::table)
        .values((
            stock_supplier::name.eq("Поставщик Х"),
            stock_supplier::phone.eq(""),
            stock_supplier::company_id.eq(w.company.id),
        ))
        .returning(ombor::models::Supplier::as_returning())
        .get_result(&mut conn())
        .unwrap();
    let lines = serde_json::json!([line(&w.tea, "1", Some("10000"))]);
    ombor::domain::stock::create_receipt(&mut conn(), &w.wh1_user, &w.wh1, &lines, Some(&supplier), "", None).unwrap();
    let path = format!("/admin/stock/supplier/{}/change/", supplier.id);
    let page = browser.post(&path, &[("company", &moved), ("name", "Поставщик Х"), ("phone", "")]).await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Компанию нельзя изменить: у поставщика есть приходы."), "{}", page.text());
    let page = browser.post(&path, &[("company", &w.company.id.to_string()), ("name", "Поставщик Х"), ("phone", "+998")]).await;
    assert_eq!(page.status, 302, "{}", page.text());
}

#[tokio::test]
async fn changelist_searches_filters_sorts_and_pages() {
    let browser = root().await;
    let p = prefix();
    let conn = &mut conn();
    // Компания вне поиска: «N результатов (M всего)» показывается, только когда M больше N.
    create_company(conn, &format!("Другая {}", prefix()));
    for n in 0..105 {
        let company = create_company(conn, &format!("{p} фирма {n:03}"));
        if n % 2 == 1 {
            diesel::update(companies_company::table.find(company.id))
                .set(companies_company::is_active.eq(false))
                .execute(conn)
                .unwrap();
        }
    }
    // Фраза в кавычках (smart_split): префикс другого теста вроде «t1x21» не совпадёт.
    let phrase = format!("\"{p} фирма\"");
    let q = form_urlencoded::byte_serialize(phrase.as_bytes()).collect::<String>();
    let first = browser.get(&format!("/admin/companies/company/?q={q}")).await;
    assert_eq!(first.status, 200);
    let text = first.text();
    assert!(text.contains("105 результатов ("), "{text}");
    assert_eq!(first.body.matches("name=\"_selected_action\"").count(), 100);
    assert!(text.contains("105 компании"));
    assert!(first.has("Показать все"));
    let second = browser.get(&format!("/admin/companies/company/?p=2&q={q}")).await;
    assert_eq!(second.body.matches("name=\"_selected_action\"").count(), 5);
    let all = browser.get(&format!("/admin/companies/company/?all=&q={q}")).await;
    assert_eq!(all.body.matches("name=\"_selected_action\"").count(), 105);
    // Неверный номер страницы — переход с ?e=1, как IncorrectLookupParameters.
    let wrong = browser.get(&format!("/admin/companies/company/?p=9&q={q}")).await;
    assert_eq!((wrong.status, wrong.location.as_deref()), (302, Some("/admin/companies/company/?e=1")));
    // Фильтр «активна: нет» и сортировка по названию в обратном порядке.
    let filtered = browser.get(&format!("/admin/companies/company/?is_active__exact=0&o=-1&q={q}")).await;
    let text = filtered.text();
    assert!(text.contains("52 результата"), "{text}");
    let a = text.find(&format!("{p} фирма 103")).unwrap();
    let b = text.find(&format!("{p} фирма 001")).unwrap();
    assert!(a < b, "по убыванию названия");
    let ascending = browser.get(&format!("/admin/companies/company/?is_active__exact=0&o=1&q={q}")).await;
    let text = ascending.text();
    assert!(text.find(&format!("{p} фирма 001")).unwrap() < text.find(&format!("{p} фирма 103")).unwrap());
    // Ссылки фильтра сохраняют поиск.
    assert!(
        filtered.has(&format!("?is_active__exact=1&amp;o=-1&amp;q={q}"))
            || filtered.has(&format!("?is_active__exact=1&o=-1&q={q}")),
        "{}",
        filtered.body
    );
    // Счётчики у вариантов фильтра (show_facets), с учётом поиска, но без своего фильтра.
    assert!(filtered.text().contains("Показать счётчики"));
    let facets = browser.get(&format!("/admin/companies/company/?_facets=True&is_active__exact=0&q={q}")).await;
    let text = facets.text();
    assert!(text.contains("Скрыть счётчики"), "{text}");
    assert!(text.contains("Да (53)") && text.contains("Нет (52)"), "{text}");
    // Неизвестный параметр фильтра.
    let bad = browser.get("/admin/companies/company/?nope=1").await;
    assert_eq!((bad.status, bad.location.as_deref()), (302, Some("/admin/companies/company/?e=1")));
    // Поиск по связанному полю: склады по названию компании.
    let w = make_world();
    let q = form_urlencoded::byte_serialize(w.company.name.as_bytes()).collect::<String>();
    let places = browser.get(&format!("/admin/companies/location/?q={q}")).await;
    assert!(places.text().contains("4 результата"), "{}", places.text());
    // Поиск товара по штрихкоду (обратная связь barcodes__code).
    let found = browser.get(&format!("/admin/catalog/product/?q=4780000000017&company__id__exact={}", w.company.id)).await;
    assert!(found.text().contains("1 результат"), "{}", found.text());
}

#[tokio::test]
async fn product_with_barcodes_sends_catalog_events() {
    let w = make_world();
    let browser = root().await;
    events_ready().await;
    let hub = server().state.hub.clone();
    let mut member = hub.join(vec![format!("company.{}", w.company.id)]);
    let company = w.company.id.to_string();
    let page = browser
        .post(
            "/admin/catalog/product/add/",
            &[
                ("company", &company),
                ("category", ""),
                ("name", "Кофе"),
                ("sku", "K-1"),
                ("unit", "pcs"),
                ("sale_price", "25000"),
                ("cost_price", "0"),
                ("min_stock", "0"),
                ("mxik", ""),
                ("package_code", ""),
                ("vat_percent", "0"),
                ("is_active", "on"),
                ("barcodes-TOTAL_FORMS", "3"),
                ("barcodes-INITIAL_FORMS", "0"),
                ("barcodes-0-code", "4780000000101"),
                ("barcodes-1-code", "4780000000102"),
                ("barcodes-2-code", ""),
            ],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    let got = tokio::time::timeout(Duration::from_secs(3), member.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("catalog"));
    let (id, updated): (i64, ombor::time::Moment) = catalog_product::table
        .filter(catalog_product::company_id.eq(w.company.id))
        .filter(catalog_product::name.eq("Кофе"))
        .select((catalog_product::id, catalog_product::updated_at))
        .first(&mut conn())
        .unwrap();
    let codes: Vec<String> = catalog_barcode::table
        .filter(catalog_barcode::product_id.eq(id))
        .select(catalog_barcode::code)
        .order(catalog_barcode::id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(codes, ["4780000000101", "4780000000102"]);
    let entries = log_entries(&mut conn(), "catalog", "product", &id.to_string());
    assert_eq!(
        entries[0].2,
        "[{\"added\": {}}, {\"added\": {\"name\": \"\\u0448\\u0442\\u0440\\u0438\\u0445\\u043a\\u043e\\u0434\", \"object\": \"4780000000101\"}}, {\"added\": {\"name\": \"\\u0448\\u0442\\u0440\\u0438\\u0445\\u043a\\u043e\\u0434\", \"object\": \"4780000000102\"}}]"
    );

    // Повтор штрихкода компании — ошибка в строке, а не 500.
    let ids: Vec<i64> = catalog_barcode::table
        .filter(catalog_barcode::product_id.eq(id))
        .select(catalog_barcode::id)
        .order(catalog_barcode::id)
        .load(&mut conn())
        .unwrap();
    let change = format!("/admin/catalog/product/{id}/change/");
    let (first, second) = (ids[0].to_string(), ids[1].to_string());
    let page = browser
        .post(
            &change,
            &[
                ("company", &company),
                ("name", "Кофе молотый"),
                ("sku", "K-1"),
                ("unit", "pcs"),
                ("sale_price", "25000.00"),
                ("cost_price", "0.00"),
                ("min_stock", "0.000"),
                ("vat_percent", "0"),
                ("is_active", "on"),
                ("barcodes-TOTAL_FORMS", "3"),
                ("barcodes-INITIAL_FORMS", "2"),
                ("barcodes-0-id", &first),
                ("barcodes-0-code", "4780000000101"),
                ("barcodes-1-id", &second),
                ("barcodes-1-code", "4780000000102"),
                ("barcodes-1-DELETE", "on"),
                ("barcodes-2-code", "4780000000017"),
            ],
        )
        .await;
    assert_eq!(page.status, 200);
    assert!(page.text().contains("Штрихкод с такими значениями полей Компания и Штрихкод уже существует."), "{}", page.text());
    // Без повтора: переименование, удаление второго штрихкода, новый штрихкод.
    let page = browser
        .post(
            &change,
            &[
                ("company", &company),
                ("name", "Кофе молотый"),
                ("sku", "K-1"),
                ("unit", "pcs"),
                ("sale_price", "25000.00"),
                ("cost_price", "0.00"),
                ("min_stock", "0.000"),
                ("vat_percent", "0"),
                ("is_active", "on"),
                ("barcodes-TOTAL_FORMS", "3"),
                ("barcodes-INITIAL_FORMS", "2"),
                ("barcodes-0-id", &first),
                ("barcodes-0-code", "4780000000101"),
                ("barcodes-1-id", &second),
                ("barcodes-1-code", "4780000000102"),
                ("barcodes-1-DELETE", "on"),
                ("barcodes-2-code", "4780000000103"),
            ],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    let got = tokio::time::timeout(Duration::from_secs(3), member.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("catalog"));
    let after: ombor::time::Moment =
        catalog_product::table.find(id).select(catalog_product::updated_at).first(&mut conn()).unwrap();
    assert!(after > updated, "auto_now обновляет updated_at");
    let codes: Vec<String> = catalog_barcode::table
        .filter(catalog_barcode::product_id.eq(id))
        .select(catalog_barcode::code)
        .order(catalog_barcode::id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(codes, ["4780000000101", "4780000000103"]);
    let entries = log_entries(&mut conn(), "catalog", "product", &id.to_string());
    assert_eq!(
        entries[1].2,
        "[{\"changed\": {\"fields\": [\"\\u041d\\u0430\\u0437\\u0432\\u0430\\u043d\\u0438\\u0435\"]}}, {\"added\": {\"name\": \"\\u0448\\u0442\\u0440\\u0438\\u0445\\u043a\\u043e\\u0434\", \"object\": \"4780000000103\"}}, {\"deleted\": {\"name\": \"\\u0448\\u0442\\u0440\\u0438\\u0445\\u043a\\u043e\\u0434\", \"object\": \"4780000000102\"}}]"
    );
    // Удаление товара тоже сообщает кассам.
    let page = browser.post(&format!("/admin/catalog/product/{id}/delete/"), &[("post", "yes")]).await;
    assert_eq!(page.status, 302, "{}", page.text());
    let got = tokio::time::timeout(Duration::from_secs(3), member.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("catalog"));
    assert_eq!(count_where(&mut conn(), "catalog_barcode", "product_id", id), 0);
}

#[tokio::test]
async fn number_and_choice_validation() {
    let w = make_world();
    let browser = root().await;
    let company = w.company.id.to_string();
    let page = browser
        .post(
            "/admin/catalog/product/add/",
            &[
                ("company", &company),
                ("name", "Плохой"),
                ("unit", "box"),
                ("sale_price", "12,5"),
                ("cost_price", "-1"),
                ("min_stock", "1.0001"),
                ("mxik", "123"),
                ("vat_percent", "5"),
                ("barcodes-TOTAL_FORMS", "0"),
                ("barcodes-INITIAL_FORMS", "0"),
            ],
        )
        .await;
    let text = page.text();
    assert!(text.contains("Выберите корректный вариант. box нет среди допустимых значений."), "{text}");
    assert!(text.contains("Введите число."));
    assert!(text.contains("Убедитесь, что это значение больше либо равно 0."));
    assert!(text.contains("Убедитесь, что вы ввели не более 3 цифр после запятой."));
    assert!(text.contains("ИКПУ состоит из 17 цифр."));
    assert!(text.contains("Выберите корректный вариант. 5 нет среди допустимых значений."));
}

/// Склад подключили к магазину в админке: касса магазина сразу получает stock и берёт новый
/// список складов, а не ждёт полного обмена.
#[tokio::test]
async fn linking_warehouse_tells_the_store_kassa() {
    let w = make_world();
    let browser = root().await;
    events_ready().await;
    let hub = server().state.hub.clone();
    let mut member = hub.join(vec![format!("place.{}", w.shop1.id)]);
    let path = format!("/admin/companies/location/{}/change/", w.shop1.id);
    let company = w.company.id.to_string();
    let (wh1, wh2) = (w.wh1.id.to_string(), w.wh2.id.to_string());
    let page = browser
        .post(
            &path,
            &[
                ("company", &company),
                ("kind", "store"),
                ("name", &w.shop1.name),
                ("address", ""),
                ("phone", ""),
                ("is_active", "on"),
                ("warehouses", &wh1),
                ("warehouses", &wh2),
            ],
        )
        .await;
    assert_eq!(page.status, 302, "{}", page.text());
    let got = tokio::time::timeout(Duration::from_secs(3), member.events.recv()).await.unwrap();
    assert_eq!(got.as_deref(), Some("stock"));
    let linked: Vec<i64> = companies_location_warehouses::table
        .filter(companies_location_warehouses::from_location_id.eq(w.shop1.id))
        .select(companies_location_warehouses::to_location_id)
        .order(companies_location_warehouses::to_location_id)
        .load(&mut conn())
        .unwrap();
    assert_eq!(linked, vec![w.wh1.id, w.wh2.id]);
}

/// В двух списках «Подключённых складов» у склада видна его компания: одинаковые названия
/// складов разных компаний не путаются.
#[tokio::test]
async fn warehouse_choices_show_their_company() {
    let w = make_world();
    let browser = root().await;
    let page = browser.get(&format!("/admin/companies/location/{}/change/", w.shop1.id)).await;
    let option = format!(
        "<option value=\"{}\" data-group=\"{}\" selected>{} ({})</option>",
        w.wh1.id, w.company.id, w.wh1.name, w.company.name
    );
    assert!(page.has(&option), "{}", page.body);
}

//! Формы кабинета (cabinet/forms.py) и их HTML как у виджетов Django 5.2.
//!
//! Поле рисуется в том же виде, что `{{ field }}` в Django: тот же порядок атрибутов
//! (атрибуты виджета, required, aria-invalid, aria-describedby, id), значения формы после
//! ошибки как отправлены, пароли не возвращаются. Тексты ошибок — переводы Django слово в слово.

use std::collections::BTreeMap;

use minijinja::Value;
use minijinja::value::Serde;
use rust_decimal::Decimal;
use serde::Serialize;

use super::common::Params;
use super::pyfmt::escape;
use crate::domain::py;
use crate::i18n;
use crate::num::{self, Parsed};

pub const REQUIRED: &str = "Обязательное поле.";
pub const INVALID_NUMBER: &str = "Введите число.";
/// ProhibitNullCharactersValidator: текст Django без точки в конце.
pub const NULL_CHARACTER: &str = "Данные содержат запрещённый символ: ноль-байт";
pub const PASSWORD_HELP: &str = "Не короче 8 символов, не только цифры.";

/// Виджет поля.
#[derive(Clone, Debug)]
pub enum Widget {
    /// <input type=...> (text, tel, number).
    Input(&'static str),
    Password,
    Textarea,
    /// <select> с вариантами (значение, подпись).
    Select(Vec<(String, String)>),
    Checkbox,
    /// CheckboxSelectMultiple.
    Checkboxes(Vec<(String, String)>),
}

/// Что пришло в поле или что показать изначально.
#[derive(Clone, Debug)]
pub enum Data {
    /// Строка (нет значения — None).
    Text(Option<String>),
    Flag(bool),
    List(Vec<String>),
}

/// Поле формы со значением и ошибками.
#[derive(Clone, Debug)]
pub struct Field {
    pub name: &'static str,
    pub html_name: String,
    pub label: String,
    pub help: &'static str,
    pub widget: Widget,
    /// Атрибуты виджета по порядку; None — атрибут без значения (autofocus).
    pub attrs: Vec<(&'static str, Option<String>)>,
    pub required: bool,
    pub data: Data,
    pub errors: Vec<String>,
}

/// Поле для шаблона _field.html.
#[derive(Serialize)]
pub struct FieldView {
    pub name: &'static str,
    pub label: String,
    pub id_for_label: String,
    pub html: String,
    pub help_text: String,
    pub errors: Vec<String>,
    /// Одиночный флажок: подпись справа.
    pub check: bool,
    /// Группа флажков.
    pub checks: bool,
}

fn attr(out: &mut String, name: &str, value: &Option<String>) {
    match value {
        Some(value) => out.push_str(&format!(" {name}=\"{}\"", escape(value))),
        None => out.push_str(&format!(" {name}")),
    }
}

impl Field {
    pub fn new(name: &'static str, label: &str, widget: Widget) -> Field {
        Field {
            name,
            html_name: name.to_string(),
            label: label.to_string(),
            help: "",
            widget,
            attrs: Vec::new(),
            required: true,
            data: Data::Text(None),
            errors: Vec::new(),
        }
    }

    pub fn optional(mut self) -> Field {
        self.required = false;
        self
    }

    pub fn help(mut self, help: &'static str) -> Field {
        self.help = help;
        self
    }

    pub fn attr(mut self, name: &'static str, value: &str) -> Field {
        self.attrs.push((name, Some(value.to_string())));
        self
    }

    pub fn flag_attr(mut self, name: &'static str) -> Field {
        self.attrs.push((name, None));
        self
    }

    /// Атрибут maxlength, который CharField добавляет сам.
    pub fn max_length(self, limit: usize) -> Field {
        self.attr("maxlength", &limit.to_string())
    }

    pub fn prefixed(mut self, prefix: Option<&str>) -> Field {
        if let Some(prefix) = prefix {
            self.html_name = format!("{prefix}-{}", self.name);
        }
        self
    }

    pub fn initial(mut self, data: Data) -> Field {
        self.data = data;
        self
    }

    pub fn auto_id(&self) -> String {
        format!("id_{}", self.html_name)
    }

    /// Значение поля строкой (как пришло в форме).
    pub fn text(&self) -> &str {
        match &self.data {
            Data::Text(Some(text)) => text,
            _ => "",
        }
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.errors.push(text.into());
    }

    /// Данные из формы (value_from_datadict).
    pub fn bind(&mut self, post: &Params) {
        self.data = match &self.widget {
            Widget::Checkbox => Data::Flag(match post.get(&self.html_name) {
                None => false,
                Some(value) => match value.to_lowercase().as_str() {
                    "true" => true,
                    "false" => false,
                    _ => !value.is_empty(),
                },
            }),
            Widget::Checkboxes(_) => Data::List(post.list(&self.html_name).into_iter().map(str::to_string).collect()),
            _ => Data::Text(post.get(&self.html_name).map(str::to_string)),
        };
    }

    /// Атрибуты после атрибутов виджета: required, aria-invalid, aria-describedby, id.
    fn widget_attrs(&self) -> Vec<(&'static str, Option<String>)> {
        let mut attrs = self.attrs.clone();
        let fieldset = matches!(self.widget, Widget::Checkboxes(_));
        let select_without_blank =
            matches!(&self.widget, Widget::Select(choices) if choices.first().is_some_and(|(v, _)| !v.is_empty()));
        if self.required && !select_without_blank && !matches!(self.widget, Widget::Checkbox) {
            attrs.push(("required", None));
        }
        if !self.errors.is_empty() {
            attrs.push(("aria-invalid", Some("true".into())));
        }
        if !fieldset {
            let mut described = Vec::new();
            if !self.help.is_empty() {
                described.push(format!("{}_helptext", self.auto_id()));
            }
            if !self.errors.is_empty() {
                described.push(format!("{}_error", self.auto_id()));
            }
            if !described.is_empty() {
                attrs.push(("aria-describedby", Some(described.join(" "))));
            }
        }
        attrs.push(("id", Some(self.auto_id())));
        attrs
    }

    /// {{ field }}
    pub fn render(&self) -> String {
        let attrs = self.widget_attrs();
        let mut out = String::new();
        match &self.widget {
            Widget::Input(kind) => {
                out.push_str(&format!("<input type=\"{kind}\" name=\"{}\"", escape(&self.html_name)));
                if !self.text().is_empty() {
                    out.push_str(&format!(" value=\"{}\"", escape(self.text())));
                }
                for (name, value) in &attrs {
                    attr(&mut out, name, value);
                }
                out.push('>');
            }
            Widget::Password => {
                out.push_str(&format!("<input type=\"password\" name=\"{}\"", escape(&self.html_name)));
                for (name, value) in &attrs {
                    attr(&mut out, name, value);
                }
                out.push('>');
            }
            Widget::Textarea => {
                out.push_str(&format!("<textarea name=\"{}\"", escape(&self.html_name)));
                for (name, value) in &attrs {
                    attr(&mut out, name, value);
                }
                out.push_str(&format!(">\n{}</textarea>", escape(self.text())));
            }
            Widget::Select(choices) => {
                out.push_str(&format!("<select name=\"{}\"", escape(&self.html_name)));
                for (name, value) in &attrs {
                    attr(&mut out, name, value);
                }
                out.push('>');
                let mut selected_one = false;
                for (value, label) in choices {
                    let selected = !selected_one && value == self.text();
                    selected_one |= selected;
                    out.push_str(&format!(
                        "\n  <option value=\"{}\"{}>{}</option>\n",
                        escape(value),
                        if selected { " selected" } else { "" },
                        escape(&i18n::translate(i18n::current(), label))
                    ));
                }
                out.push_str("\n</select>");
            }
            Widget::Checkbox => {
                out.push_str(&format!("<input type=\"checkbox\" name=\"{}\"", escape(&self.html_name)));
                for (name, value) in &attrs {
                    attr(&mut out, name, value);
                }
                if matches!(self.data, Data::Flag(true)) {
                    out.push_str(" checked");
                }
                out.push('>');
            }
            Widget::Checkboxes(choices) => {
                let chosen: Vec<String> = match &self.data {
                    Data::List(values) => values.clone(),
                    _ => Vec::new(),
                };
                out.push_str(&format!("<div id=\"{}\">", escape(&self.auto_id())));
                for (index, (value, label)) in choices.iter().enumerate() {
                    let id = format!("{}_{index}", self.auto_id());
                    out.push_str(&format!(
                        "<div>\n    <label for=\"{}\"><input type=\"checkbox\" name=\"{}\" value=\"{}\"",
                        escape(&id),
                        escape(&self.html_name),
                        escape(value)
                    ));
                    for (name, attr_value) in &attrs {
                        if *name == "id" {
                            attr(&mut out, "id", &Some(id.clone()));
                        } else {
                            attr(&mut out, name, attr_value);
                        }
                    }
                    if chosen.contains(value) {
                        out.push_str(" checked");
                    }
                    out.push_str(&format!(">\n {}</label>\n\n</div>", escape(&i18n::translate(i18n::current(), label))));
                }
                out.push_str("\n</div>");
            }
        }
        out
    }

    /// Поле для шаблона на языке запроса: подписи, подсказка и ошибки из кода — русские ключи.
    pub fn view(&self) -> FieldView {
        let checks = matches!(self.widget, Widget::Checkboxes(_));
        let locale = i18n::current();
        FieldView {
            name: self.name,
            label: i18n::translate(locale, &self.label).into_owned(),
            id_for_label: if checks { String::new() } else { self.auto_id() },
            html: self.render(),
            help_text: i18n::t(locale, self.help).to_string(),
            errors: self.errors.iter().map(|e| i18n::translate(locale, e).into_owned()).collect(),
            check: matches!(self.widget, Widget::Checkbox),
            checks,
        }
    }

    /// CharField.clean: strip, обязательность, длина, ноль-байт. Возвращает очищенное значение.
    pub fn clean_text(&mut self, max_length: Option<usize>, strip: bool) -> Option<String> {
        let raw = self.text().to_string();
        let value = if strip { py::strip(&raw).to_string() } else { raw };
        if value.is_empty() {
            if self.required {
                self.error(REQUIRED);
                return None;
            }
            return Some(value);
        }
        // Валидаторы CharField работают все, ошибки копятся: сначала длина, потом ноль-байт.
        // Строку с ноль-байтом Postgres не примет, поэтому до базы она не доходит.
        let mut valid = true;
        if let Some(limit) = max_length {
            let count = value.chars().count();
            if count > limit {
                self.error(format!("Убедитесь, что это значение содержит не более {limit} символов (сейчас {count})."));
                valid = false;
            }
        }
        if value.contains('\0') {
            self.error(NULL_CHARACTER);
            valid = false;
        }
        valid.then_some(value)
    }

    /// ChoiceField.clean: значение должно быть одним из вариантов.
    pub fn clean_choice(&mut self) -> Option<String> {
        let value = self.text().to_string();
        if value.is_empty() {
            if self.required {
                self.error(REQUIRED);
                return None;
            }
            return Some(value);
        }
        let known = match &self.widget {
            Widget::Select(choices) => choices.iter().any(|(v, _)| *v == value),
            _ => false,
        };
        if !known {
            self.error(format!("Выберите корректный вариант. {value} нет среди допустимых значений."));
            return None;
        }
        Some(value)
    }

    /// DecimalField(max_digits=14, decimal_places).clean.
    pub fn clean_decimal(&mut self, places: u32) -> Option<Decimal> {
        if self.text().is_empty() {
            if self.required {
                self.error(REQUIRED);
            }
            return None;
        }
        // Decimal(str(value)): пробелы по краям допустимы, а запятая и пробелы внутри — нет
        // (их понимает только разбор num), строка из одних пробелов — не число.
        let raw = py::strip(self.text()).to_string();
        let parsed = if raw.is_empty() || raw.contains([',', ' ', '\u{a0}']) { Parsed::Invalid } else { num::parse_text(&raw) };
        let value = match parsed {
            Parsed::Number(value) => value,
            Parsed::Invalid => {
                self.error(INVALID_NUMBER);
                return None;
            }
            Parsed::TooBig { .. } | Parsed::Inexact(_) => {
                self.error("Убедитесь, что вы ввели не более 14 цифр.");
                return None;
            }
        };
        let (digits, decimals) = decimal_shape(&raw);
        if digits > 14 {
            self.error("Убедитесь, что вы ввели не более 14 цифр.");
            return None;
        }
        if decimals > places as usize {
            self.error(format!("Убедитесь, что вы ввели не более {places} цифр после запятой."));
            return None;
        }
        if digits - decimals > 14 - places as usize {
            self.error(format!("Убедитесь, что вы ввели не более {digits} цифр перед запятой.", digits = 14 - places));
            return None;
        }
        Some(value)
    }

    pub fn flag(&self) -> bool {
        matches!(self.data, Data::Flag(true))
    }

    pub fn list(&self) -> Vec<String> {
        match &self.data {
            Data::List(values) => values.clone(),
            _ => Vec::new(),
        }
    }
}

/// Цифры и знаки после запятой, как их считает DecimalValidator по Decimal.as_tuple():
/// нули в конце записи считаются (1.500 — три знака), ведущие — нет, «0.000» — три знака.
/// Строка уже проверена разбором num, здесь только подсчёт.
fn decimal_shape(text: &str) -> (usize, usize) {
    let text = text.trim_start_matches(['+', '-']);
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], &text[at + 1..]),
        None => (text, "0"),
    };
    let exponent: i64 = exponent.replace('_', "").parse().unwrap_or(i64::MAX / 4);
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let (int, frac) = (int.replace('_', ""), frac.replace('_', ""));
    let coefficient = format!("{int}{frac}");
    let significant = coefficient.trim_start_matches('0');
    let zero = significant.is_empty();
    let length = significant.len().max(1) as i64;
    let exponent = exponent.saturating_sub(frac.len() as i64);
    let (digits, decimals) = if exponent >= 0 {
        (if zero { length } else { length.saturating_add(exponent) }, 0)
    } else if -exponent > length {
        (-exponent, -exponent)
    } else {
        (length, -exponent)
    };
    (usize::try_from(digits).unwrap_or(usize::MAX), usize::try_from(decimals).unwrap_or(usize::MAX))
}

/// Форма для шаблона: поля по порядку и по имени, ошибки формы.
pub struct Form {
    pub fields: Vec<Field>,
    pub non_field_errors: Vec<String>,
    pub bound: bool,
}

impl Form {
    pub fn new(fields: Vec<Field>) -> Form {
        Form { fields, non_field_errors: Vec::new(), bound: false }
    }

    /// Заполнить поля данными формы (Form(request.POST)).
    pub fn bind(&mut self, post: &Params) {
        self.bound = true;
        for field in &mut self.fields {
            field.bind(post);
        }
    }

    pub fn field(&mut self, name: &str) -> &mut Field {
        let index = self.fields.iter().position(|f| f.name == name).unwrap_or(0);
        &mut self.fields[index]
    }

    pub fn get(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn has_errors(&self) -> bool {
        !self.non_field_errors.is_empty() || self.fields.iter().any(|f| !f.errors.is_empty())
    }

    /// Ошибка поля, если поле без ошибок (ошибки уровня модели в Django не дублируются).
    pub fn field_ok(&self, name: &str) -> bool {
        self.get(name).is_some_and(|f| f.errors.is_empty())
    }

    /// {{ form }}: поля списком (fields), по имени и ошибки формы.
    pub fn value(&self) -> Value {
        let mut map: BTreeMap<String, Value> = BTreeMap::new();
        let views: Vec<FieldView> = self.fields.iter().map(Field::view).collect();
        for view in &views {
            map.insert(view.name.to_string(), Value::from(Serde(view)));
        }
        map.insert("fields".into(), Value::from(Serde(&views)));
        let locale = i18n::current();
        let errors: Vec<String> = self.non_field_errors.iter().map(|e| i18n::translate(locale, e).into_owned()).collect();
        map.insert("non_field_errors".into(), Value::from(Serde(&errors)));
        map.insert("errors".into(), Value::from(self.has_errors()));
        Value::from(map)
    }
}

/// PasswordMixin: поле пароля для новых входов.
pub fn password_field(prefix: Option<&str>) -> Field {
    Field::new("password", "Пароль", Widget::Password).help(PASSWORD_HELP).attr("autocomplete", "new-password").prefixed(prefix)
}

/// clean_password: validate_password() без пользователя.
pub fn clean_password(form: &mut Form) -> Option<String> {
    let field = form.field("password");
    let value = field.clean_text(None, false)?;
    let problems = crate::auth::validators::validate(&value, None);
    if problems.is_empty() {
        Some(value)
    } else {
        for problem in problems {
            field.error(problem);
        }
        None
    }
}

/// Те же правила, что у поля username в шаблонном users.User: от 5 символов, ASCII.
pub fn username_ok(value: &str) -> bool {
    let count = value.chars().count();
    (5..=60).contains(&count) && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'@' | b'-'))
}

pub const USERNAME_RULES: &str = "Логин: от 5 символов, латинские буквы, цифры, точка, дефис.";
pub const USERNAME_TAKEN: &str = "Такой логин уже занят.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widgets_render_like_django() {
        let field = Field::new("username", "Логин", Widget::Input("text")).attr("autocomplete", "username").max_length(60);
        assert_eq!(
            field.render(),
            r#"<input type="text" name="username" autocomplete="username" maxlength="60" required id="id_username">"#
        );
        let mut field = password_field(Some("new"));
        field.error("x");
        assert_eq!(
            field.render(),
            r#"<input type="password" name="new-password" autocomplete="new-password" required aria-invalid="true" aria-describedby="id_new-password_helptext id_new-password_error" id="id_new-password">"#
        );
        let units = vec![("pcs".to_string(), "шт".to_string()), ("kg".to_string(), "кг".to_string())];
        let field = Field::new("unit", "Единица", Widget::Select(units)).initial(Data::Text(Some("pcs".into())));
        assert_eq!(
            field.render(),
            "<select name=\"unit\" id=\"id_unit\">\n  <option value=\"pcs\" selected>шт</option>\n\n  <option value=\"kg\">кг</option>\n\n</select>"
        );
        let field = Field::new("is_active", "Работает", Widget::Checkbox).optional().initial(Data::Flag(true));
        assert_eq!(field.render(), r#"<input type="checkbox" name="is_active" id="id_is_active" checked>"#);
        let mut field = Field::new(
            "links",
            "Склады",
            Widget::Checkboxes(vec![("1".into(), "Склад 1".into()), ("2".into(), "Склад 2".into())]),
        )
        .optional()
        .initial(Data::List(vec!["1".into()]));
        field.error("x");
        assert_eq!(
            field.render(),
            "<div id=\"id_links\"><div>\n    <label for=\"id_links_0\"><input type=\"checkbox\" name=\"links\" value=\"1\" aria-invalid=\"true\" id=\"id_links_0\" checked>\n Склад 1</label>\n\n</div><div>\n    <label for=\"id_links_1\"><input type=\"checkbox\" name=\"links\" value=\"2\" aria-invalid=\"true\" id=\"id_links_1\">\n Склад 2</label>\n\n</div>\n</div>"
        );
        let field = Field::new("barcode_list", "Штрихкоды", Widget::Textarea)
            .optional()
            .attr("cols", "40")
            .attr("rows", "2")
            .help("h")
            .initial(Data::Text(Some("1\n2".into())));
        assert_eq!(
            field.render(),
            "<textarea name=\"barcode_list\" cols=\"40\" rows=\"2\" aria-describedby=\"id_barcode_list_helptext\" id=\"id_barcode_list\">\n1\n2</textarea>"
        );
        let field = Field::new("company", "К", Widget::Input("text"))
            .max_length(200)
            .initial(Data::Text(Some("<b>A&B</b> \"q\" 'x'".into())));
        assert!(field.render().contains(r#"value="&lt;b&gt;A&amp;B&lt;/b&gt; &quot;q&quot; &#x27;x&#x27;""#));
    }

    #[test]
    fn decimals_like_django_decimal_field() {
        let check = |raw: &str, places: u32| -> Result<String, String> {
            let mut field = Field::new("x", "x", Widget::Input("number")).initial(Data::Text(Some(raw.into())));
            match field.clean_decimal(places) {
                Some(value) => Ok(value.to_string()),
                None => Err(field.errors.join(" ")),
            }
        };
        assert_eq!(check("1234567890123", 2), Err("Убедитесь, что вы ввели не более 12 цифр перед запятой.".into()));
        assert_eq!(check("123456789012", 3), Err("Убедитесь, что вы ввели не более 11 цифр перед запятой.".into()));
        assert_eq!(check("1.500", 2), Err("Убедитесь, что вы ввели не более 2 цифр после запятой.".into()));
        assert_eq!(check("0.000", 2), Err("Убедитесь, что вы ввели не более 2 цифр после запятой.".into()));
        assert_eq!(check("1e40", 3), Err("Убедитесь, что вы ввели не более 14 цифр.".into()));
        assert_eq!(check("1234567890123.45", 2), Err("Убедитесь, что вы ввели не более 14 цифр.".into()));
        assert_eq!(check("1.234", 2), Err("Убедитесь, что вы ввели не более 2 цифр после запятой.".into()));
        assert_eq!(check("1,5", 2), Err(INVALID_NUMBER.into()));
        assert_eq!(check("1 000", 2), Err(INVALID_NUMBER.into()));
        assert_eq!(check("NaN", 2), Err(INVALID_NUMBER.into()));
        assert_eq!(check("sNaN", 2), Err(INVALID_NUMBER.into()));
        assert_eq!(check("Infinity", 2), Err(INVALID_NUMBER.into()));
        assert_eq!(check("abc", 2), Err(INVALID_NUMBER.into()));
        assert_eq!(check("", 2), Err(REQUIRED.into()));
        assert_eq!(check("   ", 2), Err(INVALID_NUMBER.into()));
        assert_eq!(check("1_000", 2).as_deref(), Ok("1000"));
        assert_eq!(check("+5", 2).as_deref(), Ok("5"));
        assert_eq!(check(".5", 2).as_deref(), Ok("0.5"));
        assert_eq!(check("5.", 2).as_deref(), Ok("5"));
        assert_eq!(check("1e3", 2).as_deref(), Ok("1000"));
        assert_eq!(check(" 5 ", 2).as_deref(), Ok("5"));
        assert_eq!(check("12345678901.5", 3).as_deref(), Ok("12345678901.5"));
        assert_eq!(check("0E-3", 2), Err("Убедитесь, что вы ввели не более 2 цифр после запятой.".into()));
        assert_eq!(check("0e5", 2).as_deref(), Ok("0"));
        assert_eq!(check("00.50", 2).as_deref(), Ok("0.50"));
        assert_eq!(check("1.00e1", 2).as_deref(), Ok("10.0"));
        assert_eq!(check("-0", 2).as_deref(), Ok("0"));
        assert!(check("-1", 2).is_ok(), "минимум проверяет модель после формы");
    }

    #[test]
    fn null_character_is_a_field_error() {
        let clean = |raw: &str, limit: Option<usize>| -> Result<String, Vec<String>> {
            let mut field = Field::new("x", "x", Widget::Input("text")).initial(Data::Text(Some(raw.into())));
            let value = field.clean_text(limit, true);
            value.ok_or(field.errors)
        };
        assert_eq!(clean("A\0B", Some(200)), Err(vec![NULL_CHARACTER.to_string()]));
        // strip() ноль-байт не убирает: это не пробел.
        assert_eq!(clean(" \0 ", None), Err(vec![NULL_CHARACTER.to_string()]));
        // Обе ошибки сразу, как у валидаторов CharField: длина, затем ноль-байт.
        assert_eq!(
            clean(&format!("{}\0", "A".repeat(201)), Some(200)),
            Err(vec![
                "Убедитесь, что это значение содержит не более 200 символов (сейчас 202).".to_string(),
                NULL_CHARACTER.into()
            ])
        );
        assert_eq!(clean("", Some(200)), Err(vec![REQUIRED.to_string()]));
        assert_eq!(clean(" ok ", Some(2)), Ok("ok".to_string()));
    }

    #[test]
    fn usernames() {
        assert!(username_ok("ali_k"));
        assert!(username_ok("a.b+c@d-e"));
        assert!(!username_ok("abc"));
        assert!(!username_ok("кирилл"));
        assert!(!username_ok(&"x".repeat(61)));
        assert!(!username_ok("with space"));
    }
}

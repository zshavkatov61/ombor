//! Описание моделей для админки: таблицы, поля, подписи и настройки ModelAdmin из Django.
//!
//! Все имена таблиц и столбцов, из которых админка собирает SQL, берутся только отсюда.
//! Подписи полей и моделей те же, что у Django (verbose_name), чтобы история изменений
//! и сообщения совпадали со старой админкой. Где у модели Django не было verbose_name,
//! дано русское название: такие модели в старой админке не регистрировались.

/// Что делает внешний ключ при удалении объекта, на который он ссылается (on_delete).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnDelete {
    Cascade,
    Protect,
    SetNull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Char,
    Text,
    Email,
    /// integer; small = smallint.
    Int {
        small: bool,
    },
    BigInt,
    Decimal {
        digits: u32,
        places: u32,
    },
    Bool,
    Date,
    DateTime,
    Uuid,
    Inet,
    Fk {
        to: &'static str,
        on_delete: OnDelete,
    },
    /// ManyToMany через таблицу связи: own ссылается на эту модель, other на to.
    M2m {
        to: &'static str,
        table: &'static str,
        own: &'static str,
        other: &'static str,
    },
    /// Хэш пароля пользователя: показывается сводкой, меняется на отдельной странице.
    Password,
    File {
        upload_to: &'static str,
    },
    Image {
        upload_to: &'static str,
    },
}

/// Значение по умолчанию для вставки, если поля нет в форме (default в Django).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Initial {
    /// NULL для null-полей, пустая строка для строковых.
    Empty,
    Bool(bool),
    Str(&'static str),
    /// timezone.now / auto_now_add.
    Now,
    NewUuid,
}

/// Проверки значений (validators в Django).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    MinLength(usize),
    /// ASCIIUsernameValidator.
    AsciiUsername,
    /// RegexValidator(r"^\d+\.\d+\.\d+$", "Версия пишется так: 1.2.3").
    Version,
    /// RegexValidator(r"^\d{17}$", "ИКПУ состоит из 17 цифр.").
    Mxik,
    /// MinValueValidator(0).
    MinZero,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    pub column: &'static str,
    /// verbose_name как в Django (после перевода): «название», «Активен».
    pub verbose: &'static str,
    /// Подпись, которую Django пишет в change_message (без перевода). Пусто: capfirst(verbose).
    pub log: &'static str,
    pub kind: Kind,
    pub null: bool,
    pub blank: bool,
    pub editable: bool,
    /// auto_now: время обновляется при каждом сохранении.
    pub auto_now: bool,
    pub max_length: usize,
    pub choices: &'static [(&'static str, &'static str)],
    pub help: &'static str,
    pub initial: Initial,
    pub unique: bool,
    /// error_messages["unique"]; пусто: стандартный текст Django.
    pub unique_message: &'static str,
    pub checks: &'static [Check],
    /// Значения choices хранятся числом (vat_percent, action_flag).
    pub int_choices: bool,
}

const fn base(name: &'static str, column: &'static str, verbose: &'static str, kind: Kind) -> Field {
    Field {
        name,
        column,
        verbose,
        log: "",
        kind,
        null: false,
        blank: false,
        editable: true,
        auto_now: false,
        max_length: 0,
        choices: &[],
        help: "",
        initial: Initial::Empty,
        unique: false,
        unique_message: "",
        checks: &[],
        int_choices: false,
    }
}

const fn char(name: &'static str, verbose: &'static str, max: usize) -> Field {
    Field { max_length: max, ..base(name, name, verbose, Kind::Char) }
}

const fn text(name: &'static str, verbose: &'static str) -> Field {
    base(name, name, verbose, Kind::Text)
}

const fn boolean(name: &'static str, verbose: &'static str, default: bool) -> Field {
    Field { initial: Initial::Bool(default), blank: true, ..base(name, name, verbose, Kind::Bool) }
}

const fn int(name: &'static str, verbose: &'static str) -> Field {
    base(name, name, verbose, Kind::Int { small: false })
}

const fn decimal(name: &'static str, verbose: &'static str, digits: u32, places: u32) -> Field {
    base(name, name, verbose, Kind::Decimal { digits, places })
}

const fn datetime(name: &'static str, verbose: &'static str) -> Field {
    base(name, name, verbose, Kind::DateTime)
}

const fn fk(name: &'static str, column: &'static str, verbose: &'static str, to: &'static str, on_delete: OnDelete) -> Field {
    base(name, column, verbose, Kind::Fk { to, on_delete })
}

const fn m2m(
    name: &'static str,
    verbose: &'static str,
    to: &'static str,
    table: &'static str,
    own: &'static str,
    other: &'static str,
) -> Field {
    Field { blank: true, ..base(name, "", verbose, Kind::M2m { to, table, own, other }) }
}

impl Field {
    const fn blank(self) -> Field {
        Field { blank: true, ..self }
    }

    /// null=True, blank=True.
    const fn optional(self) -> Field {
        Field { null: true, blank: true, ..self }
    }

    /// null=True без blank (поле обязательно в форме, но в базе может быть пустым).
    const fn nullable(self) -> Field {
        Field { null: true, ..self }
    }

    const fn fixed(self) -> Field {
        Field { editable: false, ..self }
    }

    const fn created(self) -> Field {
        Field { editable: false, initial: Initial::Now, ..self }
    }

    const fn touched(self) -> Field {
        Field { editable: false, initial: Initial::Now, auto_now: true, ..self }
    }

    const fn log(self, log: &'static str) -> Field {
        Field { log, ..self }
    }

    const fn help(self, help: &'static str) -> Field {
        Field { help, ..self }
    }

    const fn choices(self, choices: &'static [(&'static str, &'static str)]) -> Field {
        Field { choices, ..self }
    }

    const fn int_choices(self, choices: &'static [(&'static str, &'static str)]) -> Field {
        Field { choices, int_choices: true, ..self }
    }

    const fn default(self, value: &'static str) -> Field {
        Field { initial: Initial::Str(value), ..self }
    }

    const fn initial(self, initial: Initial) -> Field {
        Field { initial, ..self }
    }

    const fn unique(self, message: &'static str) -> Field {
        Field { unique: true, unique_message: message, ..self }
    }

    const fn checks(self, checks: &'static [Check]) -> Field {
        Field { checks, ..self }
    }

    const fn max(self, max_length: usize) -> Field {
        Field { max_length, ..self }
    }

    /// Подпись поля в форме и заголовке колонки: capfirst(verbose_name).
    pub fn label(&self) -> String {
        capfirst(self.verbose)
    }

    /// Подпись для change_message, как её сохраняет Django.
    pub fn log_label(&self) -> String {
        if self.log.is_empty() { self.label() } else { self.log.to_string() }
    }

    pub fn is_fk(&self) -> bool {
        matches!(self.kind, Kind::Fk { .. })
    }

    pub fn is_m2m(&self) -> bool {
        matches!(self.kind, Kind::M2m { .. })
    }

    pub fn is_file(&self) -> bool {
        matches!(self.kind, Kind::File { .. } | Kind::Image { .. })
    }

    /// Цель внешнего ключа или связи многие-ко-многим.
    pub fn target(&self) -> Option<&'static Model> {
        match self.kind {
            Kind::Fk { to, .. } | Kind::M2m { to, .. } => model(to),
            _ => None,
        }
    }

    /// Тип Postgres для параметра запроса.
    pub fn sql_type(&self) -> &'static str {
        match self.kind {
            Kind::Char | Kind::Text | Kind::Email | Kind::Password | Kind::File { .. } | Kind::Image { .. } => "text",
            Kind::Int { small: true } => "smallint",
            Kind::Int { small: false } => "integer",
            Kind::BigInt => "bigint",
            Kind::Decimal { .. } => "numeric",
            Kind::Bool => "boolean",
            Kind::Date => "date",
            Kind::DateTime => "timestamptz",
            Kind::Uuid => "uuid",
            Kind::Inet => "inet",
            Kind::Fk { to, .. } => model(to).map(|m| m.pk.sql_type()).unwrap_or("bigint"),
            Kind::M2m { .. } => "bigint",
        }
    }

    /// Пустые строки допустимы в базе (строковые поля Django без null).
    pub fn is_stringy(&self) -> bool {
        matches!(self.kind, Kind::Char | Kind::Text | Kind::Email | Kind::Password | Kind::File { .. } | Kind::Image { .. })
    }

    pub fn choice_label(&self, value: &str) -> Option<&'static str> {
        self.choices.iter().find(|(code, _)| *code == value).map(|(_, label)| *label)
    }
}

/// capfirst из Django: первая буква заглавная, остальное как есть.
pub fn capfirst(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pk {
    BigInt,
    Int,
    /// django_session: ключ сессии.
    Text,
}

impl Pk {
    pub fn sql_type(self) -> &'static str {
        match self {
            Pk::BigInt => "bigint",
            Pk::Int => "integer",
            Pk::Text => "text",
        }
    }

    pub fn column(self) -> &'static str {
        match self {
            Pk::Text => "session_key",
            _ => "id",
        }
    }
}

/// Как получить str(obj): готовое выражение SQL или особый случай.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repr {
    /// Выражение SQL, {t} заменяется псевдонимом таблицы.
    Sql(&'static str),
    /// LogEntry.__str__: собирается в Rust из флага, представления и сообщения.
    LogEntry,
    /// ContentType.__str__: «Приложение | модель».
    ContentType,
    /// Permission.__str__: «Приложение | модель | название».
    Permission,
    /// Строка таблицы связи: «str(первый) → str(второй)» по двум её внешним ключам. В Django
    /// здесь было «Location_warehouses object (6)».
    Pair(&'static str, &'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Fieldset {
    /// Заголовок; пусто, если без заголовка (None в Django).
    pub title: &'static str,
    /// Строки формы: несколько полей в одной строке, как ("picture", "picture_preview").
    pub rows: &'static [&'static [&'static str]],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// Фильтр по полю: вид зависит от типа (да/нет, варианты, связь, даты).
    Field(&'static str),
    /// LogEntryUserFilter из users/admin.py.
    LogEntryUser,
}

/// Условие частичного ограничения уникальности (UniqueConstraint.condition).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    NotEmpty(&'static str),
    IsTrue(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Unique {
    pub name: &'static str,
    pub fields: &'static [&'static str],
    pub condition: Option<Condition>,
    /// violation_error_message; пусто: текст Django по умолчанию.
    pub message: &'static str,
}

/// Связанные строки на странице объекта (inline в Django).
#[derive(Clone, Copy, Debug)]
pub struct Inline {
    pub model: &'static str,
    /// Внешний ключ строки на родителя.
    pub fk: &'static str,
    pub fields: &'static [&'static str],
    /// Только просмотр: учётные документы меняются только через сервисы.
    pub readonly: bool,
    /// Пустых строк для новых записей (extra).
    pub extra: usize,
}

/// Особое поведение при сохранении и удалении (сигналы и переопределения Django).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hooks {
    None,
    /// post_save/post_delete Product и Barcode: событие catalog компании.
    Catalog,
    /// post_save Device с is_active=False: denied программе.
    Device,
    /// post_save KassaRelease с is_published=True: update всем кассам.
    Release,
    /// Удаление завершает сессию браузера (end_web).
    WebSession,
    /// post_delete DeviceToken: denied сессии кассы.
    DeviceToken,
    /// Сохранение склада или магазина: связи и названия видят программы этого места и
    /// подключённых магазинов сразу, а не при следующем полном обмене (до 5 минут).
    Place,
}

#[derive(Clone, Copy, Debug)]
pub struct Admin {
    pub icon: &'static str,
    pub list_display: &'static [&'static str],
    pub list_display_links: &'static [&'static str],
    pub list_filter: &'static [Filter],
    pub search_fields: &'static [&'static str],
    pub raw_id_fields: &'static [&'static str],
    pub filter_horizontal: &'static [&'static str],
    /// Связи многие-ко-многим двумя списками (как filter_horizontal), но только подходящие строки,
    /// сгруппированные по столбцу: форма показывает те, что подходят к значению другого поля.
    pub grouped: &'static [Grouped],
    pub readonly_fields: &'static [&'static str],
    /// Пусто: все редактируемые поля одним блоком.
    pub fieldsets: &'static [Fieldset],
    pub add_fieldsets: &'static [Fieldset],
    /// ModelAdmin.fields, если задан (порядок полей без блоков).
    pub fields: &'static [&'static str],
    pub ordering: &'static [&'static str],
    /// false: has_*_permission всегда False, как переопределено в Django.
    pub can_add: bool,
    pub can_change: bool,
    pub can_delete: bool,
    pub inlines: &'static [Inline],
    /// Кнопки сохранения и над формой (save_on_top).
    pub save_on_top: bool,
    /// Действия списка, кроме удаления: ставят флаг выбранным строкам.
    pub actions: &'static [Action],
}

/// Действие списка «поставить флаг»: например, одобрить выбранные компании.
#[derive(Clone, Copy, Debug)]
pub struct Action {
    pub name: &'static str,
    pub label: &'static str,
    /// Логическое поле модели и значение, которое ему ставится.
    pub field: &'static str,
    pub value: bool,
    /// Сообщение после выполнения, {n} — сколько строк изменилось.
    pub done: &'static str,
}

const ADMIN: Admin = Admin {
    icon: "list",
    list_display: &["__str__"],
    list_display_links: &[],
    list_filter: &[],
    search_fields: &[],
    raw_id_fields: &[],
    filter_horizontal: &[],
    grouped: &[],
    readonly_fields: &[],
    fieldsets: &[],
    add_fieldsets: &[],
    fields: &[],
    ordering: &[],
    can_add: true,
    can_change: true,
    can_delete: true,
    inlines: &[],
    save_on_top: false,
    actions: &[],
};

/// Поле многие-ко-многим двумя списками: filter — условие на строки цели (алиас t), group — столбец
/// цели, по которому форма прячет неподходящие варианты (data-group).
#[derive(Clone, Copy, Debug)]
pub struct Grouped {
    pub field: &'static str,
    /// Как называть варианты в заголовках списков: «Доступные склады», «Выбранные склады».
    pub title: &'static str,
    /// SQL (алиас t) того, что дописывается к названию варианта в скобках: например, компания,
    /// чтобы одинаковые названия складов разных компаний различались. Пусто — ничего.
    pub suffix: &'static str,
    pub filter: &'static str,
    pub group: &'static str,
}

/// Учётные таблицы меняются только сервисами: в админке их можно лишь смотреть.
const VIEW_ONLY: Admin = Admin { can_add: false, can_change: false, can_delete: false, ..ADMIN };

pub struct Model {
    pub app: &'static str,
    pub name: &'static str,
    pub table: &'static str,
    pub verbose: &'static str,
    pub plural: &'static str,
    pub pk: Pk,
    pub fields: &'static [Field],
    pub repr: Repr,
    /// Meta.ordering.
    pub ordering: &'static [&'static str],
    /// None: модель не видна в админке (таблицы связей, сессии, права).
    pub admin: Option<Admin>,
    /// Модель не была зарегистрирована в админке Django. Каскад в неё не требует права
    /// на удаление (в Django такие объекты удалялись без проверки).
    pub extra: bool,
    pub uniques: &'static [Unique],
    pub hooks: Hooks,
}

impl Model {
    pub fn key(&self) -> String {
        format!("{}.{}", self.app, self.name)
    }

    pub fn field(&self, name: &str) -> Option<&'static Field> {
        // Поля моделей лежат в статических массивах, поэтому ссылка живёт всё время работы.
        let fields: &'static [Field] = self.fields;
        fields.iter().find(|f| f.name == name)
    }

    pub fn admin(&self) -> &Admin {
        self.admin.as_ref().unwrap_or(&ADMIN)
    }

    pub fn is_registered(&self) -> bool {
        self.admin.is_some()
    }

    pub fn app_name(&self) -> &'static str {
        app(self.app).map(|a| a.name).unwrap_or(self.app)
    }

    /// Порядок по умолчанию: ModelAdmin.ordering или Meta.ordering.
    pub fn default_ordering(&self) -> &'static [&'static str] {
        match &self.admin {
            Some(admin) if !admin.ordering.is_empty() => admin.ordering,
            _ => self.ordering,
        }
    }

    pub fn url(&self) -> String {
        format!("/admin/{}/{}/", self.app, self.name)
    }
}

pub struct App {
    pub label: &'static str,
    pub name: &'static str,
    pub icon: &'static str,
}

/// Разделы в порядке боковой панели. У приложений без verbose_name в Django (users, catalog,
/// stock, sales) русские названия вместо «Users», «Catalog»...
pub static APPS: &[App] = &[
    App { label: "companies", name: "Компании, склады и магазины", icon: "building" },
    App { label: "users", name: "Пользователи", icon: "user" },
    App { label: "catalog", name: "Каталог", icon: "package" },
    App { label: "stock", name: "Остатки и документы", icon: "boxes" },
    App { label: "sales", name: "Продажи", icon: "receipt" },
    App { label: "releases", name: "Обновления кассы", icon: "download" },
    App { label: "auth", name: "Пользователи и группы", icon: "shield" },
    App { label: "admin", name: "Администрирование", icon: "history" },
    App { label: "contenttypes", name: "Типы содержимого", icon: "list" },
    App { label: "sessions", name: "Сессии", icon: "list" },
];

pub fn app(label: &str) -> Option<&'static App> {
    APPS.iter().find(|a| a.label == label)
}

/// Модели в порядке реестра приложений Django (apps.get_models): в этом порядке Django
/// перебирает обратные связи при удалении, от него зависит вид дерева удаляемых объектов.
pub static MODELS: &[&Model] = &[
    &LOG_ENTRY,
    &PERMISSION,
    &GROUP_PERMISSIONS,
    &GROUP,
    &CONTENT_TYPE,
    &SESSION,
    &COMPANY,
    &LOCATION_WAREHOUSES,
    &LOCATION,
    &DEVICE,
    &USER_GROUPS,
    &USER_PERMISSIONS,
    &USER,
    &USER_EMAIL,
    &DEVICE_TOKEN,
    &WEB_SESSION,
    &CATEGORY,
    &PRODUCT,
    &BARCODE,
    &STOCK,
    &MOVEMENT,
    &SUPPLIER,
    &COUNTER,
    &RECEIPT,
    &RECEIPT_ITEM,
    &TRANSFER,
    &TRANSFER_ITEM,
    &ADJUSTMENT,
    &ADJUSTMENT_ITEM,
    &SHIFT,
    &SALE,
    &SALE_ITEM,
    &KASSA_RELEASE,
];

/// Порядок моделей в боковой панели и на главной.
pub static NAV: &[&str] = &[
    "companies.company",
    "companies.location",
    "companies.device",
    "users.user",
    "users.useremail",
    "users.websession",
    "users.devicetoken",
    "catalog.product",
    "catalog.category",
    "stock.stock",
    "stock.movement",
    "stock.receipt",
    "stock.transfer",
    "stock.adjustment",
    "stock.supplier",
    "stock.counter",
    "sales.shift",
    "sales.sale",
    "releases.kassarelease",
    "auth.group",
    "admin.logentry",
];

pub fn model(key: &str) -> Option<&'static Model> {
    let (app, name) = key.split_once('.')?;
    find(app, name)
}

pub fn find(app: &str, name: &str) -> Option<&'static Model> {
    MODELS.iter().copied().find(|m| m.app == app && m.name == name)
}

/// Обратные связи модели (внешние ключи других моделей на неё) в порядке Django.
pub fn reverse_relations(target: &Model) -> Vec<(&'static Model, &'static Field)> {
    let key = target.key();
    let mut out = Vec::new();
    for model in MODELS.iter().copied() {
        for field in model.fields {
            if let Kind::Fk { to, .. } = field.kind
                && to == key
            {
                out.push((model, field));
            }
        }
    }
    out
}

const USER_REPR: &str = "CASE WHEN {t}.name <> '' THEN {t}.username || ' (' || {t}.name || ')' ELSE {t}.username END";

// ---------------------------------------------------------------- django.contrib

static LOG_ENTRY: Model = Model {
    app: "admin",
    name: "logentry",
    table: "django_admin_log",
    verbose: "запись в журнале",
    plural: "записи в журнале",
    pk: Pk::Int,
    fields: &[
        datetime("action_time", "время действия").created(),
        fk("user", "user_id", "пользователь", "users.user", OnDelete::Cascade),
        fk("content_type", "content_type_id", "тип содержимого", "contenttypes.contenttype", OnDelete::SetNull).optional(),
        text("object_id", "идентификатор объекта").optional(),
        char("object_repr", "представление объекта", 200),
        base("action_flag", "action_flag", "тип действия", Kind::Int { small: true }).int_choices(&[
            ("1", "Добавление"),
            ("2", "Изменить"),
            ("3", "Удаление"),
        ]),
        text("change_message", "сообщение об изменении").blank(),
    ],
    repr: Repr::LogEntry,
    ordering: &["-action_time"],
    admin: Some(Admin {
        icon: "history",
        list_display: &["__str__", "action_flag", "content_type", "object_id", "user", "action_time"],
        list_filter: &[Filter::LogEntryUser, Filter::Field("action_flag"), Filter::Field("content_type")],
        can_add: false,
        can_change: false,
        can_delete: false,
        ..ADMIN
    }),
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static PERMISSION: Model = Model {
    app: "auth",
    name: "permission",
    table: "auth_permission",
    verbose: "право",
    plural: "права",
    pk: Pk::Int,
    fields: &[
        char("name", "имя", 255),
        fk("content_type", "content_type_id", "тип содержимого", "contenttypes.contenttype", OnDelete::Cascade),
        char("codename", "кодовое название", 100),
    ],
    repr: Repr::Permission,
    ordering: &[],
    admin: None,
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static GROUP_PERMISSIONS: Model = Model {
    app: "auth",
    name: "group_permissions",
    table: "auth_group_permissions",
    verbose: "право группы",
    plural: "права групп",
    pk: Pk::BigInt,
    fields: &[
        fk("group", "group_id", "группа", "auth.group", OnDelete::Cascade),
        fk("permission", "permission_id", "право", "auth.permission", OnDelete::Cascade),
    ],
    repr: Repr::Pair("group", "permission"),
    ordering: &[],
    admin: None,
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static GROUP: Model = Model {
    app: "auth",
    name: "group",
    table: "auth_group",
    verbose: "группа",
    plural: "группы",
    pk: Pk::Int,
    fields: &[
        char("name", "имя", 150).log("Name").unique(""),
        m2m("permissions", "права", "auth.permission", "auth_group_permissions", "group_id", "permission_id").log("Permissions"),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &[],
    admin: Some(Admin {
        icon: "shield",
        search_fields: &["name"],
        ordering: &["name"],
        filter_horizontal: &["permissions"],
        ..ADMIN
    }),
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static CONTENT_TYPE: Model = Model {
    app: "contenttypes",
    name: "contenttype",
    table: "django_content_type",
    verbose: "тип содержимого",
    plural: "типы содержимого",
    pk: Pk::Int,
    fields: &[char("app_label", "app label", 100), char("model", "имя класса модели python", 100)],
    repr: Repr::ContentType,
    ordering: &[],
    admin: None,
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static SESSION: Model = Model {
    app: "sessions",
    name: "session",
    table: "django_session",
    verbose: "сессия",
    plural: "сессии",
    pk: Pk::Text,
    fields: &[],
    repr: Repr::Sql("{t}.session_key"),
    ordering: &[],
    admin: None,
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

// ---------------------------------------------------------------- companies

static COMPANY: Model = Model {
    app: "companies",
    name: "company",
    table: "companies_company",
    verbose: "компания",
    plural: "компании",
    pk: Pk::BigInt,
    fields: &[
        char("name", "название", 200),
        char("tin", "ИНН", 14).blank(),
        char("phone", "телефон", 30).blank(),
        boolean("is_active", "активна", true),
        datetime("created_at", "создана").created(),
        boolean("is_approved", "одобрена", true).help(
            "Компания, зарегистрированная на сайте, ждёт одобрения: до него её пользователи не входят ни в кабинет, \
             ни в кассу. Заведённые здесь компании одобрены сразу.",
        ),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &[],
    admin: Some(Admin {
        icon: "building",
        list_display: &["name", "tin", "phone", "is_approved", "is_active", "created_at"],
        list_filter: &[Filter::Field("is_approved"), Filter::Field("is_active")],
        search_fields: &["name", "tin", "phone"],
        fields: &["name", "tin", "phone", "is_approved", "is_active"],
        actions: &[Action {
            name: "approve_selected",
            label: "Одобрить выбранные компании",
            field: "is_approved",
            value: true,
            done: "Одобрено компаний: {n}. Их пользователи уже могут войти.",
        }],
        ..ADMIN
    }),
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static LOCATION_WAREHOUSES: Model = Model {
    app: "companies",
    name: "location_warehouses",
    table: "companies_location_warehouses",
    verbose: "связь магазина со складом",
    plural: "связи магазинов со складами",
    pk: Pk::BigInt,
    fields: &[
        fk("from_location", "from_location_id", "магазин", "companies.location", OnDelete::Cascade),
        fk("to_location", "to_location_id", "склад", "companies.location", OnDelete::Cascade),
    ],
    repr: Repr::Pair("from_location", "to_location"),
    ordering: &[],
    admin: None,
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

pub const PLACE_KINDS: &[(&str, &str)] = &[("warehouse", "Склад"), ("store", "Магазин")];

static LOCATION: Model = Model {
    app: "companies",
    name: "location",
    table: "companies_location",
    verbose: "склад или магазин",
    plural: "склады и магазины",
    pk: Pk::BigInt,
    fields: &[
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade),
        char("kind", "вид", 10).choices(PLACE_KINDS),
        char("name", "название", 200),
        char("address", "адрес", 300).blank(),
        char("phone", "телефон", 30).blank(),
        boolean("is_active", "работает", true),
        m2m(
            "warehouses",
            "подключённые склады",
            "companies.location",
            "companies_location_warehouses",
            "from_location_id",
            "to_location_id",
        )
        .help("Склады своей компании, с которых магазин заказывает товар. Можно выбрать несколько."),
        datetime("created_at", "создано").created(),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &["name"],
    admin: Some(Admin {
        icon: "map-pin",
        list_display: &["name", "kind", "company", "is_active"],
        list_filter: &[Filter::Field("kind"), Filter::Field("is_active")],
        search_fields: &["name", "company__name"],
        raw_id_fields: &["company"],
        // Склады своей компании двумя списками, как связи в Django: номера через запятую путали.
        grouped: &[Grouped {
            field: "warehouses",
            title: "склады",
            suffix: "(SELECT x_c.name FROM companies_company x_c WHERE x_c.id = t.company_id)",
            filter: "t.kind = 'warehouse'",
            group: "company_id",
        }],
        ..ADMIN
    }),
    extra: false,
    uniques: &[Unique {
        name: "location_unique_name",
        fields: &["company", "kind", "name"],
        condition: None,
        message: "Такое название уже есть.",
    }],
    hooks: Hooks::Place,
};

static DEVICE: Model = Model {
    app: "companies",
    name: "device",
    table: "companies_device",
    verbose: "касса или компьютер склада",
    plural: "кассы и компьютеры складов",
    pk: Pk::BigInt,
    fields: &[
        // «Номер компьютера», как в ответах API кассе (device_uuid).
        base("uuid", "uuid", "номер компьютера", Kind::Uuid).unique("Этот компьютер уже зарегистрирован."),
        fk("location", "location_id", "место", "companies.location", OnDelete::Cascade),
        char("name", "название", 100),
        boolean("is_active", "подключена", true),
        char("app_version", "версия программы", 20).blank(),
        datetime("last_seen", "была на связи").optional(),
        datetime("created_at", "добавлена").created(),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &["name"],
    admin: Some(Admin {
        icon: "monitor",
        // Номер компьютера кассы показывают на входе и в профиле: по нему компьютер находят здесь.
        list_display: &["name", "uuid", "location", "is_active", "app_version", "last_seen"],
        search_fields: &["name", "location__name", "location__company__name", "uuid"],
        raw_id_fields: &["location"],
        ..ADMIN
    }),
    extra: false,
    uniques: &[],
    hooks: Hooks::Device,
};

// ---------------------------------------------------------------- users

static USER_GROUPS: Model = Model {
    app: "users",
    name: "user_groups",
    table: "users_user_groups",
    verbose: "связь пользователя с группой",
    plural: "связи пользователей с группами",
    pk: Pk::BigInt,
    fields: &[
        fk("user", "user_id", "пользователь", "users.user", OnDelete::Cascade),
        fk("group", "group_id", "группа", "auth.group", OnDelete::Cascade),
    ],
    repr: Repr::Pair("user", "group"),
    ordering: &[],
    admin: None,
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static USER_PERMISSIONS: Model = Model {
    app: "users",
    name: "user_user_permissions",
    table: "users_user_user_permissions",
    verbose: "право пользователя",
    plural: "права пользователей",
    pk: Pk::BigInt,
    fields: &[
        fk("user", "user_id", "пользователь", "users.user", OnDelete::Cascade),
        fk("permission", "permission_id", "право", "auth.permission", OnDelete::Cascade),
    ],
    repr: Repr::Pair("user", "permission"),
    ordering: &[],
    admin: None,
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

pub const ROLES: &[(&str, &str)] = &[("company", "Компания"), ("warehouse", "Склад"), ("store", "Магазин")];

pub const USERNAME_HELP: &str = "Обязательно. Не более 150 символов. Только буквы, цифры и @/./+/-/_.";

pub const MANAGER_HELP: &str = "Может добавлять и списывать товар в программе своего склада или магазина. \
                                Без этой отметки программа просит логин и пароль менеджера.";

static USER: Model = Model {
    app: "users",
    name: "user",
    table: "users_user",
    verbose: "Пользователь",
    plural: "Пользователи",
    pk: Pk::BigInt,
    fields: &[
        base("password", "password", "пароль", Kind::Password).log("Password").max(128),
        datetime("last_login", "последний вход").optional().log("Last login"),
        boolean("is_superuser", "статус суперпользователя", false)
            .log("Superuser status")
            .help("Указывает, что пользователь имеет все права без явного их назначения."),
        base("uid", "uid", "Уникальный идентификатор", Kind::Uuid).fixed().initial(Initial::NewUuid),
        char("username", "Имя пользователя", 150)
            .log("Username")
            .help(USERNAME_HELP)
            .unique("Пользователь с таким именем уже существует.")
            .checks(&[Check::AsciiUsername, Check::MinLength(5)]),
        char("name", "Имя", 150).blank().log("Name"),
        base("date_of_birth", "date_of_birth", "Дата рождения", Kind::Date).optional().log("Date of birth"),
        char("gender", "Пол", 6).blank().log("Gender").choices(&[("M", "Мужской"), ("F", "Женский")]),
        base("picture", "picture", "Фото", Kind::Image { upload_to: "users/%Y/%m/%d/" }).optional().log("Photo").max(500),
        boolean("is_staff", "Статус персонала", false)
            .log("Staff status")
            .help("Определяет, может ли пользователь входить в админ-панель."),
        boolean("is_active", "Активен", true)
            .log("Active")
            .help("Определяет, считать ли пользователя активным. Снимите отметку вместо удаления учётной записи."),
        datetime("date_joined", "дата регистрации").log("Date joined").initial(Initial::Now),
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade).optional(),
        char("role", "роль", 10)
            .choices(ROLES)
            .default("company")
            .help("Компания: вход для всей компании, склад или магазин не выбирается. Склад или Магазин: вход одного места, выберите его в поле ниже."),
        fk("location", "location_id", "склад или магазин", "companies.location", OnDelete::Cascade).optional(),
        boolean("is_manager", "менеджер", false).help(MANAGER_HELP),
        m2m("groups", "группы", "auth.group", "users_user_groups", "user_id", "group_id")
            .log("Groups")
            .help("Группы, к которым принадлежит данный пользователь. Пользователь получит все права, указанные в каждой из его/её групп."),
        m2m(
            "user_permissions",
            "права пользователя",
            "auth.permission",
            "users_user_user_permissions",
            "user_id",
            "permission_id",
        )
        .log("User permissions")
        .help("Индивидуальные права данного пользователя."),
    ],
    repr: Repr::Sql(USER_REPR),
    ordering: &[],
    admin: Some(Admin {
        icon: "user",
        list_display: &[
            "username",
            "company",
            "role",
            "location",
            "is_active",
            "is_staff",
            "is_superuser",
            "last_login",
            "date_joined",
        ],
        list_filter: &[
            Filter::Field("role"),
            Filter::Field("is_manager"),
            Filter::Field("is_active"),
            Filter::Field("is_staff"),
            Filter::Field("is_superuser"),
            Filter::Field("groups"),
        ],
        raw_id_fields: &["company", "location"],
        search_fields: &["username", "name"],
        readonly_fields: &["picture_preview"],
        filter_horizontal: &["groups", "user_permissions"],
        ordering: &["username"],
        fieldsets: &[
            Fieldset { title: "", rows: &[&["username"], &["password"]] },
            Fieldset {
                title: "Персональная информация",
                rows: &[&["name"], &["date_of_birth"], &["gender"], &["picture", "picture_preview"]],
            },
            Fieldset {
                title: "Права доступа",
                rows: &[&["is_active"], &["is_staff"], &["is_superuser"], &["groups"], &["user_permissions"]],
            },
            Fieldset { title: "Ombor", rows: &[&["company"], &["role"], &["location"], &["is_manager"]] },
            Fieldset { title: "Важные даты", rows: &[&["last_login"], &["date_joined"]] },
        ],
        add_fieldsets: &[Fieldset { title: "", rows: &[&["username"], &["password1"], &["password2"]] }],
        save_on_top: true,
        ..ADMIN
    }),
    extra: false,
    uniques: &[],
    hooks: Hooks::None,
};

static USER_EMAIL: Model = Model {
    app: "users",
    name: "useremail",
    table: "users_useremail",
    verbose: "Email пользователя",
    plural: "Email пользователей",
    pk: Pk::BigInt,
    fields: &[
        base("uid", "uid", "Уникальный идентификатор", Kind::Uuid).fixed().initial(Initial::NewUuid),
        datetime("created_at", "Дата и время создания").created(),
        datetime("updated_at", "Дата и время последнего изменения").touched(),
        base("email", "email", "адрес электронной почты", Kind::Email).max(254).log("Email address"),
        fk("user", "user_id", "пользователь", "users.user", OnDelete::Cascade).log("User"),
        boolean("is_verified", "подтверждён", false).log("Verified").help("Указывает, подтверждён ли адрес электронной почты."),
    ],
    // У Django «(verified)» и «(unverified)»; в старых записях журнала они так и остались.
    repr: Repr::Sql("{t}.email || ' (' || CASE WHEN {t}.is_verified THEN 'подтверждён' ELSE 'не подтверждён' END || ')'"),
    ordering: &["-created_at", "-id"],
    admin: Some(Admin {
        icon: "mail",
        list_display: &["email", "user", "is_verified", "created_at"],
        list_filter: &[Filter::Field("is_verified")],
        search_fields: &["email", "user__username"],
        raw_id_fields: &["user"],
        ..ADMIN
    }),
    extra: true,
    uniques: &[Unique {
        name: "unique_verified_email",
        fields: &["email"],
        condition: Some(Condition::IsTrue("is_verified")),
        // Подтверждённый адрес один на всех (им входят), даже у того же пользователя.
        message: "Такой адрес уже подтверждён.",
    }],
    hooks: Hooks::None,
};

static DEVICE_TOKEN: Model = Model {
    app: "users",
    name: "devicetoken",
    table: "users_devicetoken",
    verbose: "сессия кассы",
    plural: "сессии касс",
    pk: Pk::BigInt,
    fields: &[
        char("token_hash", "хэш токена", 64).unique(""),
        datetime("created_at", "вход").created(),
        datetime("last_seen", "была на связи").optional(),
        base("ip", "ip", "IP", Kind::Inet).optional(),
        fk("device", "device_id", "касса или компьютер склада", "companies.device", OnDelete::Cascade),
        fk("user", "user_id", "пользователь", "users.user", OnDelete::Cascade),
    ],
    repr: Repr::Sql(
        "(SELECT x_d.name FROM companies_device x_d WHERE x_d.id = {t}.device_id) || ', ' || \
         (SELECT CASE WHEN x_u.name <> '' THEN x_u.username || ' (' || x_u.name || ')' ELSE x_u.username END \
          FROM users_user x_u WHERE x_u.id = {t}.user_id)",
    ),
    ordering: &[],
    admin: Some(Admin {
        icon: "key",
        list_display: &["device", "user", "ip", "created_at", "last_seen"],
        fields: &["device", "user", "ip", "created_at", "last_seen"],
        readonly_fields: &["device", "user", "ip", "created_at", "last_seen"],
        search_fields: &["user__username", "device__name", "device__location__company__name"],
        can_add: false,
        ..ADMIN
    }),
    extra: false,
    uniques: &[],
    hooks: Hooks::DeviceToken,
};

static WEB_SESSION: Model = Model {
    app: "users",
    name: "websession",
    table: "users_websession",
    verbose: "сессия кабинета",
    plural: "сессии кабинета",
    pk: Pk::BigInt,
    fields: &[
        base("ip", "ip", "IP", Kind::Inet).optional(),
        char("user_agent", "браузер", 300).blank(),
        datetime("created_at", "вход"),
        datetime("last_seen", "активность"),
        fk("session", "session_id", "сессия", "sessions.session", OnDelete::Cascade),
        fk("user", "user_id", "пользователь", "users.user", OnDelete::Cascade),
    ],
    repr: Repr::Sql(
        "(SELECT CASE WHEN x_u.name <> '' THEN x_u.username || ' (' || x_u.name || ')' ELSE x_u.username END \
          FROM users_user x_u WHERE x_u.id = {t}.user_id) || ', ' || \
         to_char({t}.created_at AT TIME ZONE 'UTC', 'DD.MM.YYYY HH24:MI')",
    ),
    ordering: &[],
    admin: Some(Admin {
        icon: "globe",
        list_display: &["user", "ip", "user_agent", "created_at", "last_seen"],
        fields: &["user", "ip", "user_agent", "created_at", "last_seen"],
        readonly_fields: &["user", "ip", "user_agent", "created_at", "last_seen"],
        search_fields: &["user__username", "user__company__name", "ip"],
        can_add: false,
        ..ADMIN
    }),
    extra: false,
    uniques: &[],
    hooks: Hooks::WebSession,
};

// ---------------------------------------------------------------- catalog

static CATEGORY: Model = Model {
    app: "catalog",
    name: "category",
    table: "catalog_category",
    verbose: "категория",
    plural: "категории",
    pk: Pk::BigInt,
    fields: &[fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade), char("name", "название", 120)],
    repr: Repr::Sql("{t}.name"),
    ordering: &["name"],
    admin: Some(Admin {
        icon: "tag",
        list_display: &["name", "company"],
        search_fields: &["name", "company__name"],
        raw_id_fields: &["company"],
        ..ADMIN
    }),
    extra: true,
    uniques: &[Unique { name: "category_unique_name", fields: &["company", "name"], condition: None, message: "" }],
    hooks: Hooks::None,
};

pub const UNITS: &[(&str, &str)] =
    &[("pcs", "шт"), ("kg", "кг"), ("l", "л"), ("m", "м"), ("m2", "м²"), ("pack", "упак"), ("set", "компл")];

static PRODUCT: Model = Model {
    app: "catalog",
    name: "product",
    table: "catalog_product",
    verbose: "товар",
    plural: "товары",
    pk: Pk::BigInt,
    fields: &[
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade).help(
            "Товар заводится в каталоге компании и сразу виден на всех её складах и в магазинах. \
             Сколько его на складе, появляется после прихода.",
        ),
        fk("category", "category_id", "категория", "catalog.category", OnDelete::SetNull).optional(),
        char("name", "название", 250),
        char("sku", "артикул", 60).blank(),
        char("unit", "единица", 6).choices(UNITS).default("pcs"),
        decimal("sale_price", "цена продажи", 14, 2).default("0").checks(&[Check::MinZero]),
        decimal("cost_price", "закупочная цена", 14, 2)
            .default("0")
            .checks(&[Check::MinZero])
            .help("Обновляется при каждом приходе."),
        decimal("min_stock", "минимальный остаток", 14, 3)
            .default("0")
            .checks(&[Check::MinZero])
            .help("Останется столько или меньше — товар попадёт в «Заканчивается». Магазин и склад могут задать свой в программе."),
        char("mxik", "ИКПУ (MXIK)", 17).blank().checks(&[Check::Mxik]),
        char("package_code", "код упаковки", 20).blank(),
        base("vat_percent", "vat_percent", "НДС", Kind::Int { small: true })
            .int_choices(&[("0", "Без НДС"), ("12", "12%")])
            .default("0"),
        boolean("is_marked", "маркированный товар", false),
        boolean("is_active", "продаётся", true),
        datetime("created_at", "создан").created(),
        datetime("updated_at", "изменён").touched(),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &["name", "id"],
    admin: Some(Admin {
        icon: "package",
        list_display: &["name", "sku", "company", "unit", "sale_price", "is_active", "updated_at"],
        list_filter: &[Filter::Field("is_active"), Filter::Field("unit"), Filter::Field("is_marked")],
        search_fields: &["name", "sku", "company__name", "barcodes__code"],
        raw_id_fields: &["company", "category"],
        inlines: &[Inline { model: "catalog.barcode", fk: "product", fields: &["code"], readonly: false, extra: 3 }],
        ..ADMIN
    }),
    extra: true,
    uniques: &[Unique {
        name: "product_unique_sku",
        fields: &["company", "sku"],
        condition: Some(Condition::NotEmpty("sku")),
        message: "Такой артикул уже есть.",
    }],
    hooks: Hooks::Catalog,
};

static BARCODE: Model = Model {
    app: "catalog",
    name: "barcode",
    table: "catalog_barcode",
    verbose: "штрихкод",
    plural: "штрихкоды",
    pk: Pk::BigInt,
    fields: &[
        char("code", "штрихкод", 64),
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade),
        fk("product", "product_id", "товар", "catalog.product", OnDelete::Cascade),
    ],
    repr: Repr::Sql("{t}.code"),
    ordering: &["id"],
    admin: None,
    extra: true,
    uniques: &[Unique { name: "barcode_unique_code", fields: &["company", "code"], condition: None, message: "" }],
    hooks: Hooks::Catalog,
};

// ---------------------------------------------------------------- stock

// Виды движений и документов, расхождения и решения по ним берутся из models: подписи те же,
// что в кабинете и программе, и новый вид сразу появляется в фильтрах админки.
pub const MOVEMENT_KINDS: &[(&str, &str)] = crate::models::movement_kind::ALL;

pub const TRANSFER_STATUSES: &[(&str, &str)] = &[
    ("requested", "Ждёт отгрузки"),
    ("shipped", "В пути"),
    ("received", "Принято"),
    ("rejected", "Отклонено"),
    ("canceled", "Отменено"),
];

pub const TRANSFER_PROBLEMS: &[(&str, &str)] = crate::models::transfer_problem::ALL;

pub const TRANSFER_SETTLED: &[(&str, &str)] = crate::models::transfer_settled::ALL;

pub const ADJUSTMENT_KINDS: &[(&str, &str)] = crate::models::adjustment_kind::ALL;

pub const SALE_KINDS: &[(&str, &str)] = &[("sale", "Продажа"), ("return", "Возврат")];

const PRODUCT_NAME: &str = "(SELECT x_p.name FROM catalog_product x_p WHERE x_p.id = {t}.product_id)";

static STOCK: Model = Model {
    app: "stock",
    name: "stock",
    table: "stock_stock",
    verbose: "остаток",
    plural: "остатки",
    pk: Pk::BigInt,
    fields: &[
        decimal("qty", "остаток", 14, 3),
        datetime("updated_at", "изменён").touched(),
        fk("location", "location_id", "место", "companies.location", OnDelete::Cascade),
        fk("product", "product_id", "товар", "catalog.product", OnDelete::Cascade),
    ],
    repr: Repr::Sql(
        "(SELECT x_p.name FROM catalog_product x_p WHERE x_p.id = {t}.product_id) || ' в «' || \
         (SELECT x_l.name FROM companies_location x_l WHERE x_l.id = {t}.location_id) || '»'",
    ),
    ordering: &[],
    admin: Some(Admin {
        icon: "boxes",
        list_display: &["product", "location", "qty", "updated_at"],
        search_fields: &["product__name", "location__name", "location__company__name"],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static MOVEMENT: Model = Model {
    app: "stock",
    name: "movement",
    table: "stock_movement",
    verbose: "движение",
    plural: "движения",
    pk: Pk::BigInt,
    fields: &[
        char("kind", "вид", 15).choices(MOVEMENT_KINDS),
        decimal("delta", "изменение", 14, 3),
        decimal("balance", "остаток после", 14, 3),
        base("doc_id", "doc_id", "документ", Kind::BigInt).nullable(),
        datetime("happened_at", "когда"),
        datetime("created_at", "записано").created(),
        fk("location", "location_id", "место", "companies.location", OnDelete::Cascade),
        fk("product", "product_id", "товар", "catalog.product", OnDelete::Cascade),
        fk("user", "user_id", "пользователь", "users.user", OnDelete::SetNull).nullable(),
    ],
    repr: Repr::Sql(
        "CASE {t}.kind WHEN 'receipt' THEN 'Приход' WHEN 'receipt_cancel' THEN 'Отмена прихода' \
         WHEN 'ship' THEN 'Отгрузка' WHEN 'ship_cancel' THEN 'Отмена отгрузки' WHEN 'arrive' THEN 'Приёмка' \
         WHEN 'sale' THEN 'Продажа' WHEN 'return' THEN 'Возврат покупателя' WHEN 'writeoff' THEN 'Списание' \
         WHEN 'count' THEN 'Инвентаризация' WHEN 'add' THEN 'Оприходование' \
         WHEN 'back' THEN 'Возврат по расхождению' ELSE {t}.kind END || ', ' || \
         to_char({t}.happened_at AT TIME ZONE 'UTC', 'DD.MM.YYYY HH24:MI')",
    ),
    ordering: &["-id"],
    admin: Some(Admin {
        icon: "activity",
        list_display: &["happened_at", "kind", "product", "location", "delta", "balance", "user"],
        list_filter: &[Filter::Field("kind"), Filter::Field("happened_at")],
        search_fields: &["product__name", "location__name", "location__company__name"],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static SUPPLIER: Model = Model {
    app: "stock",
    name: "supplier",
    table: "stock_supplier",
    verbose: "поставщик",
    plural: "поставщики",
    pk: Pk::BigInt,
    fields: &[
        char("name", "название", 200),
        char("phone", "телефон", 30).blank(),
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &["name"],
    admin: Some(Admin {
        icon: "truck",
        list_display: &["name", "phone", "company"],
        search_fields: &["name", "phone", "company__name"],
        raw_id_fields: &["company"],
        fields: &["company", "name", "phone"],
        ..ADMIN
    }),
    extra: true,
    uniques: &[Unique { name: "supplier_unique_name", fields: &["company", "name"], condition: None, message: "" }],
    hooks: Hooks::None,
};

static COUNTER: Model = Model {
    app: "stock",
    name: "counter",
    table: "stock_counter",
    verbose: "счётчик",
    plural: "счётчики",
    pk: Pk::BigInt,
    fields: &[
        char("name", "название", 20),
        int("value", "значение"),
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &[],
    admin: Some(Admin {
        icon: "hash",
        list_display: &["company", "name", "value"],
        search_fields: &["company__name", "name"],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static RECEIPT: Model = Model {
    app: "stock",
    name: "receipt",
    table: "stock_receipt",
    verbose: "приход",
    plural: "приходы",
    pk: Pk::BigInt,
    fields: &[
        int("number", "номер"),
        char("comment", "комментарий", 300).blank(),
        datetime("created_at", "создан").created(),
        datetime("canceled_at", "отменён").optional(),
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade),
        fk("created_by", "created_by_id", "создал", "users.user", OnDelete::SetNull).nullable(),
        fk("warehouse", "warehouse_id", "склад", "companies.location", OnDelete::Protect),
        fk("supplier", "supplier_id", "поставщик", "stock.supplier", OnDelete::Protect).optional(),
        base("uuid", "uuid", "UUID", Kind::Uuid).optional(),
    ],
    repr: Repr::Sql("'Приход №' || {t}.number"),
    ordering: &["-id"],
    admin: Some(Admin {
        icon: "inbox",
        list_display: &["number", "company", "warehouse", "supplier", "created_at", "canceled_at"],
        list_filter: &[Filter::Field("created_at")],
        search_fields: &["number", "company__name", "warehouse__name", "supplier__name"],
        fields: &["company", "number", "warehouse", "supplier", "comment", "created_by", "created_at", "canceled_at", "uuid"],
        inlines: &[Inline {
            model: "stock.receiptitem",
            fk: "receipt",
            fields: &["product", "qty", "cost"],
            readonly: true,
            extra: 0,
        }],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static RECEIPT_ITEM: Model = Model {
    app: "stock",
    name: "receiptitem",
    table: "stock_receiptitem",
    verbose: "строка прихода",
    plural: "строки прихода",
    pk: Pk::BigInt,
    fields: &[
        decimal("qty", "количество", 14, 3),
        decimal("cost", "закупочная цена", 14, 2),
        fk("product", "product_id", "товар", "catalog.product", OnDelete::Protect),
        fk("receipt", "receipt_id", "приход", "stock.receipt", OnDelete::Cascade),
    ],
    repr: Repr::Sql(PRODUCT_NAME),
    ordering: &[],
    admin: None,
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static TRANSFER: Model = Model {
    app: "stock",
    name: "transfer",
    table: "stock_transfer",
    verbose: "перемещение",
    plural: "перемещения",
    pk: Pk::BigInt,
    fields: &[
        int("number", "номер"),
        base("uuid", "uuid", "UUID", Kind::Uuid).optional(),
        char("status", "статус", 10).choices(TRANSFER_STATUSES),
        char("comment", "комментарий", 300).blank(),
        char("reject_reason", "причина отказа", 300).blank(),
        datetime("created_at", "создано").created(),
        datetime("shipped_at", "отгружено").optional(),
        datetime("received_at", "принято").optional(),
        datetime("updated_at", "изменено").touched(),
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade),
        fk("created_by", "created_by_id", "создал", "users.user", OnDelete::SetNull).nullable(),
        fk("received_by", "received_by_id", "принял", "users.user", OnDelete::SetNull).nullable(),
        fk("shipped_by", "shipped_by_id", "отгрузил", "users.user", OnDelete::SetNull).nullable(),
        fk("source", "source_id", "откуда", "companies.location", OnDelete::Protect),
        fk("target", "target_id", "куда", "companies.location", OnDelete::Protect),
        char("receive_note", "комментарий к приёмке", 300).blank(),
    ],
    repr: Repr::Sql("'Перемещение №' || {t}.number"),
    ordering: &["-id"],
    admin: Some(Admin {
        icon: "truck",
        list_display: &["number", "company", "source", "target", "status", "created_at"],
        list_filter: &[Filter::Field("status"), Filter::Field("created_at")],
        search_fields: &["number", "company__name", "source__name", "target__name"],
        fields: &[
            "company",
            "number",
            "source",
            "target",
            "status",
            "comment",
            "reject_reason",
            "receive_note",
            "created_by",
            "shipped_by",
            "received_by",
            "created_at",
            "shipped_at",
            "received_at",
            "updated_at",
            "uuid",
        ],
        inlines: &[Inline {
            model: "stock.transferitem",
            fk: "transfer",
            fields: &[
                "product",
                "requested_qty",
                "shipped_qty",
                "received_qty",
                "problem",
                "note",
                "settled",
                "settled_by",
                "settled_at",
            ],
            readonly: true,
            extra: 0,
        }],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static TRANSFER_ITEM: Model = Model {
    app: "stock",
    name: "transferitem",
    table: "stock_transferitem",
    verbose: "строка перемещения",
    plural: "строки перемещения",
    pk: Pk::BigInt,
    fields: &[
        decimal("requested_qty", "заказано", 14, 3).nullable(),
        decimal("shipped_qty", "отгружено", 14, 3).nullable(),
        decimal("received_qty", "принято", 14, 3).nullable(),
        fk("product", "product_id", "товар", "catalog.product", OnDelete::Protect),
        fk("transfer", "transfer_id", "перемещение", "stock.transfer", OnDelete::Cascade),
        char("problem", "расхождение", 10).blank().choices(TRANSFER_PROBLEMS),
        char("note", "комментарий", 300).blank(),
        char("settled", "решение склада", 10).blank().choices(TRANSFER_SETTLED),
        datetime("settled_at", "решено").optional(),
        // Как у остальных «*_by»: удаление пользователя оставляет строку, решение остаётся без имени.
        fk("settled_by", "settled_by_id", "решил", "users.user", OnDelete::SetNull).nullable(),
    ],
    repr: Repr::Sql(PRODUCT_NAME),
    ordering: &["id"],
    admin: None,
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static ADJUSTMENT: Model = Model {
    app: "stock",
    name: "adjustment",
    table: "stock_adjustment",
    verbose: "списание или инвентаризация",
    plural: "списания и инвентаризации",
    pk: Pk::BigInt,
    fields: &[
        int("number", "номер"),
        char("kind", "вид", 10).choices(ADJUSTMENT_KINDS),
        char("reason", "причина", 300).blank(),
        datetime("created_at", "создано").created(),
        fk("company", "company_id", "компания", "companies.company", OnDelete::Cascade),
        fk("created_by", "created_by_id", "создал", "users.user", OnDelete::SetNull).nullable(),
        fk("location", "location_id", "место", "companies.location", OnDelete::Protect),
        base("uuid", "uuid", "UUID", Kind::Uuid).optional(),
        // Менеджер, который ввёл свой логин и пароль в программе продавца; удаление его не трогает документ.
        fk("approved_by", "approved_by_id", "подтвердил менеджер", "users.user", OnDelete::SetNull).nullable(),
    ],
    repr: Repr::Sql(
        "CASE {t}.kind WHEN 'writeoff' THEN 'Списание' WHEN 'count' THEN 'Инвентаризация' \
         WHEN 'add' THEN 'Оприходование' ELSE {t}.kind END || ' №' || {t}.number",
    ),
    ordering: &["-id"],
    admin: Some(Admin {
        icon: "clipboard",
        list_display: &["number", "kind", "company", "location", "created_at"],
        list_filter: &[Filter::Field("kind"), Filter::Field("created_at")],
        search_fields: &["number", "company__name", "location__name"],
        fields: &["company", "number", "kind", "location", "reason", "created_by", "approved_by", "created_at", "uuid"],
        inlines: &[Inline {
            model: "stock.adjustmentitem",
            fk: "adjustment",
            fields: &["product", "before", "delta"],
            readonly: true,
            extra: 0,
        }],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static ADJUSTMENT_ITEM: Model = Model {
    app: "stock",
    name: "adjustmentitem",
    table: "stock_adjustmentitem",
    verbose: "строка документа",
    plural: "строки документа",
    pk: Pk::BigInt,
    fields: &[
        decimal("before", "было", 14, 3),
        decimal("delta", "изменение", 14, 3),
        fk("adjustment", "adjustment_id", "документ", "stock.adjustment", OnDelete::Cascade),
        fk("product", "product_id", "товар", "catalog.product", OnDelete::Protect),
    ],
    repr: Repr::Sql(PRODUCT_NAME),
    ordering: &[],
    admin: None,
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

// ---------------------------------------------------------------- sales

static SHIFT: Model = Model {
    app: "sales",
    name: "shift",
    table: "sales_shift",
    verbose: "смена",
    plural: "смены",
    pk: Pk::BigInt,
    fields: &[
        base("uuid", "uuid", "UUID", Kind::Uuid).unique(""),
        int("number", "номер"),
        datetime("opened_at", "открыта"),
        datetime("closed_at", "закрыта").optional(),
        decimal("opening_cash", "наличные на начало", 14, 2).default("0"),
        decimal("closing_cash", "наличные на конец", 14, 2).optional(),
        fk("cashier", "cashier_id", "кассир", "users.user", OnDelete::SetNull).nullable(),
        fk("device", "device_id", "касса", "companies.device", OnDelete::Protect),
        fk("store", "store_id", "магазин", "companies.location", OnDelete::Protect),
    ],
    repr: Repr::Sql("'Смена №' || {t}.number"),
    ordering: &["-opened_at"],
    admin: Some(Admin {
        icon: "clock",
        list_display: &["number", "store", "device", "cashier", "opened_at", "closed_at"],
        list_filter: &[Filter::Field("opened_at")],
        search_fields: &["store__name", "store__company__name", "device__name", "cashier__username"],
        fields: &["store", "device", "number", "cashier", "opened_at", "closed_at", "opening_cash", "closing_cash", "uuid"],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static SALE: Model = Model {
    app: "sales",
    name: "sale",
    table: "sales_sale",
    verbose: "чек",
    plural: "чеки",
    pk: Pk::BigInt,
    fields: &[
        base("uuid", "uuid", "UUID", Kind::Uuid).unique(""),
        char("kind", "вид", 6).choices(SALE_KINDS),
        int("number", "номер"),
        decimal("total", "сумма", 14, 2),
        decimal("discount", "скидка", 14, 2).default("0"),
        decimal("paid_cash", "наличными", 14, 2).default("0"),
        decimal("paid_card", "картой", 14, 2).default("0"),
        datetime("sold_at", "продан"),
        datetime("created_at", "получен сервером").created(),
        char("fiscal_driver", "фискальный драйвер", 30).blank(),
        char("fiscal_terminal", "фискальный модуль", 40).blank(),
        char("fiscal_number", "фискальный номер", 40).blank(),
        char("fiscal_sign", "фискальный признак", 60).blank(),
        char("fiscal_url", "ссылка на чек", 500).blank(),
        fk("cashier", "cashier_id", "кассир", "users.user", OnDelete::SetNull).nullable(),
        fk("origin", "origin_id", "исходный чек", "sales.sale", OnDelete::Protect).optional(),
        fk("store", "store_id", "магазин", "companies.location", OnDelete::Protect),
        fk("shift", "shift_id", "смена", "sales.shift", OnDelete::Protect),
    ],
    repr: Repr::Sql("'Чек №' || {t}.number"),
    ordering: &["-sold_at", "-id"],
    admin: Some(Admin {
        icon: "receipt",
        list_display: &["number", "kind", "store", "total", "sold_at", "cashier"],
        list_filter: &[Filter::Field("kind"), Filter::Field("sold_at")],
        search_fields: &["number", "store__name", "store__company__name", "uuid"],
        fields: &[
            "store",
            "shift",
            "kind",
            "number",
            "origin",
            "cashier",
            "total",
            "discount",
            "paid_cash",
            "paid_card",
            "sold_at",
            "created_at",
            "fiscal_driver",
            "fiscal_terminal",
            "fiscal_number",
            "fiscal_sign",
            "fiscal_url",
            "uuid",
        ],
        inlines: &[Inline {
            model: "sales.saleitem",
            fk: "sale",
            fields: &["name", "qty", "price", "total", "mark_code"],
            readonly: true,
            extra: 0,
        }],
        ..VIEW_ONLY
    }),
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

static SALE_ITEM: Model = Model {
    app: "sales",
    name: "saleitem",
    table: "sales_saleitem",
    verbose: "строка чека",
    plural: "строки чека",
    pk: Pk::BigInt,
    fields: &[
        char("name", "название", 250),
        decimal("qty", "количество", 14, 3),
        decimal("price", "цена", 14, 2),
        decimal("total", "сумма со скидкой", 14, 2),
        decimal("cost", "закупочная цена", 14, 2).default("0"),
        char("mark_code", "код маркировки", 200).blank(),
        fk("product", "product_id", "товар", "catalog.product", OnDelete::Protect),
        fk("sale", "sale_id", "чек", "sales.sale", OnDelete::Cascade),
    ],
    repr: Repr::Sql("{t}.name"),
    ordering: &["id"],
    admin: None,
    extra: true,
    uniques: &[],
    hooks: Hooks::None,
};

// ---------------------------------------------------------------- releases

pub const RELEASE_APPS: &[(&str, &str)] = crate::models::release_app::ALL;

static KASSA_RELEASE: Model = Model {
    app: "releases",
    name: "kassarelease",
    table: "releases_kassarelease",
    verbose: "версия кассы",
    plural: "версии кассы",
    pk: Pk::BigInt,
    fields: &[
        // Номер версии уникален в пределах программы (uniques ниже), а не на всю таблицу.
        char("version", "версия", 20)
            .checks(&[Check::Version])
            .help("Tauri: та же, что в kassa/src-tauri/tauri.conf.json при сборке; GPUI: version в kassa/gpui/Cargo.toml."),
        base("installer", "installer", "установщик", Kind::File { upload_to: "kassa/" }).max(100),
        text("signature", "подпись").help("Содержимое файла .sig рядом с установщиком."),
        text("notes", "что нового").blank().help("Кассир увидит это в окне обновления."),
        boolean("is_published", "выпущена", true).help("Снимите, чтобы кассы перестали получать эту версию."),
        datetime("created_at", "загружена").created(),
        char("app", "программа", 10).choices(RELEASE_APPS).default("tauri").help(
            "Касса получает только версии своей программы. Tauri: установщик «…-setup.exe» из папки dist и его \
             «…-setup.exe.sig». GPUI: сам переносимый .exe и его .sig, подписанный тем же ключом: \
             npx @tauri-apps/cli signer sign -f ~/.tauri/ombor-kassa.key <файл>.",
        ),
    ],
    repr: Repr::Sql("{t}.version"),
    ordering: &["-created_at"],
    admin: Some(Admin {
        icon: "download",
        list_display: &["version", "app", "is_published", "created_at"],
        list_filter: &[Filter::Field("app"), Filter::Field("is_published")],
        fields: &["app", "version", "installer", "signature_file", "signature", "notes", "is_published"],
        ..ADMIN
    }),
    extra: false,
    uniques: &[Unique {
        name: "releases_kassarelease_app_version",
        fields: &["app", "version"],
        condition: None,
        message: "Такая версия этой программы уже есть.",
    }],
    hooks: Hooks::Release,
};

/// Подписи приложений и моделей Django, которые админка не описывает полями, для
/// ContentType.__str__: «Администрирование | запись в журнале».
pub fn content_type_label(app_label: &str, model_name: &str) -> String {
    match find(app_label, model_name) {
        Some(model) => format!("{} | {}", model.app_name(), model.verbose),
        None => {
            let app = app(app_label).map(|a| a.name.to_string()).unwrap_or_else(|| app_label.to_string());
            format!("{app} | {model_name}")
        }
    }
}

/// Подписи из change_message, которые Django переводит при показе истории (gettext).
/// Остальные английские подписи Django показывал как есть; они переводятся здесь же, только
/// при показе: в журнале остаётся то, что записал Django (и старые записи до перевода полей).
pub fn translate_log_label(label: &str) -> &str {
    match label {
        "Username" => "Имя пользователя",
        "Name" => "Имя",
        "Date of birth" => "Дата рождения",
        "Gender" => "Пол",
        "Photo" => "Фото",
        "Staff status" => "Статус персонала",
        "Active" => "Активен",
        "Permissions" => "Права доступа",
        "Password" => "Пароль",
        "password" => "пароль",
        "User" => "Пользователь",
        "user" => "пользователь",
        "group" => "группа",
        "permission" => "право",
        "Superuser status" => "Статус суперпользователя",
        "Groups" => "Группы",
        "User permissions" => "Права пользователя",
        "Last login" => "Последний вход",
        "Date joined" => "Дата регистрации",
        "Email address" => "Адрес электронной почты",
        "Verified" => "Подтверждён",
        "Company" => "Компания",
        "Location" => "Склад или магазин",
        // Поля кассы до перевода подписей (uuid был только у кассы с изменением в админке).
        "Uuid" => "Номер компьютера",
        "App version" => "Версия программы",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reference_points_to_a_known_model() {
        for model in MODELS {
            for field in model.fields {
                if let Kind::Fk { to, .. } | Kind::M2m { to, .. } = field.kind {
                    assert!(super::model(to).is_some(), "{}.{} -> {to}", model.key(), field.name);
                }
            }
            if let Some(admin) = &model.admin {
                for name in admin.list_display.iter().chain(admin.raw_id_fields).chain(admin.filter_horizontal) {
                    assert!(*name == "__str__" || model.field(name).is_some(), "{}: {name}", model.key());
                }
                for inline in admin.inlines {
                    let child = super::model(inline.model).expect("inline");
                    assert!(child.field(inline.fk).is_some());
                }
            }
        }
        for key in NAV {
            assert!(model(key).is_some_and(|m| m.is_registered()), "{key}");
        }
    }

    #[test]
    fn relations_follow_django_registry_order() {
        let company = model("companies.company").unwrap();
        let names: Vec<String> = reverse_relations(company).iter().map(|(m, f)| format!("{}.{}", m.key(), f.name)).collect();
        assert_eq!(
            names,
            [
                "companies.location.company",
                "users.user.company",
                "catalog.category.company",
                "catalog.product.company",
                "catalog.barcode.company",
                "stock.supplier.company",
                "stock.counter.company",
                "stock.receipt.company",
                "stock.transfer.company",
                "stock.adjustment.company",
            ]
        );
        let location = model("companies.location").unwrap();
        let first: Vec<String> =
            reverse_relations(location).iter().take(4).map(|(m, f)| format!("{}.{}", m.key(), f.name)).collect();
        assert_eq!(
            first,
            [
                "companies.location_warehouses.from_location",
                "companies.location_warehouses.to_location",
                "companies.device.location",
                "users.user.location",
            ]
        );
    }

    #[test]
    fn labels_are_capitalized_verbose_names() {
        assert_eq!(model("companies.company").unwrap().field("is_active").unwrap().label(), "Активна");
        assert_eq!(model("companies.location").unwrap().field("company").unwrap().label(), "Компания");
        assert_eq!(model("users.user").unwrap().field("is_superuser").unwrap().log_label(), "Superuser status");
        assert_eq!(content_type_label("admin", "logentry"), "Администрирование | запись в журнале");
    }
}

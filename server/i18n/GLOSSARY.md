# Ombor: глоссарий переводов

Общие слова кабинета, сервера и обеих касс: один и тот же русский термин везде переводится одинаково. Русский —
исходный язык и ключ перевода. `uz` пишется руками, `uz-Cyrl` и `uz-new` получаются из `uz` транслитерацией
(`server/src/i18n/translit.rs`) и в словарях руками не правятся. Столбцы uz-Cyrl и uz-new ниже построены ею же.

- Название **Ombor** не переводится. По-узбекски «ombor» — ещё и «склад»: латиницей остаётся только название (в
  русском тексте есть «Ombor», слово с заглавной), склад в кириллице — «омбор».
- Классическая латиница: `oʻ gʻ` пишутся с U+02BB «ʻ», тутук — U+02BC «ʼ» (maʼlumot), буквосочетания sh ch ng.
- Новая латиница 2026 года: oʻ→ö, gʻ→ğ, sh→ş, ch→ç, ng — две буквы, ʼ остаётся.
- Кириллица: e в начале слова и после гласной — э, ya/yo/yu/ye — я/ё/ю/е, yoʻ — йў, ts — ц только в -tsiya/-tsion
  и в начале слова. Кириллицу стоит вычитать носителю языка.
- Английский: простые слова розничной торговли; кавычки “ ”, номер — «No. 5».
- Месяцы: «14 декабря» → «14 December» (в списках без года — «14 Dec»), «14-dekabr», «14-декабр».


## Основные слова

| ru | en | uz | uz-Cyrl | uz-new |
|---|---|---|---|---|
| касса (программа и место продажи) | register | kassa | касса | kassa |
| кассир | cashier | kassir | кассир | kassir |
| чек | receipt | chek | чек | çek |
| смена | shift | smena | смена | smena |
| склад | warehouse | ombor | омбор | ombor |
| магазин | store | doʻkon | дўкон | dökon |
| товар / товары | product / products | mahsulot / mahsulotlar | маҳсулот / маҳсулотлар | mahsulot / mahsulotlar |
| остаток / остатки | stock | qoldiq / qoldiqlar | қолдиқ / қолдиқлар | qoldiq / qoldiqlar |
| приход (документ) | goods receipt | kirim | кирим | kirim |
| оформить приход | create a goods receipt | kirim qilish | кирим қилиш | kirim qiliş |
| поставка | delivery | yetkazib berish | етказиб бериш | yetkazib beriş |
| перемещение | transfer | koʻchirish | кўчириш | köçiriş |
| отгрузка / отгрузить | shipment / ship | joʻnatish | жўнатиш | jönatiş |
| заявка (на товар) | request | buyurtma | буюртма | buyurtma |
| заявка (компании на регистрацию) | request | ariza | ариза | ariza |
| одобрить | approve | maʼqullash | маъқуллаш | maʼqullaş |
| тема (оформления): светлая, тёмная, как в системе | theme: light, dark, system | mavzu: yorugʻ, qorongʻi, tizimdagidek | мавзу: ёруғ, қоронғи, тизимдагидек | mavzu: yoruğ, qoronği, tizimdagidek |
| приёмка / принять | receiving / receive | qabul qilish | қабул қилиш | qabul qiliş |
| возврат | return | qaytarish | қайтариш | qaytariş |
| списание / списать | write-off / write off | hisobdan chiqarish | ҳисобдан чиқариш | hisobdan çiqariş |
| оприходование / оприходовать | stock-in / add to stock | kirim qilish | кирим қилиш | kirim qiliş |
| пересчёт, инвентаризация | stock count | qayta sanash, inventarizatsiya | қайта санаш, инвентаризация | qayta sanaş, inventarizatsiya |
| списания и пересчёт (раздел меню) | write-offs and counts | chiqim va qayta sanash | чиқим ва қайта санаш | çiqim va qayta sanaş |
| расхождение | discrepancy | tafovut | тафовут | tafovut |
| недостача | shortage | kamomad | камомад | kamomad |
| брак | damaged | yaroqsiz | яроқсиз | yaroqsiz |
| не тот товар | wrong item | boshqa mahsulot | бошқа маҳсулот | boşqa mahsulot |
| лишнее | extra | ortiqcha | ортиқча | ortiqça |
| списать как потерю | write off as a loss | yoʻqotishga yozish | йўқотишга ёзиш | yöqotişga yoziş |
| менеджер | manager | menejer | менежер | menejer |
| оплата | payment | toʻlov | тўлов | tölov |
| сдача | change | qaytim | қайтим | qaytim |
| скидка | discount | chegirma | чегирма | çegirma |
| наличные | cash | naqd | нақд | naqd |
| карта | card | karta | карта | karta |
| итого | total | jami | жами | jami |
| сум | UZS | soʻm | сўм | söm |
| НДС / без НДС | VAT / no VAT | QQS / QQSsiz | ҚҚС / ҚҚСсиз | QQS / QQSsiz |
| ИКПУ | MXIK code | MXIK | MXIK | MXIK |
| выручка | revenue | tushum | тушум | tuşum |
| прибыль | profit | foyda | фойда | foyda |
| продажа / продажи | sale / sales | sotuv / savdo | сотув / савдо | sotuv / savdo |
| компания | company | kompaniya | компания | kompaniya |
| кабинет | dashboard | kabinet | кабинет | kabinet |
| штрихкод | barcode | shtrix-kod | штрих-код | ştrix-kod |
| артикул | SKU | artikul | артикул | artikul |
| категория | category | kategoriya | категория | kategoriya |
| единица (измерения) | unit | oʻlchov birligi | ўлчов бирлиги | ölçov birligi |
| поставщик | supplier | yetkazib beruvchi | етказиб берувчи | yetkazib beruvçi |
| цена продажи | sale price | sotish narxi | сотиш нархи | sotiş narxi |
| закупочная цена | purchase price | xarid narxi | харид нархи | xarid narxi |
| минимальный остаток | minimum stock | minimal qoldiq | минимал қолдиқ | minimal qoldiq |
| сессии | sessions | seanslar | сеанслар | seanslar |
| вход (логин сотрудника) | login | login | логин | login |
| логин / имя пользователя | username | login / foydalanuvchi nomi | логин / фойдаланувчи номи | login / foydalanuvçi nomi |
| пароль | password | parol | парол | parol |
| войти / выйти | log in / log out | kirish / chiqish | кириш / чиқиш | kiriş / çiqiş |
| профиль | profile | profil | профил | profil |
| программа склада | warehouse app | ombor dasturi | омбор дастури | ombor dasturi |
| компьютер | computer | kompyuter | компьютер | kompyuter |
| маркированный товар | marked product | markirovkalangan mahsulot | маркировкаланган маҳсулот | markirovkalangan mahsulot |
| фискальный чек | fiscal receipt | fiskal chek | фискал чек | fiskal çek |
| да / нет | yes / no | ha / yoʻq | ҳа / йўқ | ha / yöq |

## Состояния и отметки (подписи *_label в ответах API)

| ru | en | uz | uz-Cyrl | uz-new |
|---|---|---|---|---|
| Ждёт отгрузки | Awaiting shipment | Joʻnatishni kutmoqda | Жўнатишни кутмоқда | Jönatişni kutmoqda |
| В пути | In transit | Yoʻlda | Йўлда | Yölda |
| Принято | Received | Qabul qilingan | Қабул қилинган | Qabul qilingan |
| Отклонено | Rejected | Rad etilgan | Рад этилган | Rad etilgan |
| Отменено | Canceled | Bekor qilingan | Бекор қилинган | Bekor qilingan |
| Недостача | Shortage | Kamomad | Камомад | Kamomad |
| Брак | Damaged | Yaroqsiz | Яроқсиз | Yaroqsiz |
| Не тот товар | Wrong item | Boshqa mahsulot | Бошқа маҳсулот | Boşqa mahsulot |
| Лишнее | Extra | Ortiqcha | Ортиқча | Ortiqça |
| Возвращено отправителю | Returned to sender | Joʻnatuvchiga qaytarildi | Жўнатувчига қайтарилди | Jönatuvçiga qaytarildi |
| Списано как потеря | Written off as a loss | Yoʻqotishga yozildi | Йўқотишга ёзилди | Yöqotişga yozildi |
| Списание | Write-off | Hisobdan chiqarish | Ҳисобдан чиқариш | Hisobdan çiqariş |
| Инвентаризация | Stock count | Inventarizatsiya | Инвентаризация | Inventarizatsiya |
| Оприходование | Stock-in | Kirim qilish | Кирим қилиш | Kirim qiliş |
| Продажа / Возврат (вид чека) | Sale / Return | Sotuv / Qaytarish | Сотув / Қайтариш | Sotuv / Qaytariş |
| Компания / Менеджер / Кассир / Сотрудник склада | Company / Manager / Cashier / Warehouse staff | Kompaniya / Menejer / Kassir / Ombor xodimi | Компания / Менежер / Кассир / Омбор ходими | Kompaniya / Menejer / Kassir / Ombor xodimi |

## Единицы

Единица товара приходит от сервера русской подписью и в каталоге кассы не переводится (каталог хранится у
кассы, а язык можно сменить): касса переводит её сама по этой таблице.

| ru | en | uz | uz-Cyrl | uz-new |
|---|---|---|---|---|
| шт | pcs | dona | дона | dona |
| кг | kg | kg | кг | kg |
| л | l | l | л | l |
| м | m | m | м | m |
| м² | m² | m² | м² | m² |
| упак | pack | qadoq | қадоқ | qadoq |
| компл | set | komplekt | комплект | komplekt |

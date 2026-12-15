"""Приём смен и чеков с касс.

Касса работает без интернета, поэтому каждый чек имеет uuid, созданный на кассе:
повторная отправка того же чека ничего не меняет.
"""

from collections import defaultdict
from datetime import timedelta
from decimal import ROUND_HALF_UP, Decimal
from uuid import UUID

from django.db import transaction
from django.utils import timezone
from django.utils.dateparse import parse_datetime

from catalog.models import Product
from stock.models import Movement
from stock.services import OperationError, fmt, move, parse_money, parse_qty

from .models import Sale, SaleItem, Shift

CENT = Decimal("0.01")
MAX_ITEMS = 500


def parse_uuid(value, what="uuid") -> UUID:
    try:
        return UUID(str(value))
    except ValueError:
        raise OperationError(f"Неверный {what}.") from None


def parse_time(value, what: str):
    try:
        moment = parse_datetime(str(value))
    except ValueError:
        moment = None
    if moment is None or timezone.is_naive(moment):
        raise OperationError(f"{what}: неверное время.")
    # Часы на компьютере могут спешить: в будущее продажи не пишем.
    return min(moment, timezone.now() + timedelta(minutes=1))


def parse_number(value) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or not 0 < value < 2_000_000_000:
        raise OperationError("Неверный номер.")
    return value


@transaction.atomic
def save_shift(device, user, data: dict) -> Shift:
    uuid = parse_uuid(data.get("uuid"), "uuid смены")
    shift, _ = Shift.objects.get_or_create(
        uuid=uuid,
        defaults={
            "device": device,
            "store": device.location,
            "number": parse_number(data.get("number")),
            "cashier": user,
            "opened_at": parse_time(data.get("opened_at"), "Открытие смены"),
            "opening_cash": parse_money(data.get("opening_cash", 0), "Деньги на начало"),
        },
    )
    if shift.device_id != device.pk:
        raise OperationError("Смена открыта на другой кассе.")
    if data.get("closed_at") and not shift.closed_at:
        shift.closed_at = parse_time(data["closed_at"], "Закрытие смены")
        shift.closing_cash = parse_money(data.get("closing_cash", 0), "Деньги на конец")
        shift.save(update_fields=["closed_at", "closing_cash"])
    return shift


def _parse_items(company_id, raw) -> list[SaleItem]:
    if not isinstance(raw, list) or not 0 < len(raw) <= MAX_ITEMS:
        raise OperationError("В чеке нет товаров.")
    try:
        products = Product.objects.in_bulk([int(row["product"]) for row in raw])
    except (KeyError, TypeError, ValueError):
        raise OperationError("Список товаров заполнен неверно.") from None
    items = []
    for row in raw:
        product = products.get(int(row["product"]))
        if product is None or product.company_id != company_id:
            raise OperationError("Товар не найден.")
        qty = parse_qty(row.get("qty"), product)
        price = parse_money(row.get("price"), "Цена")
        total = parse_money(row.get("total"), "Сумма")
        if total > (price * qty).quantize(CENT, ROUND_HALF_UP):
            raise OperationError(f"«{product}»: сумма больше, чем цена на количество.")
        items.append(
            SaleItem(
                product=product,
                name=str(row.get("name") or product.name)[:250],
                qty=qty,
                price=price,
                total=total,
                cost=product.cost_price,
                mark_code=str(row.get("mark_code") or "")[:200],
            )
        )
    return items


def _check_return(origin: Sale, items: list[SaleItem], total: Decimal):
    """Вернуть можно не больше, чем продали по этому чеку с учётом прошлых возвратов."""
    left, paid_left, costs = defaultdict(Decimal), origin.total, {}
    for item in origin.items.all():
        left[item.product_id] += item.qty
        costs[item.product_id] = item.cost
    for previous in origin.returns.prefetch_related("items"):
        paid_left -= previous.total
        for item in previous.items.all():
            left[item.product_id] -= item.qty
    for item in items:
        left[item.product_id] -= item.qty
        if left[item.product_id] < 0:
            raise OperationError(f"«{item.name}»: по чеку №{origin.number} можно вернуть меньше, чем {fmt(item.qty)}.")
        item.cost = costs[item.product_id]
    if total > paid_left:
        raise OperationError(f"Сумма возврата больше остатка по чеку №{origin.number}.")


@transaction.atomic
def save_sale(device, user, data: dict) -> Sale:
    uuid = parse_uuid(data.get("uuid"), "uuid чека")
    # Блокировка смены ставит чеки одной кассы в очередь, поэтому два одновременных
    # повтора одного чека не проведут его дважды.
    try:
        shift = Shift.objects.select_for_update().get(uuid=parse_uuid(data.get("shift"), "uuid смены"), device=device)
    except Shift.DoesNotExist:
        raise OperationError("Смена не найдена.") from None
    existing = Sale.objects.filter(uuid=uuid).first()
    if existing:
        if existing.store_id != device.location_id:
            raise OperationError("Чек принадлежит другому магазину.")
        return existing

    kind = data.get("kind")
    if kind not in Sale.Kind.values:
        raise OperationError("Неверный вид чека.")
    store = device.location
    items = _parse_items(store.company_id, data.get("items"))
    total = parse_money(data.get("total"), "Итого")
    cash = parse_money(data.get("paid_cash", 0), "Наличные")
    card = parse_money(data.get("paid_card", 0), "Карта")
    if total != sum(item.total for item in items):
        raise OperationError("Итог чека не равен сумме строк.")
    if cash + card != total:
        raise OperationError("Оплата не равна итогу чека.")

    origin = None
    if kind == Sale.Kind.RETURN:
        origin = (
            Sale.objects.select_for_update()
            .filter(
                uuid=parse_uuid(data.get("origin"), "uuid исходного чека"),
                store=store,
                kind=Sale.Kind.SALE,
            )
            .first()
        )
        if origin is None:
            raise OperationError("Исходный чек не найден.")
        _check_return(origin, items, total)

    gross = sum((item.price * item.qty).quantize(CENT, ROUND_HALF_UP) for item in items)
    fiscal = data.get("fiscal") or {}
    sale = Sale.objects.create(
        uuid=uuid,
        kind=kind,
        origin=origin,
        shift=shift,
        store=store,
        cashier=user,
        number=parse_number(data.get("number")),
        total=total,
        discount=gross - total,
        paid_cash=cash,
        paid_card=card,
        sold_at=parse_time(data.get("sold_at"), "Время продажи"),
        fiscal_driver=str(fiscal.get("driver") or "")[:30],
        fiscal_terminal=str(fiscal.get("terminal") or "")[:40],
        fiscal_number=str(fiscal.get("number") or "")[:40],
        fiscal_sign=str(fiscal.get("sign") or "")[:60],
        fiscal_url=str(fiscal.get("url") or "")[:500],
    )
    sign = -1 if kind == Sale.Kind.SALE else 1
    deltas = defaultdict(Decimal)
    for item in items:
        item.sale = sale
        deltas[item.product_id] += sign * item.qty
    SaleItem.objects.bulk_create(items)
    move(
        store,
        deltas,
        Movement.Kind.SALE if kind == Sale.Kind.SALE else Movement.Kind.RETURN,
        doc_id=sale.pk,
        user=user,
        happened_at=sale.sold_at,
        allow_negative=True,
    )
    return sale

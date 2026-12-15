"""Все операции, меняющие остатки.

Правила:
* остаток меняется только через move(), вместе с записью в журнал движений;
* документ и остатки блокируются в одной транзакции, строки остатков всегда
  в порядке product_id, чтобы параллельные документы не попали во взаимоблокировку;
* уйти в минус может только продажа: касса работает без интернета, и чек уже пробит.
"""

from dataclasses import dataclass
from decimal import Decimal, InvalidOperation

from django.db import transaction
from django.utils import timezone

from catalog.models import Product
from companies.access import can_act_for
from companies.models import Location

from .models import (
    Adjustment,
    AdjustmentItem,
    Counter,
    Movement,
    Receipt,
    ReceiptItem,
    Stock,
    Transfer,
    TransferItem,
)
from .signals import stock_moved

QTY_STEP = Decimal("0.001")
MAX_QTY = Decimal("9999999")
MAX_MONEY = Decimal("99999999999")
MAX_LINES = 500


class OperationError(Exception):
    """Операция невозможна. Текст показывается пользователю."""


@dataclass
class Line:
    product: Product
    qty: Decimal
    cost: Decimal = Decimal("0")


def fmt(qty) -> str:
    return f"{Decimal(qty).normalize():f}"


def parse_decimal(value, what: str) -> Decimal:
    try:
        number = Decimal(str(value).replace(",", ".").replace(" ", "").replace("\xa0", ""))
    except InvalidOperation:
        raise OperationError(f"{what}: нужно число.") from None
    if not number.is_finite():
        raise OperationError(f"{what}: нужно число.")
    return number


def parse_qty(value, product: Product, *, allow_zero=False) -> Decimal:
    qty = parse_decimal(value, f"Количество «{product}»")
    if qty < 0 or (qty == 0 and not allow_zero):
        raise OperationError(f"Количество «{product}» должно быть больше нуля.")
    if qty > MAX_QTY:
        raise OperationError(f"Количество «{product}» слишком большое.")
    if qty != qty.quantize(QTY_STEP):
        raise OperationError(f"Количество «{product}»: не больше трёх знаков после запятой.")
    if product.whole_only and qty != qty.to_integral_value():
        raise OperationError(f"«{product}» считается в {product.get_unit_display()}, нужно целое число.")
    return qty.quantize(QTY_STEP)


def parse_money(value, what: str) -> Decimal:
    amount = parse_decimal(value, what)
    if amount < 0 or amount > MAX_MONEY:
        raise OperationError(f"{what}: недопустимая сумма.")
    return amount.quantize(Decimal("0.01"))


def parse_lines(company_id, raw, *, allow_zero=False, with_cost=False) -> list[Line]:
    """raw: список словарей {"product": id, "qty": ..., "cost": ...}."""
    if not isinstance(raw, list) or not raw:
        raise OperationError("Добавьте хотя бы один товар.")
    if len(raw) > MAX_LINES:
        raise OperationError(f"В одном документе не больше {MAX_LINES} строк.")
    try:
        ids = [int(row["product"]) for row in raw]
    except (KeyError, TypeError, ValueError):
        raise OperationError("Список товаров заполнен неверно.") from None
    products = Product.objects.in_bulk(ids)
    lines, seen = [], set()
    for row, product_id in zip(raw, ids, strict=True):
        product = products.get(product_id)
        if product is None or product.company_id != company_id:
            raise OperationError("Товар не найден.")
        if product_id in seen:
            raise OperationError(f"«{product}» указан дважды.")
        seen.add(product_id)
        lines.append(
            Line(
                product=product,
                qty=parse_qty(row.get("qty"), product, allow_zero=allow_zero),
                cost=parse_money(row.get("cost"), f"Цена «{product}»") if with_cost else Decimal("0"),
            )
        )
    return lines


def next_number(company_id, name: str) -> int:
    Counter.objects.get_or_create(company_id=company_id, name=name)
    counter = Counter.objects.select_for_update().get(company_id=company_id, name=name)
    counter.value += 1
    counter.save(update_fields=["value"])
    return counter.value


def lock_stock(location: Location, product_ids) -> dict[int, Stock]:
    ids = sorted(set(product_ids))
    Stock.objects.bulk_create([Stock(location=location, product_id=pk) for pk in ids], ignore_conflicts=True)
    rows = (
        Stock.objects.select_for_update(of=("self",))
        .select_related("product")
        .filter(location=location, product_id__in=ids)
        .order_by("product_id")
    )
    return {row.product_id: row for row in rows}


def move(
    location: Location,
    deltas: dict[int, Decimal],
    kind: str,
    *,
    doc_id,
    user,
    happened_at=None,
    allow_negative=False,
):
    """Меняет остатки и пишет журнал. Вызывать внутри transaction.atomic()."""
    deltas = {pk: delta for pk, delta in deltas.items() if delta}
    if not deltas:
        return
    now = timezone.now()
    rows = lock_stock(location, deltas)
    journal = []
    for pk, row in rows.items():
        delta = deltas[pk]
        balance = row.qty + delta
        if delta < 0 and balance < 0 and not allow_negative:
            raise OperationError(
                f"«{row.product}»: в «{location}» есть {fmt(row.qty)} "
                f"{row.product.get_unit_display()}, а нужно {fmt(-delta)}."
            )
        row.qty = balance
        row.updated_at = now
        journal.append(
            Movement(
                location=location,
                product_id=pk,
                kind=kind,
                delta=delta,
                balance=balance,
                doc_id=doc_id,
                user=user,
                happened_at=happened_at or now,
            )
        )
    Stock.objects.bulk_update(rows.values(), ["qty", "updated_at"])
    Movement.objects.bulk_create(journal)
    stock_moved.send(sender=Location, location=location)


def require_access(user, location: Location):
    if not can_act_for(user, location):
        raise OperationError(f"Нет доступа к «{location}».")
    if not location.is_active:
        raise OperationError(f"«{location}» закрыт.")


# --- Приход -----------------------------------------------------------------


@transaction.atomic
def create_receipt(user, warehouse: Location, raw_lines, *, supplier=None, comment="", uuid=None) -> Receipt:
    require_access(user, warehouse)
    if not warehouse.is_warehouse:
        raise OperationError("Приход оформляется на склад.")
    if supplier and supplier.company_id != user.company_id:
        raise OperationError("Поставщик не найден.")
    lines = parse_lines(user.company_id, raw_lines, with_cost=True)
    receipt = Receipt.objects.create(
        company_id=user.company_id,
        warehouse=warehouse,
        supplier=supplier,
        number=next_number(user.company_id, "receipt"),
        comment=comment.strip()[:300],
        uuid=uuid,
        created_by=user,
    )
    ReceiptItem.objects.bulk_create(
        [ReceiptItem(receipt=receipt, product=x.product, qty=x.qty, cost=x.cost) for x in lines]
    )
    move(
        warehouse,
        {x.product.pk: x.qty for x in lines},
        Movement.Kind.RECEIPT,
        doc_id=receipt.pk,
        user=user,
    )
    for line in sorted(lines, key=lambda x: x.product.pk):
        if line.cost and line.cost != line.product.cost_price:
            # Закупочная цена на кассу не уходит, updated_at трогать незачем.
            Product.objects.filter(pk=line.product.pk).update(cost_price=line.cost)
    return receipt


@transaction.atomic
def cancel_receipt(user, receipt_id: int) -> Receipt:
    receipt = Receipt.objects.select_for_update().get(pk=receipt_id, company_id=user.company_id)
    require_access(user, receipt.warehouse)
    if receipt.canceled_at:
        raise OperationError("Приход уже отменён.")
    deltas = {item.product_id: -item.qty for item in receipt.items.all()}
    move(receipt.warehouse, deltas, Movement.Kind.RECEIPT_CANCEL, doc_id=receipt.pk, user=user)
    receipt.canceled_at = timezone.now()
    receipt.save(update_fields=["canceled_at"])
    return receipt


# --- Заявки и перемещения ----------------------------------------------------


def check_route(source: Location, target: Location):
    if source.company_id != target.company_id:
        raise OperationError("Склад и магазин из разных компаний.")
    if source.pk == target.pk:
        raise OperationError("Отправитель и получатель совпадают.")
    for place in (source, target):
        if not place.is_active:
            raise OperationError(f"«{place}» закрыт.")
    if source.is_store and target.is_store:
        raise OperationError("Между магазинами товар перемещается через склад.")
    if source.is_warehouse and target.is_warehouse:
        return
    store, warehouse = (source, target) if source.is_store else (target, source)
    if not store.warehouses.filter(pk=warehouse.pk).exists():
        raise OperationError(f"Магазин «{store}» не подключён к складу «{warehouse}».")


@transaction.atomic
def request_transfer(user, store: Location, warehouse: Location, raw_lines, *, comment="", uuid=None):
    """Магазин заказывает товар со склада. Остатки пока не меняются."""
    require_access(user, store)
    if not store.is_store or not warehouse.is_warehouse:
        raise OperationError("Заявку магазин отправляет на склад.")
    check_route(warehouse, store)
    lines = parse_lines(user.company_id, raw_lines)
    transfer = Transfer.objects.create(
        company_id=user.company_id,
        number=next_number(user.company_id, "transfer"),
        uuid=uuid,
        source=warehouse,
        target=store,
        status=Transfer.Status.REQUESTED,
        comment=comment.strip()[:300],
        created_by=user,
    )
    TransferItem.objects.bulk_create(
        [TransferItem(transfer=transfer, product=x.product, requested_qty=x.qty) for x in lines]
    )
    return transfer


@transaction.atomic
def create_shipment(user, source: Location, target: Location, raw_lines, *, comment=""):
    """Отгрузка без заявки: склад в магазин, магазин обратно на склад, склад на склад."""
    require_access(user, source)
    check_route(source, target)
    lines = parse_lines(user.company_id, raw_lines)
    transfer = Transfer.objects.create(
        company_id=user.company_id,
        number=next_number(user.company_id, "transfer"),
        source=source,
        target=target,
        status=Transfer.Status.SHIPPED,
        comment=comment.strip()[:300],
        created_by=user,
        shipped_by=user,
        shipped_at=timezone.now(),
    )
    TransferItem.objects.bulk_create(
        [TransferItem(transfer=transfer, product=x.product, shipped_qty=x.qty) for x in lines]
    )
    move(
        source,
        {x.product.pk: -x.qty for x in lines},
        Movement.Kind.SHIP,
        doc_id=transfer.pk,
        user=user,
    )
    return transfer


def _locked_transfer(user, transfer_id) -> Transfer:
    try:
        return (
            Transfer.objects.select_for_update(of=("self",))
            .select_related("source", "target")
            .get(pk=transfer_id, company_id=user.company_id)
        )
    except Transfer.DoesNotExist:
        raise OperationError("Документ не найден.") from None


def _quantities(items, quantities: dict | None, default_field: str) -> dict[int, Decimal]:
    """quantities: {item_id: количество}. Чего нет в словаре, берётся из документа."""
    given = {str(key): value for key, value in (quantities or {}).items()}
    if set(given) - {str(item.pk) for item in items}:
        raise OperationError("В документе нет такой строки.")
    return {
        item.pk: parse_qty(given.get(str(item.pk), getattr(item, default_field)), item.product, allow_zero=True)
        for item in items
    }


@transaction.atomic
def ship_transfer(user, transfer_id, quantities=None) -> Transfer:
    transfer = _locked_transfer(user, transfer_id)
    require_access(user, transfer.source)
    if transfer.status != Transfer.Status.REQUESTED:
        raise OperationError(f"Заявку уже обработали: {transfer.get_status_display().lower()}.")
    items = list(transfer.items.select_related("product"))
    shipped = _quantities(items, quantities, "requested_qty")
    if not any(shipped.values()):
        raise OperationError("Нечего отгружать. Если товара нет, отклоните заявку.")
    for item in items:
        item.shipped_qty = shipped[item.pk]
    TransferItem.objects.bulk_update(items, ["shipped_qty"])
    move(
        transfer.source,
        {item.product_id: -item.shipped_qty for item in items},
        Movement.Kind.SHIP,
        doc_id=transfer.pk,
        user=user,
    )
    transfer.status = Transfer.Status.SHIPPED
    transfer.shipped_by = user
    transfer.shipped_at = timezone.now()
    transfer.save()
    return transfer


@transaction.atomic
def receive_transfer(user, transfer_id, quantities=None) -> Transfer:
    transfer = _locked_transfer(user, transfer_id)
    require_access(user, transfer.target)
    if transfer.status != Transfer.Status.SHIPPED:
        raise OperationError(f"Принять нельзя: {transfer.get_status_display().lower()}.")
    items = list(transfer.items.select_related("product"))
    received = _quantities(items, quantities, "shipped_qty")
    for item in items:
        if received[item.pk] > item.shipped_qty:
            raise OperationError(f"«{item.product}»: отгружено {fmt(item.shipped_qty)}, принять больше нельзя.")
        item.received_qty = received[item.pk]
    TransferItem.objects.bulk_update(items, ["received_qty"])
    move(
        transfer.target,
        {item.product_id: item.received_qty for item in items},
        Movement.Kind.ARRIVE,
        doc_id=transfer.pk,
        user=user,
    )
    transfer.status = Transfer.Status.RECEIVED
    transfer.received_by = user
    transfer.received_at = timezone.now()
    transfer.save()
    return transfer


@transaction.atomic
def reject_transfer(user, transfer_id, reason="") -> Transfer:
    """Склад отказывается отгружать заявку."""
    transfer = _locked_transfer(user, transfer_id)
    require_access(user, transfer.source)
    if transfer.status != Transfer.Status.REQUESTED:
        raise OperationError("Отклонить можно только заявку, которую ещё не отгрузили.")
    transfer.status = Transfer.Status.REJECTED
    transfer.reject_reason = reason.strip()[:300]
    transfer.save()
    return transfer


@transaction.atomic
def cancel_transfer(user, transfer_id) -> Transfer:
    """Заявку отменяет получатель, отгрузку в пути отменяет отправитель."""
    transfer = _locked_transfer(user, transfer_id)
    if transfer.status == Transfer.Status.REQUESTED:
        require_access(user, transfer.target)
    elif transfer.status == Transfer.Status.SHIPPED:
        require_access(user, transfer.source)
        move(
            transfer.source,
            {item.product_id: item.shipped_qty for item in transfer.items.all()},
            Movement.Kind.SHIP_CANCEL,
            doc_id=transfer.pk,
            user=user,
        )
    else:
        raise OperationError(f"Отменить нельзя: {transfer.get_status_display().lower()}.")
    transfer.status = Transfer.Status.CANCELED
    transfer.save()
    return transfer


# --- Списание и инвентаризация -----------------------------------------------


@transaction.atomic
def create_adjustment(user, location: Location, kind: str, raw_lines, *, reason="") -> Adjustment:
    """Списание: qty сколько списать. Инвентаризация: qty сколько насчитали."""
    require_access(user, location)
    is_count = kind == Adjustment.Kind.COUNT
    if not is_count and not reason.strip():
        raise OperationError("Укажите причину списания.")
    lines = parse_lines(user.company_id, raw_lines, allow_zero=is_count)
    adjustment = Adjustment.objects.create(
        company_id=user.company_id,
        number=next_number(user.company_id, "adjustment"),
        kind=kind,
        location=location,
        reason=reason.strip()[:300],
        created_by=user,
    )
    rows = lock_stock(location, [x.product.pk for x in lines])
    items = []
    for line in lines:
        before = rows[line.product.pk].qty
        delta = line.qty - before if is_count else -line.qty
        items.append(AdjustmentItem(adjustment=adjustment, product=line.product, before=before, delta=delta))
    AdjustmentItem.objects.bulk_create(items)
    move(
        location,
        {item.product_id: item.delta for item in items},
        Movement.Kind.COUNT if is_count else Movement.Kind.WRITEOFF,
        doc_id=adjustment.pk,
        user=user,
        allow_negative=is_count,
    )
    return adjustment

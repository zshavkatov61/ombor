"""Отчёты: сколько пришло, сколько ушло в магазины, сколько осталось и продано."""

from collections import defaultdict
from dataclasses import dataclass, field
from datetime import date, datetime, time, timedelta
from decimal import Decimal

from django.db.models import Case, Count, DecimalField, F, Q, Sum, Value, When
from django.db.models.functions import Coalesce, TruncDate
from django.utils import timezone

from sales.models import Sale, SaleItem

from .models import Movement, Stock, Transfer, TransferItem

ZERO = Decimal("0")
MONEY = DecimalField(max_digits=20, decimal_places=2)
QTY = DecimalField(max_digits=20, decimal_places=3)


@dataclass(frozen=True)
class Period:
    """Дни включительно, по ташкентскому времени."""

    first: date
    last: date

    @property
    def start(self):
        return timezone.make_aware(datetime.combine(self.first, time.min))

    @property
    def end(self):
        return timezone.make_aware(datetime.combine(self.last + timedelta(days=1), time.min))

    @property
    def days(self):
        return (self.last - self.first).days + 1

    @classmethod
    def last_days(cls, days: int):
        today = timezone.localdate()
        return cls(today - timedelta(days=days - 1), today)


def signed(expression, output_field, prefix=""):
    """Возвраты вычитаются из продаж."""
    return Sum(
        Case(
            When(**{f"{prefix}kind": Sale.Kind.RETURN}, then=-1 * expression),
            default=expression,
            output_field=output_field,
        )
    )


def sales_total(stores, period: Period) -> dict:
    sales = Sale.objects.filter(store__in=stores, sold_at__gte=period.start, sold_at__lt=period.end)
    result = sales.aggregate(
        revenue=Coalesce(signed(F("total"), MONEY), Value(ZERO), output_field=MONEY),
        receipts=Count("id", filter=Q(kind=Sale.Kind.SALE)),
        returns=Coalesce(Sum("total", filter=Q(kind=Sale.Kind.RETURN)), Value(ZERO), output_field=MONEY),
    )
    cost = SaleItem.objects.filter(sale__in=sales).aggregate(
        value=Coalesce(signed(F("cost") * F("qty"), MONEY, "sale__"), Value(ZERO), output_field=MONEY)
    )["value"]
    result["profit"] = result["revenue"] - cost
    return result


def sales_by_day(stores, period: Period) -> list[dict]:
    rows = dict(
        Sale.objects.filter(store__in=stores, sold_at__gte=period.start, sold_at__lt=period.end)
        .annotate(day=TruncDate("sold_at"))
        .values("day")
        .annotate(revenue=signed(F("total"), MONEY))
        .values_list("day", "revenue")
    )
    days = [period.first + timedelta(days=i) for i in range(period.days)]
    peak = max(rows.values(), default=ZERO)
    return [
        {
            "day": day,
            "revenue": rows.get(day, ZERO),
            # Высота столбика. День, когда возвратов больше продаж, столбика не имеет.
            "percent": int(max(rows.get(day, ZERO), ZERO) * 100 / peak) if peak > 0 else 0,
        }
        for day in days
    ]


def sales_by_store(stores, period: Period) -> dict[int, Decimal]:
    return dict(
        Sale.objects.filter(store__in=stores, sold_at__gte=period.start, sold_at__lt=period.end)
        .values("store")
        .annotate(revenue=signed(F("total"), MONEY))
        .values_list("store", "revenue")
    )


def top_products(stores, period: Period, limit=10):
    return (
        SaleItem.objects.filter(sale__store__in=stores, sale__sold_at__gte=period.start, sale__sold_at__lt=period.end)
        .values("product_id", "product__name", "product__unit")
        .annotate(qty=signed(F("qty"), QTY, "sale__"), revenue=signed(F("total"), MONEY, "sale__"))
        .order_by("-revenue")[:limit]
    )


@dataclass
class GoodsRow:
    product: object
    received: Decimal = ZERO
    shipped: Decimal = ZERO
    in_warehouses: Decimal = ZERO
    in_transit: Decimal = ZERO
    in_stores: Decimal = ZERO
    sold: dict = field(default_factory=dict)
    revenue: Decimal = ZERO


def goods_flow(products, warehouses, stores, period: Period) -> list[GoodsRow]:
    """Путь каждого товара: приход, отгрузка в магазины, остатки сейчас, продажи.

    received и shipped считаются за период, остатки показаны на текущий момент.
    """
    products = list(products)
    ids = [p.pk for p in products]

    def by_product(qs, expression, key="product_id"):
        return dict(qs.values(key).annotate(value=expression).values_list(key, "value"))

    received = by_product(
        Movement.objects.filter(
            location__in=warehouses,
            product__in=ids,
            kind__in=[Movement.Kind.RECEIPT, Movement.Kind.RECEIPT_CANCEL],
            happened_at__gte=period.start,
            happened_at__lt=period.end,
        ),
        Sum("delta"),
    )
    moving = TransferItem.objects.filter(product__in=ids, transfer__source__in=warehouses, transfer__target__in=stores)
    shipped = by_product(
        moving.filter(
            transfer__status__in=[Transfer.Status.SHIPPED, Transfer.Status.RECEIVED],
            transfer__shipped_at__gte=period.start,
            transfer__shipped_at__lt=period.end,
        ),
        Sum("shipped_qty"),
    )
    in_transit = by_product(moving.filter(transfer__status=Transfer.Status.SHIPPED), Sum("shipped_qty"))
    stock = Stock.objects.filter(product__in=ids)
    in_warehouses = by_product(stock.filter(location__in=warehouses), Sum("qty"))
    in_stores = by_product(stock.filter(location__in=stores), Sum("qty"))

    def sold_between(p: Period):
        return SaleItem.objects.filter(
            product__in=ids,
            sale__store__in=stores,
            sale__sold_at__gte=p.start,
            sale__sold_at__lt=p.end,
        )

    sold = defaultdict(dict)
    for name, p in {
        "day": Period.last_days(1),
        "week": Period.last_days(7),
        "month": Period.last_days(30),
        "period": period,
    }.items():
        for pk, qty in by_product(sold_between(p), signed(F("qty"), QTY, "sale__")).items():
            sold[pk][name] = qty
    revenue = by_product(sold_between(period), signed(F("total"), MONEY, "sale__"))

    return [
        GoodsRow(
            product=p,
            received=received.get(p.pk, ZERO),
            shipped=shipped.get(p.pk) or ZERO,
            in_warehouses=in_warehouses.get(p.pk, ZERO),
            in_transit=in_transit.get(p.pk) or ZERO,
            in_stores=in_stores.get(p.pk, ZERO),
            sold={k: sold[p.pk].get(k, ZERO) for k in ("day", "week", "month", "period")},
            revenue=revenue.get(p.pk, ZERO),
        )
        for p in products
    ]

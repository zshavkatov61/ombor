import unittest
import uuid
from decimal import Decimal
from types import SimpleNamespace

from django.db import connection
from django.utils import timezone

from catalog.models import Barcode, Product
from companies.models import Company, Device, Location
from stock import services
from stock.models import Movement, Stock
from users.models import User

D = Decimal

# Блокировки строк (select_for_update) есть только в Postgres; sqlite из тестовых настроек
# шаблона их не проверит. Прогон на Postgres: `make dev test-pg`.
needs_postgres = unittest.skipUnless(connection.vendor == "postgresql", "нужен Postgres: make dev test-pg")


def make_world(prefix="a"):
    """Компания с двумя складами и двумя магазинами. Магазин 1 подключён только к складу 1."""

    w = SimpleNamespace()
    w.company = Company.objects.create(name=f"Компания {prefix}")
    w.wh1, w.wh2 = (Location.objects.create(company=w.company, kind="warehouse", name=f"Склад {n}") for n in (1, 2))
    w.shop1, w.shop2 = (Location.objects.create(company=w.company, kind="store", name=f"Магазин {n}") for n in (1, 2))
    w.shop1.warehouses.add(w.wh1)
    w.shop2.warehouses.add(w.wh1, w.wh2)

    def user(name, role, location=None):
        return User.objects.create_user(
            f"{prefix}_{name}", password="Parol-2026", company=w.company, role=role, location=location
        )

    w.boss = user("boss", "company")
    w.wh1_user = user("wh1", "warehouse", w.wh1)
    w.wh2_user = user("wh2", "warehouse", w.wh2)
    w.shop1_user = user("shop1", "store", w.shop1)
    w.shop2_user = user("shop2", "store", w.shop2)
    w.tea = Product.objects.create(company=w.company, name="Чай", unit="pcs", sale_price=D("15000"))
    w.sugar = Product.objects.create(company=w.company, name="Сахар", unit="kg", sale_price=D("12000"))
    Barcode.objects.create(company=w.company, product=w.tea, code="4780000000017")
    w.device = Device.objects.create(uuid=uuid.uuid4(), location=w.shop1, name="Касса 1")
    return w


def qty(location, product):
    row = Stock.objects.filter(location=location, product=product).first()
    return row.qty if row else D("0")


def journal_matches_stock():
    """Главный инвариант: сумма журнала по каждому месту и товару равна остатку."""
    from django.db.models import Sum

    ledger = {
        (m["location"], m["product"]): m["s"]
        for m in Movement.objects.order_by().values("location", "product").annotate(s=Sum("delta"))
    }
    return all(ledger.get((s.location_id, s.product_id), 0) == s.qty for s in Stock.objects.all())


def line(product, amount, cost=None):
    row = {"product": product.pk, "qty": str(amount)}
    if cost is not None:
        row["cost"] = str(cost)
    return row


def fill(w, tea=100, sugar="50.5"):
    return services.create_receipt(w.wh1_user, w.wh1, [line(w.tea, tea, 10000), line(w.sugar, sugar, 9000)])


def shift_data(**extra):
    return {
        "uuid": str(uuid.uuid4()),
        "number": 1,
        "opened_at": timezone.now().isoformat(),
        "opening_cash": "0",
        **extra,
    }


def sale_data(shift, product, amount, price, **extra):
    total = (D(str(amount)) * D(str(price))).quantize(D("0.01"))
    return {
        "uuid": str(uuid.uuid4()),
        "shift": shift["uuid"],
        "kind": "sale",
        "number": 1,
        "sold_at": timezone.now().isoformat(),
        "total": str(total),
        "paid_cash": str(total),
        "paid_card": "0",
        "items": [{"product": product.pk, "qty": str(amount), "price": str(price), "total": str(total)}],
        **extra,
    }

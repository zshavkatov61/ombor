"""Демо-компания для разработки: python manage.py seed_demo"""

import random
import uuid
from datetime import timedelta
from decimal import Decimal

from django.conf import settings
from django.core.management.base import BaseCommand, CommandError
from django.db import transaction
from django.utils import timezone

from catalog.models import Barcode, Category, Product
from companies.models import Company, Device, Location
from sales.services import save_sale, save_shift
from stock import services
from stock.models import Supplier
from users.models import User

PASSWORD = "Demo-2026"
GOODS = [
    ("Бакалея", "Рис лазер", "kg", 18000, 22000),
    ("Бакалея", "Сахар", "kg", 11500, 13500),
    ("Бакалея", "Мука высший сорт, 5 кг", "pcs", 31000, 38000),
    ("Бакалея", "Масло подсолнечное, 1 л", "pcs", 17500, 21000),
    ("Чай и кофе", "Чай зелёный №95, 100 г", "pcs", 9000, 13000),
    ("Чай и кофе", "Чай чёрный, 250 г", "pcs", 21000, 28000),
    ("Чай и кофе", "Кофе растворимый, 95 г", "pcs", 42000, 54000),
    ("Напитки", "Вода без газа, 1,5 л", "pcs", 2500, 4000),
    ("Напитки", "Сок яблочный, 1 л", "pcs", 11000, 15000),
    ("Молочное", "Молоко 3,2%, 1 л", "pcs", 10500, 13500),
    ("Молочное", "Сыр голландский", "kg", 78000, 96000),
    ("Для дома", "Мыло хозяйственное", "pcs", 4500, 7000),
    ("Для дома", "Порошок стиральный, 3 кг", "pcs", 48000, 62000),
    ("Для дома", "Салфетки бумажные, 100 шт", "pack", 5000, 8000),
]


class Command(BaseCommand):
    help = "Создаёт демо-компанию со складами, магазинами и продажами за 30 дней."

    @transaction.atomic
    def handle(self, **options):
        if not settings.DEBUG:
            raise CommandError("Пароли демо-компании известны всем, поэтому только при ENVIRONMENT=dev.")
        if User.objects.filter(username="demo_boss").exists():
            raise CommandError("Демо-компания уже есть.")
        rnd = random.Random(7)
        company = Company.objects.create(name="Демо Савдо", phone="+998 90 000 00 00")

        def place(kind, name, address):
            return Location.objects.create(company=company, kind=kind, name=name, address=address)

        main, north = place("warehouse", "Главный склад", "Сергели"), place("warehouse", "Склад Юнусабад", "Юнусабад")
        shops = [
            place("store", "Магазин Чиланзар", "Чиланзар, 9 квартал"),
            place("store", "Магазин Чорсу", "Чорсу"),
            place("store", "Магазин Юнусабад", "Юнусабад, 4 квартал"),
        ]
        shops[0].warehouses.set([main])
        shops[1].warehouses.set([main, north])
        shops[2].warehouses.set([north])

        def user(username, role, location=None, name=""):
            return User.objects.create_user(
                username, password=PASSWORD, company=company, role=role, location=location, name=name
            )

        boss = user("demo_boss", "company", name="Директор")
        user("demo_sklad", "warehouse", main, "Кладовщик")
        user("demo_sklad2", "warehouse", north, "Кладовщик")
        sellers = [user(f"demo_shop{i}", "store", shop, "Кассир") for i, shop in enumerate(shops, 1)]

        products = []
        for i, (category, name, unit, cost, price) in enumerate(GOODS, 1):
            product = Product.objects.create(
                company=company,
                name=name,
                unit=unit,
                sku=f"D-{i:03}",
                cost_price=cost,
                sale_price=price,
                min_stock=10,
                category=Category.objects.get_or_create(company=company, name=category)[0],
            )
            # Префикс 2 отведён для внутренних кодов магазина.
            body = f"20000000{i:04}"
            check = -sum(int(c) * (3 if n % 2 else 1) for n, c in enumerate(body)) % 10
            Barcode.objects.create(company=company, product=product, code=f"{body}{check}")
            products.append(product)

        supplier = Supplier.objects.create(company=company, name="Оптовый поставщик")
        for warehouse in (main, north):
            services.create_receipt(
                boss,
                warehouse,
                [{"product": p.pk, "qty": rnd.randrange(400, 700), "cost": p.cost_price} for p in products],
                supplier=supplier,
            )
        for shop, seller in zip(shops, sellers, strict=True):
            source = shop.warehouses.order_by("pk")[0]
            sent = services.create_shipment(
                boss, source, shop, [{"product": p.pk, "qty": rnd.randrange(90, 170)} for p in products]
            )
            services.receive_transfer(seller, sent.pk)

        now = timezone.now()
        for shop, seller in zip(shops, sellers, strict=True):
            device = Device.objects.create(uuid=uuid.uuid4(), location=shop, name="Касса 1", last_seen=now)
            number = 0
            for back in range(29, -1, -1):
                day = now - timedelta(days=back)
                shift = {
                    "uuid": str(uuid.uuid4()),
                    "number": 30 - back,
                    "opened_at": (day - timedelta(hours=3)).isoformat(),
                }
                save_shift(device, seller, shift)
                for n in range(rnd.randrange(3, 9)):
                    number += 1
                    items = []
                    for p in rnd.sample(products, rnd.randrange(1, 4)):
                        qty = Decimal(rnd.randrange(300, 2500)) / 1000 if p.unit == "kg" else rnd.randrange(1, 4)
                        total = (Decimal(p.sale_price) * qty).quantize(Decimal("1"))
                        total = min(total, (Decimal(p.sale_price) * qty).quantize(Decimal("0.01")))
                        items.append(
                            {"product": p.pk, "qty": str(qty), "price": str(p.sale_price), "total": str(total)}
                        )
                    total = sum(Decimal(i["total"]) for i in items)
                    cash = total if rnd.random() < 0.6 else 0
                    save_sale(
                        device,
                        seller,
                        {
                            "uuid": str(uuid.uuid4()),
                            "shift": shift["uuid"],
                            "kind": "sale",
                            "number": number,
                            "sold_at": (day - timedelta(minutes=15 * n)).isoformat(),
                            "total": str(total),
                            "paid_cash": str(cash),
                            "paid_card": str(total - cash),
                            "items": items,
                        },
                    )

        def lines(*pairs):
            return [{"product": products[i].pk, "qty": q} for i, q in pairs]

        services.request_transfer(sellers[0], shops[0], main, lines((4, 40), (7, 120), (9, 60)), comment="К выходным")
        services.request_transfer(sellers[1], shops[1], north, lines((0, 25), (12, 15)))
        on_way = services.request_transfer(sellers[2], shops[2], north, lines((3, 48), (8, 36)))
        services.ship_transfer(boss, on_way.pk)
        services.create_adjustment(sellers[0], shops[0], "count", lines((6, 4), (10, 3)), reason="Пересчёт полок")
        self.stdout.write(f"Готово. Входы: demo_boss, demo_sklad, demo_sklad2, demo_shop1..3. Пароль: {PASSWORD}")

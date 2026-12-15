import threading
import uuid
from datetime import timedelta

from django.core.cache import cache
from django.db import connection
from django.test import TestCase, TransactionTestCase
from django.utils import timezone

from rest_framework.test import APIClient

from catalog.models import Product
from sales.models import Sale
from sales.services import save_sale, save_shift
from stock import reports, services
from stock.models import Transfer

from .base import D, fill, journal_matches_stock, line, make_world, needs_postgres, qty, sale_data, shift_data


class KassaApi(TestCase):
    def setUp(self):
        cache.clear()
        self.w = make_world()
        self.client = APIClient()

    def login(self, username="a_shop1", password="Parol-2026", device=None):
        return self.client.post(
            "/api/v1/login",
            {
                "username": username,
                "password": password,
                "device_uuid": str(device or self.w.device.uuid),
                "device_name": "Касса у входа",
            },
            format="json",
        )

    def enter(self):
        response = self.login()
        self.assertEqual(response.status_code, 200, response.content)
        self.client.credentials(HTTP_AUTHORIZATION="Token " + response.json()["token"])

    def post(self, url, data):
        return self.client.post("/api/v1/" + url, data, format="json")

    def test_login_rules(self):
        self.assertEqual(self.login(password="wrong").status_code, 401)
        self.assertEqual(self.login("a_boss", device=uuid.uuid4()).status_code, 403)
        # Склад входит в ту же программу, она откроется в режиме склада.
        self.assertEqual(self.login("a_wh1", device=uuid.uuid4()).json()["role"], "warehouse")
        self.assertEqual(self.login("a_wh1").status_code, 403)  # касса магазина остаётся за магазином
        self.assertEqual(self.login("a_shop2").status_code, 403)
        self.assertEqual(self.login().status_code, 200)

    def test_bruteforce_is_limited(self):
        for _ in range(10):
            self.assertEqual(self.login(password="wrong").status_code, 401)
        self.assertEqual(self.login().status_code, 429)

    def test_disabled_device_loses_access(self):
        self.enter()
        self.assertEqual(self.client.get("/api/v1/stock").status_code, 200)
        self.w.device.is_active = False
        self.w.device.save()
        self.assertEqual(self.client.get("/api/v1/stock").status_code, 401)

    def test_no_token_no_data(self):
        for url in ("catalog", "stock", "transfers"):
            self.assertEqual(self.client.get("/api/v1/" + url).status_code, 401)

    def test_catalog_is_incremental_and_isolated(self):
        make_world("b")
        self.enter()
        old = timezone.now() - timedelta(hours=1)
        Product.objects.update(updated_at=old)
        first = self.client.get("/api/v1/catalog").json()
        self.assertEqual({p["name"] for p in first["products"]}, {"Чай", "Сахар"})
        self.assertEqual(len(first["products"]), 2)
        again = self.client.get("/api/v1/catalog", {"cursor": first["cursor"]}).json()
        self.assertEqual(again["products"], [])
        self.assertEqual(again["cursor"], first["cursor"])
        self.w.tea.sale_price = D("16000")
        self.w.tea.save()
        changed = self.client.get("/api/v1/catalog", {"cursor": again["cursor"]}).json()
        self.assertEqual([(p["name"], p["price"]) for p in changed["products"]], [("Чай", "16000.00")])

    def test_stock_shows_only_linked_warehouses(self):
        fill(self.w)
        self.enter()
        data = self.client.get("/api/v1/stock").json()
        self.assertEqual([w["name"] for w in data["warehouses"]], ["Склад 1"])
        self.assertEqual(data["warehouses"][0]["stock"][str(self.w.tea.pk)], "100.000")

    def test_order_from_kassa_and_receive(self):
        w = self.w
        fill(w)
        self.enter()
        order = {"uuid": str(uuid.uuid4()), "warehouse": w.wh1.pk, "items": [line(w.tea, 12)]}
        first, repeat = self.post("transfers", order), self.post("transfers", order)
        self.assertEqual((first.status_code, repeat.status_code), (201, 200))
        self.assertEqual(Transfer.objects.count(), 1)
        self.assertEqual(
            self.post("transfers", {**order, "uuid": str(uuid.uuid4()), "warehouse": w.wh2.pk}).status_code, 400
        )
        pk = first.json()["id"]
        services.ship_transfer(w.wh1_user, pk)
        done = self.post(f"transfers/{pk}/receive", {"quantities": {}})
        self.assertEqual(done.json()["status"], "received")
        self.assertEqual(qty(w.shop1, w.tea), 12)

    def test_sales_sync_is_idempotent(self):
        w = self.w
        self.enter()
        shift = shift_data()
        sale = sale_data(shift, w.sugar, "1.250", "12000")
        for _ in range(3):
            result = self.post("sync", {"shifts": [shift], "sales": [sale]}).json()
            self.assertEqual(result["sales"], {sale["uuid"]: None})
        self.assertEqual(Sale.objects.count(), 1)
        self.assertEqual(qty(w.shop1, w.sugar), D("-1.25"))
        self.assertTrue(journal_matches_stock())

    def test_one_bad_receipt_does_not_block_others(self):
        w, shift = self.w, shift_data()
        self.enter()
        good = sale_data(shift, w.tea, 1, 15000)
        bad = sale_data(shift, w.tea, 1, 15000, total="1")
        result = self.post("sync", {"shifts": [shift], "sales": [bad, good]}).json()["sales"]
        self.assertIsNone(result[good["uuid"]])
        self.assertIn("Итог", result[bad["uuid"]])

    def test_returns_are_limited_by_receipt(self):
        w, shift = self.w, shift_data()
        self.enter()
        sale = sale_data(shift, w.tea, 3, 15000)
        back = sale_data(shift, w.tea, 2, 15000, kind="return", origin=sale["uuid"])
        extra = sale_data(shift, w.tea, 2, 15000, kind="return", origin=sale["uuid"])
        result = self.post("sync", {"shifts": [shift], "sales": [sale, back, extra]}).json()["sales"]
        self.assertIsNone(result[back["uuid"]])
        self.assertIn("можно вернуть меньше", result[extra["uuid"]])
        self.assertEqual(qty(w.shop1, w.tea), -1)
        total = reports.sales_total([w.shop1], reports.Period.last_days(1))
        self.assertEqual((total["revenue"], total["receipts"]), (15000, 1))

    def test_future_clock_is_clamped(self):
        w, shift = self.w, shift_data()
        self.enter()
        sale = sale_data(shift, w.tea, 1, 15000)
        sale["sold_at"] = (timezone.now() + timedelta(days=400)).isoformat()
        self.post("sync", {"shifts": [shift], "sales": [sale]})
        self.assertLess(Sale.objects.get().sold_at, timezone.now() + timedelta(minutes=2))

    def test_goods_flow_report(self):
        w, shift = self.w, shift_data()
        fill(w)
        arrived = services.create_shipment(w.wh1_user, w.wh1, w.shop1, [line(w.tea, 20)])
        services.receive_transfer(w.shop1_user, arrived.pk)
        services.create_shipment(w.wh1_user, w.wh1, w.shop2, [line(w.tea, 5)])
        save_shift(w.device, w.shop1_user, shift)
        save_sale(w.device, w.shop1_user, sale_data(shift, w.tea, 4, 15000))
        old = sale_data(shift, w.tea, 1, 15000, sold_at=(timezone.now() - timedelta(days=10)).isoformat())
        save_sale(w.device, w.shop1_user, old)
        row = reports.goods_flow([w.tea], [w.wh1, w.wh2], [w.shop1, w.shop2], reports.Period.last_days(7))[0]
        self.assertEqual(
            (row.received, row.shipped, row.in_warehouses, row.in_transit, row.in_stores),
            (100, 25, 75, 5, 15),
        )
        self.assertEqual((row.sold["day"], row.sold["week"], row.sold["month"]), (4, 4, 5))


@needs_postgres
class SameReceiptTwice(TransactionTestCase):
    def test_parallel_retries_make_one_sale(self):
        w, shift = make_world(), shift_data()
        save_shift(w.device, w.shop1_user, shift)
        sale, errors = sale_data(shift, w.tea, 1, 15000), []
        barrier = threading.Barrier(5)

        def send():
            barrier.wait()
            try:
                save_sale(w.device, w.shop1_user, sale)
            except Exception as e:
                errors.append(e)
            finally:
                connection.close()

        threads = [threading.Thread(target=send) for _ in range(5)]
        [t.start() for t in threads]
        [t.join() for t in threads]
        self.assertEqual((errors, Sale.objects.count(), qty(w.shop1, w.tea)), ([], 1, -1))

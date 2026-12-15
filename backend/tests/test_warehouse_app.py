"""Программа Ombor на складе: тот же вход, приход со сканера, быстрый новый товар."""

import uuid

from django.core.cache import cache
from django.test import TestCase

from rest_framework.test import APIClient

from catalog.models import Barcode, Product
from companies.models import Device
from stock.models import Receipt, Supplier

from .base import D, make_world, qty


class WarehouseApp(TestCase):
    def setUp(self):
        cache.clear()
        self.w = make_world()
        self.computer = uuid.uuid4()

    def enter(self, username="a_wh1", device=None):
        client = APIClient()
        answer = client.post(
            "/api/v1/login",
            {"username": username, "password": "Parol-2026", "device_uuid": str(device or self.computer)},
            format="json",
        )
        if answer.status_code == 200:
            client.credentials(HTTP_AUTHORIZATION="Token " + answer.json()["token"])
        return client, answer

    def receipt(self, client, items, doc=None, supplier="ООО Поставщик"):
        return client.post(
            "/api/v1/receipts",
            {"uuid": str(doc or uuid.uuid4()), "supplier": supplier, "items": items},
            format="json",
        )

    def test_warehouse_enters_the_same_program(self):
        _, answer = self.enter()
        self.assertEqual(answer.status_code, 200, answer.content)
        data = answer.json()
        self.assertEqual(
            (data["role"], data["place"]["name"], data["place"]["kind"]), ("warehouse", "Склад 1", "warehouse")
        )
        device = Device.objects.get(uuid=self.computer)
        self.assertEqual((device.location, device.name), (self.w.wh1, "Склад"))

    def test_company_account_and_foreign_place_are_refused(self):
        _, answer = self.enter("a_boss")
        self.assertEqual(answer.status_code, 403)
        self.enter("a_wh1")
        _, answer = self.enter("a_shop1")  # тот же компьютер, но уже привязан к складу
        self.assertEqual(answer.status_code, 403)
        self.assertIn("Склад 1", answer.json()["error"])

    def test_each_place_gets_only_its_own_requests(self):
        warehouse, _ = self.enter()
        store, _ = self.enter("a_shop1", device=self.w.device.uuid)
        for path in ("sync", "transfers"):
            self.assertEqual(warehouse.post(f"/api/v1/{path}", {}, format="json").status_code, 403, path)
        for path in ("receipts", "products"):
            self.assertEqual(store.post(f"/api/v1/{path}", {}, format="json").status_code, 403, path)
        self.assertEqual(store.get("/api/v1/suppliers").status_code, 403)
        stock = warehouse.get("/api/v1/stock").json()
        self.assertEqual((stock["own"], stock["warehouses"]), ({}, []))

    def test_scanned_receipt_adds_stock_once(self):
        w = self.w
        w.tea.cost_price = D("9000")
        w.tea.save()
        client, _ = self.enter()
        doc = uuid.uuid4()
        items = [{"product": w.tea.pk, "qty": "12"}, {"product": w.sugar.pk, "qty": "2.5", "cost": "8000"}]
        answer = self.receipt(client, items, doc)
        self.assertEqual(answer.status_code, 201, answer.content)
        self.assertEqual((answer.json()["lines"], answer.json()["supplier"]), (2, "ООО Поставщик"))
        again = self.receipt(client, items, doc)  # касса отправила повторно после обрыва связи
        self.assertEqual(again.status_code, 200)
        self.assertEqual(again.json()["number"], answer.json()["number"])
        self.assertEqual((qty(w.wh1, w.tea), qty(w.wh1, w.sugar)), (12, D("2.5")))
        receipt = Receipt.objects.get()
        self.assertEqual(receipt.created_by.username, "a_wh1")
        self.assertEqual(
            {i.product_id: i.cost for i in receipt.items.all()}, {w.tea.pk: D("9000"), w.sugar.pk: D("8000")}
        )
        self.assertEqual(Supplier.objects.get().name, "ООО Поставщик")
        listed = client.get("/api/v1/receipts").json()["receipts"]
        self.assertEqual([r["number"] for r in listed], [receipt.number])
        self.assertEqual(client.get("/api/v1/stock").json()["own"][str(w.tea.pk)], "12.000")

    def test_receipt_checks_goods(self):
        client, _ = self.enter()
        other = make_world("b")
        self.assertEqual(self.receipt(client, []).status_code, 400)
        self.assertEqual(self.receipt(client, [{"product": other.tea.pk, "qty": "1"}]).status_code, 400)
        self.assertEqual(self.receipt(client, [{"product": self.w.tea.pk, "qty": "0"}]).status_code, 400)
        self.assertEqual(self.receipt(client, [{"product": self.w.tea.pk, "qty": "1.5"}]).status_code, 400)  # штучный
        self.assertEqual(self.receipt(client, ["чай"]).status_code, 400)
        self.assertFalse(Receipt.objects.exists())

    def test_unknown_barcode_becomes_a_product(self):
        client, _ = self.enter()
        answer = client.post(
            "/api/v1/products",
            {"name": "Кофе молотый", "unit": "pcs", "price": "45 000", "barcode": "4780000000999"},
            format="json",
        )
        self.assertEqual(answer.status_code, 201, answer.content)
        product = Product.objects.get(name="Кофе молотый")
        self.assertEqual((product.company, product.sale_price), (self.w.company, D("45000")))
        self.assertEqual(answer.json()["barcodes"], ["4780000000999"])
        twice = client.post("/api/v1/products", {"name": "Кофе", "barcode": "4780000000999"}, format="json")
        self.assertEqual(twice.status_code, 409)
        self.assertEqual(twice.json()["product"]["id"], product.pk)
        self.assertEqual(Barcode.objects.filter(code="4780000000999").count(), 1)
        self.assertEqual(client.post("/api/v1/products", {"name": ""}, format="json").status_code, 400)
        self.assertEqual(client.post("/api/v1/products", {"name": "X", "unit": "ящик"}, format="json").status_code, 400)
        # Новый товар сразу можно принять.
        received = self.receipt(client, [{"product": product.pk, "qty": "3"}])
        self.assertEqual(received.status_code, 201, received.content)
        self.assertEqual(qty(self.w.wh1, product), 3)

    def test_warehouse_sessions_are_visible_to_the_warehouse(self):
        self.enter()
        browser = self.client
        browser.force_login(self.w.wh1_user)
        page = browser.get("/sessions/").content.decode()
        self.assertIn("Программа склада «Склад»", page)
        detail_owner = self.client
        detail_owner.force_login(self.w.boss)
        self.assertContains(detail_owner.get(f"/places/{self.w.wh1.pk}/"), "Программа склада")

"""WebSocket кассы: основной канал. Те же view, что у HTTP, плюс события от сервера."""

from django.core.cache import cache
from django.core.files.uploadedfile import SimpleUploadedFile
from django.test import TransactionTestCase

from asgiref.sync import async_to_sync
from channels.routing import URLRouter
from channels.testing import WebsocketCommunicator
from rest_framework.test import APIClient

from api.routing import websocket_urlpatterns
from catalog.models import Product
from releases.models import KassaRelease
from stock import services
from users.models import DeviceToken

from .base import fill, line, make_world, sale_data, shift_data

APP = URLRouter(websocket_urlpatterns)


def run(scenario):
    return async_to_sync(scenario)()


class KassaSocket(TransactionTestCase):
    def setUp(self):
        cache.clear()
        self.w = make_world()
        fill(self.w)
        services.create_receipt(self.w.wh2_user, self.w.wh2, [line(self.w.tea, 10, 10000)])
        answer = APIClient().post(
            "/api/v1/login",
            {
                "username": "a_shop1",
                "password": "Parol-2026",
                "device_uuid": str(self.w.device.uuid),
                "device_name": "Касса",
            },
            format="json",
        )
        self.token = answer.json()["token"]

    def socket(self, token=None):
        headers = [(b"host", b"testserver"), (b"x-kassa-version", b"0.2.0")]
        if token is not False:
            headers.append((b"authorization", f"Token {token or self.token}".encode()))
        return WebsocketCommunicator(APP, "/ws/kassa/", headers=headers)

    async def events(self, ws, wait=0.5):
        """Все события, пришедшие за wait секунд тишины."""
        seen = set()
        while not await ws.receive_nothing(timeout=wait):
            message = await ws.receive_json_from()
            if message.get("type") == "event":
                seen.add(message["what"])
        return seen

    def test_handshake_needs_a_live_session(self):
        async def scenario():
            for token in (False, "stale"):
                ws = self.socket(token)
                connected, _ = await ws.connect()
                self.assertFalse(connected, token)
            ws = self.socket()
            connected, _ = await ws.connect()
            self.assertTrue(connected)
            await ws.disconnect()

        run(scenario)

    def test_requests_go_through_the_same_views(self):
        async def ask(ws, number, method, path, body=None):
            await ws.send_json_to({"type": "request", "id": number, "method": method, "path": path, "body": body})
            while True:
                # События (например «stock» после чека) могут прийти раньше ответа.
                answer = await ws.receive_json_from(timeout=5)
                if answer["type"] == "response":
                    self.assertEqual(answer["id"], number)
                    return answer

        products = Product.objects.count()

        async def scenario():
            ws = self.socket()
            await ws.connect()
            stock = await ask(ws, 1, "GET", "stock")
            self.assertEqual(stock["status"], 200)
            self.assertEqual(stock["body"]["store"], {})
            self.assertIn(str(self.w.tea.pk), stock["body"]["warehouses"][0]["stock"])
            catalog = await ask(ws, 2, "GET", "catalog")
            self.assertEqual(len(catalog["body"]["products"]), products)
            shift = shift_data()
            sale = sale_data(shift, self.w.tea, 1, 15000)
            synced = await ask(ws, 3, "POST", "sync", {"shifts": [shift], "sales": [sale]})
            self.assertEqual(synced["status"], 200, synced)
            self.assertIsNone(synced["body"]["sales"][sale["uuid"]])
            again = await ask(ws, 4, "POST", "sync", {"shifts": [shift], "sales": [sale]})
            self.assertIsNone(again["body"]["sales"][sale["uuid"]])  # повтор не создаёт второй чек
            self.assertEqual((await ask(ws, 5, "GET", "nowhere"))["status"], 404)
            self.assertEqual((await ask(ws, 6, "GET", "../admin/"))["status"], 400)
            await ws.disconnect()

        run(scenario)
        self.assertEqual(self.w.shop1.sales.count(), 1)
        self.w.device.refresh_from_db()
        self.assertEqual(self.w.device.app_version, "0.2.0")

    def test_server_tells_only_the_right_store(self):
        w = self.w

        async def scenario():
            ws = self.socket()
            await ws.connect()
            # Склад 1 отгружает в магазин 1: касса магазина 1 узнаёт о поставке и об остатке склада.
            await self.async_ship(w.wh1, w.shop1)
            self.assertLessEqual({"transfers", "stock"}, await self.events(ws))
            # Склад 2 подключён только к магазину 2: магазину 1 до него дела нет.
            await self.async_ship(w.wh2, w.shop2)
            self.assertEqual(await self.events(ws), set())
            await self.async_rename(w.tea)
            self.assertIn("catalog", await self.events(ws))
            await ws.disconnect()

        run(scenario)

    def test_warehouse_computer_hears_about_its_stock(self):
        answer = APIClient().post(
            "/api/v1/login",
            {"username": "a_wh1", "password": "Parol-2026", "device_uuid": "6b1c3c0e-8f7a-4f2e-9a51-6a1d2e3f4a5b"},
            format="json",
        )
        warehouse_token = answer.json()["token"]

        async def scenario():
            warehouse, store = self.socket(warehouse_token), self.socket()
            await warehouse.connect()
            await store.connect()
            await self.async_ship(self.w.wh1, self.w.shop1)
            self.assertIn("stock", await self.events(warehouse))
            self.assertIn("stock", await self.events(store))
            await warehouse.disconnect()
            await store.disconnect()

        run(scenario)

    def test_ended_session_closes_the_socket(self):
        async def scenario():
            ws = self.socket()
            await ws.connect()
            await self.async_end_session()
            message = await ws.receive_json_from(timeout=2)
            self.assertEqual(message, {"type": "event", "what": "denied"})
            closed = await ws.receive_output(timeout=2)
            self.assertEqual((closed["type"], closed["code"]), ("websocket.close", 4401))

        run(scenario)

    def test_new_kassa_version_is_announced(self):
        async def scenario():
            ws = self.socket()
            await ws.connect()
            await self.async_release()
            self.assertIn("update", await self.events(ws))
            await ws.disconnect()

        run(scenario)

    # Изменения в базе из теста делаются в отдельном потоке, как в настоящем view.
    async def async_ship(self, source, target):
        from channels.db import database_sync_to_async

        await database_sync_to_async(services.create_shipment)(self.w.boss, source, target, [line(self.w.tea, 1)])

    async def async_rename(self, product):
        from channels.db import database_sync_to_async

        def rename():
            product.name = "Чай зелёный"
            product.save()

        await database_sync_to_async(rename)()

    async def async_end_session(self):
        from channels.db import database_sync_to_async

        await database_sync_to_async(lambda: DeviceToken.objects.all().delete())()

    async def async_release(self):
        from channels.db import database_sync_to_async

        def publish():
            KassaRelease.objects.create(
                version="9.0.0", installer=SimpleUploadedFile("k.exe", b"MZ"), signature="sig", is_published=True
            )

        await database_sync_to_async(publish)()

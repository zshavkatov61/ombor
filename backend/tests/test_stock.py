import threading

from django.db import connection
from django.test import TestCase, TransactionTestCase

from stock import services
from stock.models import Receipt, Transfer
from stock.services import OperationError

from .base import D, fill, journal_matches_stock, line, make_world, needs_postgres, qty


class StockFlow(TestCase):
    def setUp(self):
        self.w = make_world()

    def tearDown(self):
        self.assertTrue(journal_matches_stock())

    def test_request_ship_receive_with_shortage(self):
        w = self.w
        fill(w)
        t = services.request_transfer(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 30), line(w.sugar, "5.5")])
        self.assertEqual(qty(w.wh1, w.tea), 100)
        tea, _sugar = t.items.all()
        services.ship_transfer(w.wh1_user, t.pk, {tea.pk: "20"})
        self.assertEqual((qty(w.wh1, w.tea), qty(w.shop1, w.tea)), (80, 0))
        self.assertEqual(qty(w.wh1, w.sugar), 45)
        services.receive_transfer(w.shop1_user, t.pk, {str(tea.pk): 18})
        self.assertEqual((qty(w.shop1, w.tea), qty(w.shop1, w.sugar)), (18, D("5.5")))
        tea.refresh_from_db()
        self.assertEqual(tea.shortage, 2)

    def test_cannot_do_step_twice(self):
        w = self.w
        fill(w)
        t = services.request_transfer(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 10)])
        services.ship_transfer(w.wh1_user, t.pk)
        with self.assertRaises(OperationError):
            services.ship_transfer(w.wh1_user, t.pk)
        services.receive_transfer(w.shop1_user, t.pk)
        with self.assertRaises(OperationError):
            services.receive_transfer(w.shop1_user, t.pk)
        with self.assertRaises(OperationError):
            services.cancel_transfer(w.wh1_user, t.pk)
        self.assertEqual((qty(w.wh1, w.tea), qty(w.shop1, w.tea)), (90, 10))

    def test_cannot_ship_more_than_available(self):
        w = self.w
        fill(w, tea=5)
        t = services.request_transfer(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 10)])
        with self.assertRaisesMessage(OperationError, "есть 5 шт, а нужно 10"):
            services.ship_transfer(w.wh1_user, t.pk)
        t.refresh_from_db()
        self.assertEqual((t.status, qty(w.wh1, w.tea)), (Transfer.Status.REQUESTED, 5))

    def test_cannot_receive_more_than_shipped(self):
        w = self.w
        fill(w)
        t = services.create_shipment(w.wh1_user, w.wh1, w.shop1, [line(w.tea, 10)])
        with self.assertRaises(OperationError):
            services.receive_transfer(w.shop1_user, t.pk, {t.items.get().pk: 11})

    def test_cancel_shipment_returns_goods(self):
        w = self.w
        fill(w)
        t = services.create_shipment(w.wh1_user, w.wh1, w.shop1, [line(w.tea, 10)])
        with self.assertRaises(OperationError):
            services.cancel_transfer(w.shop1_user, t.pk)
        services.cancel_transfer(w.wh1_user, t.pk)
        self.assertEqual(qty(w.wh1, w.tea), 100)

    def test_return_from_store_to_warehouse(self):
        w = self.w
        fill(w)
        there = services.create_shipment(w.wh1_user, w.wh1, w.shop1, [line(w.tea, 10)])
        services.receive_transfer(w.shop1_user, there.pk)
        back = services.create_shipment(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 4)])
        self.assertTrue(back.is_return)
        services.receive_transfer(w.wh1_user, back.pk)
        self.assertEqual((qty(w.wh1, w.tea), qty(w.shop1, w.tea)), (94, 6))

    def test_routes_follow_links(self):
        w = self.w
        fill(w)
        with self.assertRaisesMessage(OperationError, "не подключён"):
            services.request_transfer(w.shop1_user, w.shop1, w.wh2, [line(w.tea, 1)])
        with self.assertRaises(OperationError):
            services.create_shipment(w.boss, w.shop1, w.shop2, [line(w.tea, 1)])
        services.create_shipment(w.boss, w.wh1, w.wh2, [line(w.tea, 1)])

    def test_accounts_act_only_for_themselves(self):
        w = self.w
        fill(w)
        t = services.request_transfer(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 1)])
        for user in (w.shop1_user, w.shop2_user, w.wh2_user):
            with self.assertRaises(OperationError):
                services.ship_transfer(user, t.pk)
        with self.assertRaises(OperationError):
            services.create_receipt(w.wh2_user, w.wh1, [line(w.tea, 1, 1)])
        services.ship_transfer(w.boss, t.pk)

    def test_companies_are_isolated(self):
        w, other = self.w, make_world("b")
        fill(w)
        t = services.request_transfer(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 1)])
        with self.assertRaises(OperationError):
            services.ship_transfer(other.boss, t.pk)
        with self.assertRaisesMessage(OperationError, "Товар не найден"):
            services.create_receipt(w.boss, w.wh1, [line(other.tea, 1, 1)])
        with self.assertRaises(OperationError):
            services.create_receipt(other.boss, w.wh1, [line(other.tea, 1, 1)])

    def test_bad_quantities(self):
        w = self.w
        for value in ("0", "-1", "1.5", "abc", "NaN", "Infinity", None, "1e30"):
            with self.subTest(value), self.assertRaises(OperationError):
                services.create_receipt(w.boss, w.wh1, [{"product": w.tea.pk, "qty": value, "cost": "1"}])
        with self.assertRaisesMessage(OperationError, "указан дважды"):
            services.create_receipt(w.boss, w.wh1, [line(w.tea, 1, 1), line(w.tea, 2, 1)])
        self.assertFalse(Receipt.objects.exists())

    def test_cancel_receipt_only_while_goods_are_there(self):
        w = self.w
        receipt = fill(w)
        services.create_shipment(w.wh1_user, w.wh1, w.shop1, [line(w.tea, 1)])
        with self.assertRaises(OperationError):
            services.cancel_receipt(w.boss, receipt.pk)
        second = fill(w)
        services.cancel_receipt(w.boss, second.pk)
        self.assertEqual(qty(w.wh1, w.tea), 99)

    def test_writeoff_and_count(self):
        w = self.w
        fill(w)
        services.create_adjustment(w.wh1_user, w.wh1, "writeoff", [line(w.tea, 3)], reason="Бой")
        self.assertEqual(qty(w.wh1, w.tea), 97)
        services.create_adjustment(w.wh1_user, w.wh1, "count", [line(w.tea, 90), line(w.sugar, 0)])
        self.assertEqual((qty(w.wh1, w.tea), qty(w.wh1, w.sugar)), (90, 0))
        with self.assertRaises(OperationError):
            services.create_adjustment(w.wh1_user, w.wh1, "writeoff", [line(w.tea, 1)])


@needs_postgres
class Concurrency(TransactionTestCase):
    def test_two_shipments_cannot_take_the_same_goods(self):
        w = make_world()
        fill(w, tea=10)
        ids = [services.request_transfer(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 7)]).pk for _ in range(6)]
        results, barrier = [], threading.Barrier(len(ids))

        def ship(pk):
            barrier.wait()
            try:
                services.ship_transfer(w.wh1_user, pk)
                results.append("ok")
            except OperationError:
                results.append("no")
            finally:
                connection.close()

        threads = [threading.Thread(target=ship, args=(pk,)) for pk in ids]
        [t.start() for t in threads]
        [t.join() for t in threads]
        self.assertEqual(sorted(results), ["no"] * 5 + ["ok"])
        self.assertEqual(qty(w.wh1, w.tea), 3)
        self.assertTrue(journal_matches_stock())

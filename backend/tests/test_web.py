from django.core.cache import cache
from django.test import TestCase
from django.urls import reverse

from catalog.models import Product
from companies.models import Company, Location
from sales.services import save_sale, save_shift
from stock import services
from stock.models import Adjustment, Receipt, Transfer
from users.models import User

from .base import fill, line, make_world, qty, sale_data, shift_data


class Web(TestCase):
    def setUp(self):
        cache.clear()
        self.w = w = make_world()
        fill(w)
        self.request_doc = services.request_transfer(w.shop1_user, w.shop1, w.wh1, [line(w.tea, 5)])
        self.shipment = services.create_shipment(w.wh1_user, w.wh1, w.shop1, [line(w.tea, 7)])
        shift = shift_data()
        save_shift(w.device, w.shop1_user, shift)
        self.sale = save_sale(w.device, w.shop1_user, sale_data(shift, w.tea, 2, 15000))
        self.count = services.create_adjustment(w.wh1_user, w.wh1, "count", [line(w.sugar, 40)])

    def as_user(self, user):
        self.client.force_login(user)
        return self.client

    def pages(self):
        w = self.w
        return {
            reverse("home"): "cws",
            reverse("stock"): "cws",
            reverse("goods"): "cws",
            reverse("goods") + "?format=csv": "cws",
            reverse("lookup") + "?q=чай": "cws",
            reverse("transfers"): "cws",
            reverse("transfers_new") + "?mode=ship": "cws",
            reverse("transfers_new") + "?mode=request": "cs",
            reverse("transfers_detail", args=[self.request_doc.pk]): "cws",
            reverse("transfers_detail", args=[self.shipment.pk]): "cws",
            reverse("adjustments"): "cws",
            reverse("adjustments_new", args=["count"]): "cws",
            reverse("adjustments_new", args=["writeoff"]): "cws",
            reverse("adjustments_detail", args=[self.count.pk]): "cw",
            reverse("products"): "cw",
            reverse("products_new"): "cw",
            reverse("products_edit", args=[w.tea.pk]): "cw",
            reverse("receipts"): "cw",
            reverse("receipts_new"): "cw",
            reverse("receipts_detail", args=[Receipt.objects.get().pk]): "cw",
            reverse("sales"): "cs",
            reverse("sales_detail", args=[self.sale.pk]): "cs",
            reverse("places"): "c",
            reverse("places_new", args=["store"]): "c",
            reverse("places_detail", args=[w.shop1.pk]): "c",
            reverse("places_password", args=[w.shop1_user.pk]): "c",
            reverse("sessions"): "cws",
            reverse("sessions") + "?place=company&kind=web": "cws",
        }

    def test_every_page_by_role(self):
        w = self.w
        for role, user in {"c": w.boss, "w": w.wh1_user, "s": w.shop1_user}.items():
            client = self.as_user(user)
            for url, roles in self.pages().items():
                with self.subTest(url=url, role=role):
                    status = client.get(url).status_code
                    self.assertEqual(status, 200) if role in roles else self.assertIn(status, (403, 404))

    def test_other_company_sees_nothing(self):
        other = make_world("b")
        client = self.as_user(other.boss)
        for url in self.pages():
            if any(ch.isdigit() for ch in url):
                with self.subTest(url):
                    self.assertEqual(client.get(url).status_code, 404)
        self.assertNotContains(client.get(reverse("sales")), "15 000")

    def test_neighbour_store_cannot_open_documents(self):
        client = self.as_user(self.w.shop2_user)
        self.assertEqual(client.get(reverse("transfers_detail", args=[self.request_doc.pk])).status_code, 404)
        self.assertEqual(client.get(reverse("sales_detail", args=[self.sale.pk])).status_code, 404)

    def test_store_does_not_see_purchase_price(self):
        data = self.as_user(self.w.shop1_user).get(reverse("lookup"), {"q": "Чай"}).json()
        self.assertEqual(data["products"][0]["cost"], "")

    def test_anonymous_goes_to_login(self):
        self.client.logout()
        self.assertRedirects(self.client.get(reverse("stock")), "/login/?next=/stock/")

    def test_signup_to_first_receipt(self):
        self.client.logout()
        c = self.client
        c.post(
            reverse("signup"), {"company": "Новая", "phone": "+998", "username": "yangi", "password": "Juda-maxfiy-9"}
        )
        company = Company.objects.get(name="Новая")
        c.post(reverse("places_new", args=["warehouse"]), {"name": "Склад"})
        warehouse = Location.objects.get(company=company)
        c.post(reverse("places_new", args=["store"]), {"name": "Магазин", "links": [warehouse.pk]})
        store = Location.objects.get(company=company, kind="store")
        self.assertEqual(list(store.warehouses.all()), [warehouse])
        c.post(
            reverse("places_detail", args=[store.pk]),
            {"form": "account", "new-name": "Али", "new-username": "ali_k", "new-password": "Juda-maxfiy-9"},
        )
        self.assertEqual(User.objects.get(username="ali_k").location, store)
        c.post(
            reverse("products_new"),
            {
                "name": "Нон",
                "unit": "pcs",
                "sale_price": "4000",
                "cost_price": "0",
                "min_stock": "0",
                "vat_percent": "0",
                "barcode_list": "111\n222",
                "category_name": "Хлеб",
            },
        )
        product = Product.objects.get(company=company)
        self.assertEqual([b.code for b in product.barcodes.all()], ["111", "222"])
        r = c.post(
            reverse("receipts_new"),
            {"warehouse": warehouse.pk, "supplier": "Завод", "product": [product.pk], "qty": ["10"], "cost": ["3000"]},
        )
        self.assertEqual(r.status_code, 302)
        self.assertEqual(qty(warehouse, product), 10)
        product.refresh_from_db()
        self.assertEqual(product.cost_price, 3000)

    def test_ship_and_receive_through_web(self):
        w, item = self.w, self.request_doc.items.get()
        url = reverse("transfers_detail", args=[self.request_doc.pk])
        self.assertEqual(self.as_user(w.shop1_user).post(url, {"action": "ship"}).status_code, 404)
        self.as_user(w.wh1_user).post(url, {"action": "ship", f"qty_{item.pk}": "4"})
        self.as_user(w.shop1_user).post(url, {"action": "receive", f"qty_{item.pk}": "3"})
        self.request_doc.refresh_from_db()
        self.assertEqual(self.request_doc.status, Transfer.Status.RECEIVED)
        self.assertEqual(qty(w.shop1, w.tea), 1)  # минус 2 проданных
        self.assertContains(self.client.get(url), "Не доехало")

    def test_error_keeps_lines(self):
        w = self.w
        r = self.as_user(w.wh1_user).post(
            reverse("transfers_new") + "?mode=ship",
            {"source": w.wh1.pk, "target": w.shop1.pk, "product": [w.tea.pk], "qty": ["9999"]},
        )
        self.assertContains(r, "а нужно 9999")
        self.assertContains(r, f'"product": "{w.tea.pk}"')

    def test_duplicate_names_and_barcodes_are_reported(self):
        w = self.w
        c = self.as_user(w.boss)
        self.assertContains(c.post(reverse("places_new", args=["store"]), {"name": "Магазин 1"}), "уже есть")
        r = c.post(
            reverse("products_new"),
            {
                "name": "Копия",
                "unit": "pcs",
                "sale_price": "1",
                "cost_price": "0",
                "min_stock": "0",
                "vat_percent": "0",
                "barcode_list": "4780000000017",
            },
        )
        self.assertContains(r, "уже у товара «Чай»")

    def test_closing_place_blocks_its_account(self):
        w = self.w
        w.shop1.is_active = False
        w.shop1.save()
        self.assertEqual(self.as_user(w.shop1_user).get(reverse("home")).status_code, 403)

    def test_csv_does_not_run_formulas(self):
        Product.objects.create(company=self.w.company, name="=1+1")
        text = self.as_user(self.w.boss).get(reverse("goods") + "?format=csv").content.decode()
        self.assertIn("'=1+1", text)

    def test_writeoff_needs_reason(self):
        w = self.w
        self.as_user(w.wh1_user).post(
            reverse("adjustments_new", args=["writeoff"]),
            {"place": w.wh1.pk, "product": [w.tea.pk], "qty": ["1"], "reason": ""},
        )
        self.assertEqual(Adjustment.objects.filter(kind="writeoff").count(), 0)

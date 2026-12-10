from django.db import models

from catalog.models import Product
from companies.models import Device, Location
from users.models import User


class Shift(models.Model):
    uuid = models.UUIDField(unique=True)
    device = models.ForeignKey(Device, on_delete=models.PROTECT, related_name="shifts")
    store = models.ForeignKey(Location, on_delete=models.PROTECT, related_name="shifts")
    number = models.PositiveIntegerField()
    cashier = models.ForeignKey(User, on_delete=models.SET_NULL, null=True)
    opened_at = models.DateTimeField()
    closed_at = models.DateTimeField(null=True, blank=True)
    opening_cash = models.DecimalField(max_digits=14, decimal_places=2, default=0)
    closing_cash = models.DecimalField(max_digits=14, decimal_places=2, null=True, blank=True)

    class Meta:
        ordering = ["-opened_at"]

    def __str__(self):
        return f"Смена №{self.number}"


class Sale(models.Model):
    class Kind(models.TextChoices):
        SALE = "sale", "Продажа"
        RETURN = "return", "Возврат"

    uuid = models.UUIDField(unique=True)
    kind = models.CharField(max_length=6, choices=Kind.choices)
    origin = models.ForeignKey("self", on_delete=models.PROTECT, null=True, blank=True, related_name="returns")
    shift = models.ForeignKey(Shift, on_delete=models.PROTECT, related_name="sales")
    store = models.ForeignKey(Location, on_delete=models.PROTECT, related_name="sales")
    cashier = models.ForeignKey(User, on_delete=models.SET_NULL, null=True)
    number = models.PositiveIntegerField()
    # Суммы всегда положительные, знак определяет kind.
    total = models.DecimalField(max_digits=14, decimal_places=2)
    discount = models.DecimalField(max_digits=14, decimal_places=2, default=0)
    paid_cash = models.DecimalField(max_digits=14, decimal_places=2, default=0)
    paid_card = models.DecimalField(max_digits=14, decimal_places=2, default=0)
    sold_at = models.DateTimeField(db_index=True)
    created_at = models.DateTimeField(auto_now_add=True)
    # Данные фискального чека. Пусто, пока к кассе не подключён фискальный драйвер.
    fiscal_driver = models.CharField(max_length=30, blank=True)
    fiscal_terminal = models.CharField(max_length=40, blank=True)
    fiscal_number = models.CharField(max_length=40, blank=True)
    fiscal_sign = models.CharField(max_length=60, blank=True)
    fiscal_url = models.CharField(max_length=500, blank=True)

    class Meta:
        ordering = ["-sold_at", "-id"]
        indexes = [models.Index(fields=["store", "sold_at"])]

    def __str__(self):
        return f"Чек №{self.number}"


class SaleItem(models.Model):
    sale = models.ForeignKey(Sale, on_delete=models.CASCADE, related_name="items")
    product = models.ForeignKey(Product, on_delete=models.PROTECT, related_name="sale_items")
    # Снимок на момент продажи: цену и название потом могут изменить.
    name = models.CharField(max_length=250)
    qty = models.DecimalField(max_digits=14, decimal_places=3)
    price = models.DecimalField(max_digits=14, decimal_places=2)
    total = models.DecimalField("сумма со скидкой", max_digits=14, decimal_places=2)
    cost = models.DecimalField("закупочная цена", max_digits=14, decimal_places=2, default=0)
    mark_code = models.CharField(max_length=200, blank=True)

    class Meta:
        ordering = ["id"]

    def __str__(self):
        return self.name

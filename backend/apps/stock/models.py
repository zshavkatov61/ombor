from django.db import models
from django.db.models import Q

from catalog.models import Product
from companies.models import Company, Location
from users.models import User


class Stock(models.Model):
    """Текущий остаток. Меняется только через stock.services.move()."""

    location = models.ForeignKey(Location, on_delete=models.CASCADE, related_name="stock")
    product = models.ForeignKey(Product, on_delete=models.CASCADE, related_name="stock")
    qty = models.DecimalField("остаток", max_digits=14, decimal_places=3, default=0)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        constraints = [models.UniqueConstraint(fields=["location", "product"], name="stock_unique_place")]

    def __str__(self):
        return f"{self.product} в «{self.location}»"


class Movement(models.Model):
    """Журнал движений: только добавление. Сумма delta всегда равна Stock.qty."""

    class Kind(models.TextChoices):
        RECEIPT = "receipt", "Приход"
        RECEIPT_CANCEL = "receipt_cancel", "Отмена прихода"
        SHIP = "ship", "Отгрузка"
        SHIP_CANCEL = "ship_cancel", "Отмена отгрузки"
        ARRIVE = "arrive", "Приёмка"
        SALE = "sale", "Продажа"
        RETURN = "return", "Возврат покупателя"
        WRITEOFF = "writeoff", "Списание"
        COUNT = "count", "Инвентаризация"

    location = models.ForeignKey(Location, on_delete=models.CASCADE, related_name="movements")
    product = models.ForeignKey(Product, on_delete=models.CASCADE, related_name="movements")
    kind = models.CharField(max_length=15, choices=Kind.choices)
    delta = models.DecimalField(max_digits=14, decimal_places=3)
    balance = models.DecimalField("остаток после", max_digits=14, decimal_places=3)
    doc_id = models.BigIntegerField(null=True)
    user = models.ForeignKey(User, on_delete=models.SET_NULL, null=True)
    # Когда произошло на самом деле: офлайн-продажа попадает на сервер позже.
    happened_at = models.DateTimeField()
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-id"]
        indexes = [
            models.Index(fields=["location", "product", "-id"]),
            models.Index(fields=["kind", "happened_at"]),
        ]

    def __str__(self):
        return f"{self.get_kind_display()}, {self.happened_at:%d.%m.%Y %H:%M}"


class Supplier(models.Model):
    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="suppliers")
    name = models.CharField("название", max_length=200)
    phone = models.CharField("телефон", max_length=30, blank=True)

    class Meta:
        verbose_name = "поставщик"
        verbose_name_plural = "поставщики"
        ordering = ["name"]
        constraints = [models.UniqueConstraint(fields=["company", "name"], name="supplier_unique_name")]

    def __str__(self):
        return self.name


class Counter(models.Model):
    """Сквозная нумерация документов внутри компании."""

    company = models.ForeignKey(Company, on_delete=models.CASCADE)
    name = models.CharField(max_length=20)
    value = models.PositiveIntegerField(default=0)

    class Meta:
        constraints = [models.UniqueConstraint(fields=["company", "name"], name="counter_unique")]

    def __str__(self):
        return self.name


class Receipt(models.Model):
    """Приход от поставщика на склад."""

    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="receipts")
    warehouse = models.ForeignKey(Location, on_delete=models.PROTECT, related_name="receipts")
    supplier = models.ForeignKey(Supplier, on_delete=models.PROTECT, null=True, blank=True)
    number = models.PositiveIntegerField()
    comment = models.CharField(max_length=300, blank=True)
    # Номер документа, присвоенный программой склада: повторная отправка не создаст второй приход.
    uuid = models.UUIDField(null=True, blank=True, unique=True)
    created_by = models.ForeignKey(User, on_delete=models.SET_NULL, null=True)
    created_at = models.DateTimeField(auto_now_add=True)
    canceled_at = models.DateTimeField(null=True, blank=True)

    class Meta:
        ordering = ["-id"]
        constraints = [models.UniqueConstraint(fields=["company", "number"], name="receipt_unique_number")]

    def __str__(self):
        return f"Приход №{self.number}"


class ReceiptItem(models.Model):
    receipt = models.ForeignKey(Receipt, on_delete=models.CASCADE, related_name="items")
    product = models.ForeignKey(Product, on_delete=models.PROTECT)
    qty = models.DecimalField(max_digits=14, decimal_places=3)
    cost = models.DecimalField(max_digits=14, decimal_places=2)

    def __str__(self):
        return str(self.product)

    @property
    def total(self):
        return self.qty * self.cost


class Transfer(models.Model):
    """Перемещение между местами.

    Заявка магазина:     requested -> shipped -> received
    Отгрузка без заявки:              shipped -> received
    Возврат на склад:                 shipped -> received (source = магазин)
    """

    class Status(models.TextChoices):
        REQUESTED = "requested", "Ждёт отгрузки"
        SHIPPED = "shipped", "В пути"
        RECEIVED = "received", "Принято"
        REJECTED = "rejected", "Отклонено"
        CANCELED = "canceled", "Отменено"

    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="transfers")
    number = models.PositiveIntegerField()
    # Касса присылает свой uuid, чтобы повтор запроса не создал вторую заявку.
    uuid = models.UUIDField(null=True, blank=True, unique=True)
    source = models.ForeignKey(Location, on_delete=models.PROTECT, related_name="outgoing")
    target = models.ForeignKey(Location, on_delete=models.PROTECT, related_name="incoming")
    status = models.CharField(max_length=10, choices=Status.choices)
    comment = models.CharField(max_length=300, blank=True)
    reject_reason = models.CharField(max_length=300, blank=True)
    created_by = models.ForeignKey(User, on_delete=models.SET_NULL, null=True, related_name="+")
    shipped_by = models.ForeignKey(User, on_delete=models.SET_NULL, null=True, related_name="+")
    received_by = models.ForeignKey(User, on_delete=models.SET_NULL, null=True, related_name="+")
    created_at = models.DateTimeField(auto_now_add=True)
    shipped_at = models.DateTimeField(null=True, blank=True)
    received_at = models.DateTimeField(null=True, blank=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["-id"]
        indexes = [models.Index(fields=["company", "status"])]
        constraints = [
            models.UniqueConstraint(fields=["company", "number"], name="transfer_unique_number"),
            models.CheckConstraint(name="transfer_different_places", condition=~Q(source=models.F("target"))),
        ]

    def __str__(self):
        return f"Перемещение №{self.number}"

    @property
    def is_return(self):
        return self.source.is_store


class TransferItem(models.Model):
    transfer = models.ForeignKey(Transfer, on_delete=models.CASCADE, related_name="items")
    product = models.ForeignKey(Product, on_delete=models.PROTECT)
    requested_qty = models.DecimalField(max_digits=14, decimal_places=3, null=True)
    shipped_qty = models.DecimalField(max_digits=14, decimal_places=3, null=True)
    received_qty = models.DecimalField(max_digits=14, decimal_places=3, null=True)

    class Meta:
        ordering = ["id"]
        constraints = [models.UniqueConstraint(fields=["transfer", "product"], name="transfer_item_unique")]

    def __str__(self):
        return str(self.product)

    @property
    def shortage(self):
        """Отгрузили, но до получателя не доехало."""
        if self.shipped_qty is None or self.received_qty is None:
            return 0
        return self.shipped_qty - self.received_qty


class Adjustment(models.Model):
    """Списание или инвентаризация в одном месте."""

    class Kind(models.TextChoices):
        WRITEOFF = "writeoff", "Списание"
        COUNT = "count", "Инвентаризация"

    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="adjustments")
    number = models.PositiveIntegerField()
    kind = models.CharField(max_length=10, choices=Kind.choices)
    location = models.ForeignKey(Location, on_delete=models.PROTECT, related_name="adjustments")
    reason = models.CharField("причина", max_length=300, blank=True)
    created_by = models.ForeignKey(User, on_delete=models.SET_NULL, null=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-id"]
        constraints = [models.UniqueConstraint(fields=["company", "number"], name="adjustment_unique_number")]

    def __str__(self):
        return f"{self.get_kind_display()} №{self.number}"


class AdjustmentItem(models.Model):
    adjustment = models.ForeignKey(Adjustment, on_delete=models.CASCADE, related_name="items")
    product = models.ForeignKey(Product, on_delete=models.PROTECT)
    before = models.DecimalField(max_digits=14, decimal_places=3)
    delta = models.DecimalField(max_digits=14, decimal_places=3)

    def __str__(self):
        return str(self.product)

    @property
    def after(self):
        return self.before + self.delta

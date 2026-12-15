from django.db import models


class Company(models.Model):
    name = models.CharField("название", max_length=200)
    tin = models.CharField("ИНН", max_length=14, blank=True)
    phone = models.CharField("телефон", max_length=30, blank=True)
    is_active = models.BooleanField("активна", default=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        verbose_name = "компания"
        verbose_name_plural = "компании"

    def __str__(self):
        return self.name


class Location(models.Model):
    """Место хранения товара: склад или магазин.

    Одна таблица на оба вида: остатки, движения и накладные работают одинаково
    для склада и магазина, отличаются только права и разрешённые направления.
    """

    class Kind(models.TextChoices):
        WAREHOUSE = "warehouse", "Склад"
        STORE = "store", "Магазин"

    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="locations")
    kind = models.CharField("вид", max_length=10, choices=Kind.choices)
    name = models.CharField("название", max_length=200)
    address = models.CharField("адрес", max_length=300, blank=True)
    phone = models.CharField("телефон", max_length=30, blank=True)
    is_active = models.BooleanField("работает", default=True)
    # Заполняется только у магазинов: с каких складов он может заказывать.
    warehouses = models.ManyToManyField(
        "self",
        symmetrical=False,
        related_name="stores",
        blank=True,
        verbose_name="подключённые склады",
    )
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        verbose_name = "склад или магазин"
        verbose_name_plural = "склады и магазины"
        ordering = ["name"]
        constraints = [
            models.UniqueConstraint(
                fields=["company", "kind", "name"],
                name="location_unique_name",
                violation_error_message="Такое название уже есть.",
            )
        ]

    def __str__(self):
        return self.name

    @property
    def is_store(self):
        return self.kind == self.Kind.STORE

    @property
    def is_warehouse(self):
        return self.kind == self.Kind.WAREHOUSE


class Device(models.Model):
    """Компьютер с программой Ombor: касса магазина или рабочее место склада.

    Что показывает программа, решает место, к которому привязан компьютер.
    """

    uuid = models.UUIDField(unique=True)
    location = models.ForeignKey(Location, on_delete=models.CASCADE, related_name="devices", verbose_name="место")
    name = models.CharField("название", max_length=100)
    is_active = models.BooleanField("подключена", default=True)
    app_version = models.CharField(max_length=20, blank=True)
    last_seen = models.DateTimeField("была на связи", null=True, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        verbose_name = "программа"
        verbose_name_plural = "программы (кассы и склады)"
        ordering = ["name"]

    def __str__(self):
        return self.name

from decimal import Decimal

from django.core.validators import MinValueValidator, RegexValidator
from django.db import models

from companies.models import Company


class Category(models.Model):
    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="categories")
    name = models.CharField("название", max_length=120)

    class Meta:
        verbose_name = "категория"
        verbose_name_plural = "категории"
        ordering = ["name"]
        constraints = [models.UniqueConstraint(fields=["company", "name"], name="category_unique_name")]

    def __str__(self):
        return self.name


class Product(models.Model):
    class Unit(models.TextChoices):
        PCS = "pcs", "шт"
        KG = "kg", "кг"
        L = "l", "л"
        M = "m", "м"
        M2 = "m2", "м²"
        PACK = "pack", "упак"
        SET = "set", "компл"

    # Штучный товар нельзя продать или отгрузить дробным количеством.
    WHOLE_UNITS = {Unit.PCS, Unit.PACK, Unit.SET}

    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="products")
    category = models.ForeignKey(
        Category,
        on_delete=models.SET_NULL,
        null=True,
        blank=True,
        related_name="products",
        verbose_name="категория",
    )
    name = models.CharField("название", max_length=250)
    sku = models.CharField("артикул", max_length=60, blank=True)
    unit = models.CharField("единица", max_length=6, choices=Unit.choices, default=Unit.PCS)
    sale_price = models.DecimalField(
        "цена продажи",
        max_digits=14,
        decimal_places=2,
        default=Decimal("0"),
        validators=[MinValueValidator(Decimal("0"))],
    )
    cost_price = models.DecimalField(
        "закупочная цена",
        max_digits=14,
        decimal_places=2,
        default=Decimal("0"),
        validators=[MinValueValidator(Decimal("0"))],
        help_text="Обновляется при каждом приходе.",
    )
    min_stock = models.DecimalField(
        "минимальный остаток",
        max_digits=14,
        decimal_places=3,
        default=Decimal("0"),
        validators=[MinValueValidator(Decimal("0"))],
        help_text="Если в магазине или на складе меньше, товар попадёт в список «Заканчивается».",
    )
    # Нужны для фискального чека, поэтому заводятся сразу.
    mxik = models.CharField(
        "ИКПУ (MXIK)",
        max_length=17,
        blank=True,
        validators=[RegexValidator(r"^\d{17}$", "ИКПУ состоит из 17 цифр.")],
    )
    package_code = models.CharField("код упаковки", max_length=20, blank=True)
    vat_percent = models.PositiveSmallIntegerField("НДС", choices=[(0, "Без НДС"), (12, "12%")], default=0)
    is_marked = models.BooleanField("маркированный товар", default=False)
    is_active = models.BooleanField("продаётся", default=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True, db_index=True)

    class Meta:
        verbose_name = "товар"
        verbose_name_plural = "товары"
        ordering = ["name", "id"]
        constraints = [
            models.UniqueConstraint(
                fields=["company", "sku"],
                condition=~models.Q(sku=""),
                name="product_unique_sku",
                violation_error_message="Такой артикул уже есть.",
            )
        ]

    def __str__(self):
        return self.name

    @property
    def whole_only(self):
        return self.unit in self.WHOLE_UNITS


class Barcode(models.Model):
    company = models.ForeignKey(Company, on_delete=models.CASCADE, related_name="barcodes")
    product = models.ForeignKey(Product, on_delete=models.CASCADE, related_name="barcodes")
    code = models.CharField("штрихкод", max_length=64)

    class Meta:
        verbose_name = "штрихкод"
        verbose_name_plural = "штрихкоды"
        ordering = ["id"]
        constraints = [models.UniqueConstraint(fields=["company", "code"], name="barcode_unique_code")]

    def __str__(self):
        return self.code

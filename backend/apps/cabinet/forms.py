import re

from django import forms
from django.contrib.auth.forms import AuthenticationForm
from django.contrib.auth.password_validation import validate_password
from django.db import transaction

from catalog.models import Barcode, Category, Product
from companies.models import Company, Location
from users import limits
from users.models import User


class LoginForm(AuthenticationForm):
    def clean(self):
        username = self.cleaned_data.get("username") or ""
        if limits.is_blocked(self.request, username):
            raise forms.ValidationError(limits.MESSAGE)
        try:
            data = super().clean()
        except forms.ValidationError:
            limits.note_failure(self.request, username)
            raise
        limits.reset(self.request, username)
        return data

    def confirm_login_allowed(self, user):
        super().confirm_login_allowed(user)
        if user.company_id and not user.company.is_active:
            raise forms.ValidationError("Доступ компании приостановлен.")


class PasswordMixin(forms.Form):
    password = forms.CharField(
        label="Пароль",
        strip=False,
        help_text="Не короче 8 символов, не только цифры.",
        widget=forms.PasswordInput(attrs={"autocomplete": "new-password"}),
    )

    def clean_password(self):
        validate_password(self.cleaned_data["password"])
        return self.cleaned_data["password"]


def clean_username(value):
    # Те же правила, что у поля username в шаблонном users.User: от 5 символов, ASCII.
    if not re.fullmatch(r"[A-Za-z0-9_.+@-]{5,60}", value):
        raise forms.ValidationError("Логин: от 5 символов, латинские буквы, цифры, точка, дефис.")
    if User.objects.filter(username__iexact=value).exists():
        raise forms.ValidationError("Такой логин уже занят.")
    return value


class SignupForm(PasswordMixin):
    company = forms.CharField(label="Название компании", max_length=200)
    phone = forms.CharField(
        label="Телефон", max_length=30, widget=forms.TextInput(attrs={"type": "tel", "autocomplete": "tel"})
    )
    username = forms.CharField(label="Логин", max_length=60, widget=forms.TextInput(attrs={"autocomplete": "username"}))
    field_order = ["company", "phone", "username", "password"]

    def clean_username(self):
        return clean_username(self.cleaned_data["username"])

    @transaction.atomic
    def save(self):
        data = self.cleaned_data
        company = Company.objects.create(name=data["company"], phone=data["phone"])
        return User.objects.create_user(
            data["username"], password=data["password"], company=company, role=User.Role.COMPANY
        )


class AccountForm(PasswordMixin):
    """Новый вход для склада, магазина или второго человека в компании."""

    name = forms.CharField(label="Имя", max_length=150)
    username = forms.CharField(label="Логин", max_length=60, widget=forms.TextInput(attrs={"autocomplete": "off"}))
    field_order = ["name", "username", "password"]

    def clean_username(self):
        return clean_username(self.cleaned_data["username"])

    def save(self, company, location=None):
        data = self.cleaned_data
        return User.objects.create_user(
            data["username"],
            password=data["password"],
            name=data["name"],
            company=company,
            role=location.kind if location else User.Role.COMPANY,
            location=location,
        )


class NewPasswordForm(PasswordMixin):
    pass


class PlaceForm(forms.ModelForm):
    links = forms.ModelMultipleChoiceField(
        queryset=Location.objects.none(), required=False, widget=forms.CheckboxSelectMultiple
    )

    class Meta:
        model = Location
        fields = ["name", "address", "phone", "is_active"]

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        place = self.instance
        others = Location.objects.filter(company_id=place.company_id)
        if place.is_store:
            self.fields["links"].label = "С каких складов заказывает"
            self.fields["links"].queryset = others.filter(kind=Location.Kind.WAREHOUSE)
            linked = place.warehouses if place.pk else None
        else:
            self.fields["links"].label = "Какие магазины снабжает"
            self.fields["links"].queryset = others.filter(kind=Location.Kind.STORE)
            linked = place.stores if place.pk else None
        if linked is not None:
            self.fields["links"].initial = linked.all()
        if not place.pk:
            del self.fields["is_active"]

    def _get_validation_exclusions(self):
        # Компания и вид заданы представлением, но нужны для проверки уникальности названия.
        return super()._get_validation_exclusions() - {"company", "kind"}

    @transaction.atomic
    def save(self, commit=True):
        place = super().save()
        (place.warehouses if place.is_store else place.stores).set(self.cleaned_data["links"])
        return place


class ProductForm(forms.ModelForm):
    category_name = forms.CharField(
        label="Категория",
        max_length=120,
        required=False,
        help_text="Новая категория создастся сама.",
        widget=forms.TextInput(attrs={"list": "categories", "autocomplete": "off"}),
    )
    barcode_list = forms.CharField(
        label="Штрихкоды",
        required=False,
        help_text="По одному в строке. Можно сканировать прямо сюда.",
        widget=forms.Textarea(attrs={"rows": 2}),
    )

    class Meta:
        model = Product
        fields = [
            "name",
            "sku",
            "unit",
            "sale_price",
            "cost_price",
            "min_stock",
            "mxik",
            "package_code",
            "vat_percent",
            "is_marked",
            "is_active",
        ]

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        product = self.instance
        if product.pk:
            self.fields["category_name"].initial = product.category.name if product.category else ""
            self.fields["barcode_list"].initial = "\n".join(b.code for b in product.barcodes.all())
        else:
            del self.fields["is_active"]
        for name in ("sale_price", "cost_price", "min_stock"):
            self.fields[name].widget.attrs["min"] = "0"
        self.fields["mxik"].widget.attrs["inputmode"] = "numeric"

    def _get_validation_exclusions(self):
        return super()._get_validation_exclusions() - {"company"}

    def clean_barcode_list(self):
        codes = list(dict.fromkeys(self.cleaned_data["barcode_list"].split()))
        for code in codes:
            if len(code) > 64:
                raise forms.ValidationError(f"Слишком длинный штрихкод: {code[:20]}…")
        taken = (
            Barcode.objects.filter(company_id=self.instance.company_id, code__in=codes)
            .exclude(product=self.instance.pk)
            .select_related("product")
            .first()
        )
        if taken:
            raise forms.ValidationError(f"Штрихкод {taken.code} уже у товара «{taken.product}».")
        return codes

    @transaction.atomic
    def save(self, commit=True):
        product = self.instance
        name = self.cleaned_data["category_name"].strip()
        product.category = Category.objects.get_or_create(company_id=product.company_id, name=name)[0] if name else None
        product = super().save()
        codes = self.cleaned_data["barcode_list"]
        product.barcodes.exclude(code__in=codes).delete()
        have = set(product.barcodes.values_list("code", flat=True))
        Barcode.objects.bulk_create(
            [Barcode(company_id=product.company_id, product=product, code=code) for code in codes if code not in have]
        )
        return product

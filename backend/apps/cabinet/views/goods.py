import csv

from django.contrib import messages
from django.db.models import Exists, F, OuterRef, Q
from django.http import HttpResponse, JsonResponse
from django.shortcuts import get_object_or_404, redirect, render

from catalog.models import Product
from companies.access import own_locations, visible_locations
from companies.models import Location
from stock import reports
from stock.models import Movement, Stock

from ..forms import ProductForm
from .common import cabinet, paginate, period_from, search_products, to_int


def with_category(request, products):
    category = to_int(request.GET.get("category"))
    return products.filter(category=category) if category else products


@cabinet()
def stock(request):
    """Главная таблица: товары по строкам, склады и магазины по столбцам."""
    # Магазин видит свой остаток первым, остальные начинают со складов.
    order = "kind" if request.user.is_store else "-kind"
    places = list(visible_locations(request.user).filter(is_active=True).order_by(order, "name"))
    chosen = to_int(request.GET.get("place"))
    columns = [p for p in places if p.pk == chosen] or places
    products = with_category(request, request.user.company.products.filter(is_active=True))
    products = search_products(products, request.GET.get("q"))
    here = Stock.objects.filter(product=OuterRef("pk"), location__in=columns)
    state = request.GET.get("state")
    if state == "some":
        products = products.filter(Exists(here.filter(qty__gt=0)))
    elif state == "low":
        products = products.filter(min_stock__gt=0).filter(Exists(here.filter(qty__lte=F("product__min_stock"))))
    elif state == "minus":
        products = products.filter(Exists(here.filter(qty__lt=0)))
    groups = []
    for kind, label in (("warehouse", "Склады"), ("store", "Магазины")):
        size = sum(p.kind == kind for p in columns)
        if size:
            groups.append({"label": label, "size": size, "kind": kind})
    groups.sort(key=lambda g: g["kind"] != columns[0].kind)
    first_of_kind = {next(i for i, p in enumerate(columns) if p.kind == g["kind"]) for g in groups}
    page = paginate(request, products)
    cells = {
        (s.product_id, s.location_id): s.qty
        for s in Stock.objects.filter(product__in=[p.pk for p in page], location__in=columns)
    }
    rows = []
    for product in page:
        values = [cells.get((product.pk, place.pk)) for place in columns]
        rows.append(
            {
                "product": product,
                "cells": [
                    {
                        "qty": v,
                        "edge": i in first_of_kind,
                        "minus": v is not None and v < 0,
                        "low": v is not None and v >= 0 and product.min_stock > 0 and v <= product.min_stock,
                    }
                    for i, v in enumerate(values)
                ],
                "total": sum(v for v in values if v),
            }
        )
    return render(
        request,
        "cabinet/stock.html",
        {
            "places": places,
            "columns": columns,
            "groups": groups,
            "rows": rows,
            "page": page,
            "chosen": chosen,
            "categories": request.user.company.categories.all(),
        },
    )


@cabinet()
def goods(request):
    """Сколько пришло, сколько отправлено в магазины, сколько осталось и продано."""
    user = request.user
    places = visible_locations(user)
    warehouses = places.filter(kind=Location.Kind.WAREHOUSE)
    stores = places.filter(kind=Location.Kind.STORE)
    period, days = period_from(request)
    products = search_products(with_category(request, user.company.products.all()), request.GET.get("q"))
    if request.GET.get("format") == "csv":
        return goods_csv(user, products, warehouses, stores, period)
    page = paginate(request, products)
    return render(
        request,
        "cabinet/goods.html",
        {
            "rows": reports.goods_flow(page, warehouses, stores, period),
            "page": page,
            "period": period,
            "days": days,
            "categories": user.company.categories.all(),
        },
    )


def csv_text(value: str) -> str:
    """Excel выполнит ячейку, которая начинается как формула."""
    return "'" + value if value[:1] in "=+-@\t\r" and value else value


def goods_csv(user, products, warehouses, stores, period):
    response = HttpResponse(content_type="text/csv; charset=utf-8")
    response["Content-Disposition"] = f'attachment; filename="ombor-{period.first}-{period.last}.csv"'
    response.write("﻿")
    writer = csv.writer(response, delimiter=";")
    header = ["Товар", "Артикул", "Ед."]
    if not user.is_store:
        header.append("Пришло на склады за период")
    header += [
        "Отгружено в магазины за период",
        "На складах сейчас",
        "В пути сейчас",
        "В магазинах сейчас",
        "Продано сегодня",
        "Продано за 7 дней",
        "Продано за 30 дней",
        "Продано за период",
    ]
    writer.writerow(header)

    def number(value):
        return f"{value.normalize():f}".replace(".", ",") if value else "0"

    for row in reports.goods_flow(products, warehouses, stores, period):
        cells = [csv_text(row.product.name), csv_text(row.product.sku), row.product.get_unit_display()]
        if not user.is_store:
            cells.append(number(row.received))
        cells += map(
            number,
            [
                row.shipped,
                row.in_warehouses,
                row.in_transit,
                row.in_stores,
                row.sold["day"],
                row.sold["week"],
                row.sold["month"],
                row.sold["period"],
            ],
        )
        writer.writerow(cells)
    return response


@cabinet("company", "warehouse")
def products(request):
    items = with_category(request, request.user.company.products.select_related("category"))
    items = items.filter(is_active=request.GET.get("state") != "off")
    items = search_products(items, request.GET.get("q")).prefetch_related("barcodes")
    return render(
        request,
        "cabinet/products.html",
        {"page": paginate(request, items), "categories": request.user.company.categories.all()},
    )


@cabinet("company", "warehouse")
def product_edit(request, pk=None):
    company = request.user.company
    product = get_object_or_404(Product, pk=pk, company=company) if pk else Product(company=company)
    form = ProductForm(request.POST or None, instance=product)
    if request.method == "POST" and form.is_valid():
        form.save()
        messages.success(request, f"Товар «{product}» сохранён.")
        if "more" in request.POST:
            return redirect("products_new")
        return redirect("products")
    context = {"form": form, "product": product, "categories": company.categories.all()}
    if pk:
        places = own_locations(request.user)
        context["stock"] = product.stock.filter(location__in=places).select_related("location")
        context["journal"] = Movement.objects.filter(product=product, location__in=places).select_related(
            "location", "user"
        )[:50]
    return render(request, "cabinet/product_edit.html", context)


@cabinet()
def lookup(request):
    """Поиск товара для строк документа. place показывает остаток в выбранном месте."""
    user, text = request.user, request.GET.get("q", "").strip()
    found = user.company.products.filter(is_active=True)
    ids = [to_int(x) for x in request.GET.get("ids", "").split(",") if x][:500]
    if ids:
        found = found.filter(pk__in=ids)
    else:
        exact = found.filter(Q(barcodes__code=text) | Q(sku__iexact=text)).distinct() if text else found
        found = (exact if text and exact.exists() else search_products(found, text))[:12]
    found = list(found)
    place = visible_locations(user).filter(pk=to_int(request.GET.get("place"))).first()
    amounts = (
        dict(Stock.objects.filter(location=place, product__in=found).values_list("product_id", "qty")) if place else {}
    )
    return JsonResponse(
        {
            "products": [
                {
                    "id": p.pk,
                    "name": p.name,
                    "sku": p.sku,
                    "unit": p.get_unit_display(),
                    "whole": p.whole_only,
                    "cost": "" if user.is_store else f"{p.cost_price.normalize():f}",
                    "stock": f"{amounts.get(p.pk, 0):f}" if place else None,
                }
                for p in found
            ]
        }
    )

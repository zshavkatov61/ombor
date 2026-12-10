from django.db.models import Count, F, Q
from django.shortcuts import render

from companies.access import own_locations, visible_locations
from companies.models import Location
from stock import reports
from stock.models import Stock, Transfer
from stock.reports import Period

from .common import cabinet

PERIODS = [("Сегодня", 1), ("7 дней", 7), ("30 дней", 30)]


def low_stock(places):
    return (
        Stock.objects.filter(
            location__in=places,
            product__is_active=True,
            product__min_stock__gt=0,
            qty__lte=F("product__min_stock"),
        )
        .select_related("product", "location")
        .order_by("qty", "product__name")
    )


@cabinet()
def home(request):
    user = request.user
    places = own_locations(user).filter(is_active=True)
    # Порядок задан явно: вместе с annotate(Count) сортировка из Meta не действует.
    transfers = Transfer.objects.select_related("source", "target").annotate(lines=Count("items")).order_by("id")
    context = {
        "to_ship": transfers.filter(source__in=places, status=Transfer.Status.REQUESTED)[:10],
        "to_receive": transfers.filter(target__in=places, status=Transfer.Status.SHIPPED)[:10],
        "low": low_stock(places)[:10],
        "low_count": low_stock(places).count(),
        "negative_count": Stock.objects.filter(location__in=places, qty__lt=0).count(),
    }
    if user.is_warehouse:
        context["partners"] = visible_locations(user).filter(kind=Location.Kind.STORE, is_active=True)
        return render(request, "cabinet/home_warehouse.html", context)

    stores = places.filter(kind=Location.Kind.STORE)
    context["totals"] = [
        {"label": label, "days": days, **reports.sales_total(stores, Period.last_days(days))} for label, days in PERIODS
    ]
    context["chart"] = reports.sales_by_day(stores, Period.last_days(30))
    if user.is_store:
        context["waiting"] = transfers.filter(target=user.location_id, status=Transfer.Status.REQUESTED)[:10]
        return render(request, "cabinet/home_store.html", context)

    by_period = [reports.sales_by_store(stores, Period.last_days(days)) for _, days in PERIODS]
    context["stores"] = [
        {"place": store, "revenue": [by_period[i].get(store.pk, 0) for i in range(3)]}
        for store in stores.annotate(kassas=Count("devices", filter=Q(devices__is_active=True))).order_by("name")
    ]
    context["has_places"] = places.exists()
    context["has_products"] = user.company.products.exists()
    return render(request, "cabinet/home_company.html", context)

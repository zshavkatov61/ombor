from django.shortcuts import get_object_or_404, render

from companies.access import own_locations
from companies.models import Location
from sales.models import Sale
from stock import reports

from .common import cabinet, paginate, period_from, to_int


@cabinet("company", "store")
def sales(request):
    stores = own_locations(request.user).filter(kind=Location.Kind.STORE)
    chosen = stores.filter(pk=to_int(request.GET.get("store"))).first()
    scope = stores.filter(pk=chosen.pk) if chosen else stores
    period, days = period_from(request, default=7)
    revenue = reports.sales_by_store(scope, period)
    receipts = Sale.objects.filter(store__in=scope, sold_at__gte=period.start, sold_at__lt=period.end).select_related(
        "store", "cashier", "shift__device"
    )
    return render(
        request,
        "cabinet/sales.html",
        {
            "stores": stores,
            "chosen": chosen,
            "period": period,
            "days": days,
            "total": reports.sales_total(scope, period),
            "chart": reports.sales_by_day(scope, period) if period.days > 1 else [],
            "by_store": sorted(((s, revenue.get(s.pk, 0)) for s in scope), key=lambda pair: -pair[1]),
            "top": reports.top_products(scope, period),
            "page": paginate(request, receipts),
        },
    )


@cabinet("company", "store")
def sale_detail(request, pk):
    sale = get_object_or_404(
        Sale.objects.select_related("store", "cashier", "shift__device", "origin"),
        pk=pk,
        store__in=own_locations(request.user),
    )
    return render(request, "cabinet/sale_detail.html", {"sale": sale})

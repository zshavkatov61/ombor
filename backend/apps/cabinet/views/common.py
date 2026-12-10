from datetime import date
from functools import wraps

from django.contrib.auth.views import redirect_to_login
from django.core.exceptions import PermissionDenied
from django.core.paginator import Paginator
from django.db.models import Q
from django.shortcuts import redirect
from django.utils import timezone

from stock.reports import Period

PAGE_SIZE = 50


def cabinet(*roles):
    """Доступ только вошедшим пользователям компании, при необходимости с нужной ролью."""

    def decorator(view):
        @wraps(view)
        def wrapper(request, *args, **kwargs):
            user = request.user
            if not user.is_authenticated:
                return redirect_to_login(request.get_full_path())
            if not user.company_id:
                return redirect("admin:index")
            if not user.company.is_active or (user.location_id and not user.location.is_active):
                raise PermissionDenied("Доступ приостановлен.")
            if roles and user.role not in roles:
                raise PermissionDenied
            return view(request, *args, **kwargs)

        return wrapper

    return decorator


def paginate(request, queryset, size=PAGE_SIZE):
    return Paginator(queryset, size).get_page(request.GET.get("page"))


def search_products(queryset, text):
    text = (text or "").strip()
    if not text:
        return queryset
    for word in text.split()[:6]:
        queryset = queryset.filter(
            Q(name__icontains=word) | Q(sku__icontains=word) | Q(barcodes__code__startswith=word)
        )
    return queryset.distinct()


def _parse_day(value):
    try:
        return date.fromisoformat(value or "")
    except ValueError:
        return None


def period_from(request, default=30):
    """?days=7 либо ?from=2026-12-01&to=2026-12-08. Возвращает период и выбранную кнопку."""
    first, last = _parse_day(request.GET.get("from")), _parse_day(request.GET.get("to"))
    if first or last:
        today = timezone.localdate()
        last = min(last or today, today)
        first = min(first or last, last)
        if (last - first).days > 366:
            first = last.replace(day=1)
        return Period(first, last), None
    days = request.GET.get("days")
    days = int(days) if days in {"1", "7", "30"} else default
    return Period.last_days(days), days


def posted_lines(request):
    """Строки документа из повторяющихся полей product / qty / cost."""
    products, qtys = request.POST.getlist("product"), request.POST.getlist("qty")
    costs = request.POST.getlist("cost") or [None] * len(products)
    if not len(products) == len(qtys) == len(costs):
        return []  # обрезанная форма: пустой документ вернёт понятную ошибку, а не потеряет строки
    return [{"product": p, "qty": q, "cost": c} for p, q, c in zip(products, qtys, costs, strict=True)]


def to_int(value):
    try:
        return int(value)
    except (TypeError, ValueError):
        return 0

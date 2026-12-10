from decimal import Decimal

from django import template

register = template.Library()
NBSP = " "


def _group(number: Decimal, places: int) -> str:
    text = f"{number:,.{places}f}"
    if places:
        text = text.rstrip("0").rstrip(".")
    return text.replace(",", NBSP).replace(".", ",").replace("-", "−")


@register.filter
def qty(value):
    """12.500 -> 12,5"""
    return "" if value is None else _group(Decimal(value), 3)


@register.filter
def money(value):
    """1234567.00 -> 1 234 567"""
    return "" if value is None else _group(Decimal(value), 2)


@register.filter
def rounded(value):
    """Для сводок: до целых сумов."""
    return "" if value is None else _group(Decimal(value), 0)


@register.filter
def plain(value):
    """Число для value="" у <input type="number">: без пробелов и лишних нулей."""
    if value is None or value == "":
        return ""
    return f"{Decimal(value).normalize():f}"


@register.filter
def at(mapping, key):
    return mapping.get(key)


@register.simple_tag(takes_context=True)
def query(context, **changes):
    """Текущий адрес с изменёнными параметрами: фильтры не теряются при листании."""
    params = context["request"].GET.copy()
    for key, value in changes.items():
        if value in (None, ""):
            params.pop(key, None)
        else:
            params[key] = value
    return "?" + params.urlencode()


@register.filter
def peak(chart):
    return max((day["revenue"] for day in chart), default=0)

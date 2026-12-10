from django.db.models import Q

from stock.models import Transfer

# (имя адреса, подпись, роли). Активный пункт определяется по первому слову имени адреса.
MENU = [
    ("home", "Обзор", {"company", "warehouse", "store"}),
    ("stock", "Остатки", {"company", "warehouse", "store"}),
    ("transfers", "Перемещения", {"company", "warehouse", "store"}),
    ("receipts", "Приход", {"company", "warehouse"}),
    ("sales", "Продажи", {"company", "store"}),
    ("goods", "Движение товаров", {"company", "warehouse", "store"}),
    ("products", "Товары", {"company", "warehouse"}),
    ("adjustments", "Списания и пересчёт", {"company", "warehouse", "store"}),
    ("places", "Склады и магазины", {"company"}),
]


def navigation(request):
    user = getattr(request, "user", None)
    if user is None or not user.is_authenticated or not user.company_id:
        return {}
    current = (request.resolver_match.url_name or "") if request.resolver_match else ""
    waiting = Transfer.objects.filter(company_id=user.company_id)
    if user.is_company:
        waiting = waiting.filter(status=Transfer.Status.REQUESTED)
    else:
        waiting = waiting.filter(
            Q(status=Transfer.Status.REQUESTED, source=user.location_id)
            | Q(status=Transfer.Status.SHIPPED, target=user.location_id)
        )
    count = waiting.count()
    return {
        "menu": [
            {
                "url": name,
                "label": label,
                "active": current.split("_")[0] == name,
                "count": count if name == "transfers" else 0,
            }
            for name, label, roles in MENU
            if user.role in roles
        ]
    }

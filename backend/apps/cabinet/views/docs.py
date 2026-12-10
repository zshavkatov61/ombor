"""Документы: приход, перемещения, списания и пересчёт."""

from django.contrib import messages
from django.db.models import Count, F, Q, Sum
from django.http import Http404
from django.shortcuts import get_object_or_404, redirect, render
from django.views.decorators.http import require_POST

from companies.access import can_act_for, own_locations, visible_locations
from companies.models import Location
from stock import services
from stock.models import Adjustment, Receipt, Stock, Supplier, Transfer
from stock.services import OperationError

from .common import cabinet, paginate, posted_lines, to_int


def pick(queryset, value):
    return queryset.filter(pk=to_int(value)).first()


# --- Приход ---


@cabinet("company", "warehouse")
def receipts(request):
    items = (
        Receipt.objects.filter(warehouse__in=own_locations(request.user))
        .select_related("warehouse", "supplier", "created_by")
        .annotate(lines=Count("items"), total=Sum(F("items__qty") * F("items__cost")))
        .order_by("-id")
    )
    return render(request, "cabinet/receipts.html", {"page": paginate(request, items)})


@cabinet("company", "warehouse")
def receipt_new(request):
    user = request.user
    warehouses = own_locations(user).filter(kind=Location.Kind.WAREHOUSE, is_active=True)
    context = {
        "warehouses": warehouses,
        "suppliers": user.company.suppliers.all(),
        "lines": [],
        "chosen": warehouses.first(),
    }
    if request.method == "POST":
        warehouse = pick(warehouses, request.POST.get("warehouse"))
        name = request.POST.get("supplier", "").strip()[:200]
        try:
            if warehouse is None:
                raise OperationError("Выберите склад.")
            supplier = Supplier.objects.get_or_create(company=user.company, name=name)[0] if name else None
            receipt = services.create_receipt(
                user,
                warehouse,
                posted_lines(request),
                supplier=supplier,
                comment=request.POST.get("comment", ""),
            )
            messages.success(request, f"Приход №{receipt.number} проведён, товар на складе.")
            return redirect("receipts_detail", receipt.pk)
        except OperationError as e:
            context.update(error=e, lines=posted_lines(request), chosen=warehouse)
    return render(request, "cabinet/receipt_new.html", context)


@cabinet("company", "warehouse")
def receipt_detail(request, pk):
    receipt = get_object_or_404(
        Receipt.objects.select_related("warehouse", "supplier", "created_by"),
        pk=pk,
        warehouse__in=own_locations(request.user),
    )
    items = receipt.items.select_related("product")
    return render(
        request,
        "cabinet/receipt_detail.html",
        {"receipt": receipt, "items": items, "total": sum(i.total for i in items)},
    )


@cabinet("company", "warehouse")
@require_POST
def receipt_cancel(request, pk):
    get_object_or_404(Receipt, pk=pk, warehouse__in=own_locations(request.user))
    try:
        services.cancel_receipt(request.user, pk)
        messages.success(request, "Приход отменён, товар снят с остатка.")
    except OperationError as e:
        messages.error(request, f"Отменить нельзя. {e}")
    return redirect("receipts_detail", pk)


# --- Перемещения ---


def my_transfers(user):
    places = own_locations(user)
    return Transfer.objects.filter(Q(source__in=places) | Q(target__in=places)).distinct()


@cabinet()
def transfers(request):
    user = request.user
    items = my_transfers(user).select_related("source", "target", "created_by")
    counts = dict(items.order_by().values_list("status").annotate(n=Count("id", distinct=True)))
    status = request.GET.get("status")
    if status in Transfer.Status.values:
        items = items.filter(status=status)
    place = to_int(request.GET.get("place"))
    if place:
        items = items.filter(Q(source=place) | Q(target=place))
    return render(
        request,
        "cabinet/transfers.html",
        {
            "page": paginate(request, items.annotate(lines=Count("items")).order_by("-id")),
            "statuses": [(v, label, counts.get(v, 0)) for v, label in Transfer.Status.choices],
            "places": visible_locations(user),
        },
    )


@cabinet()
def transfer_new(request):
    """mode=request: магазин заказывает. mode=ship: отправитель сразу отгружает."""
    user = request.user
    mode = request.GET.get("mode")
    if mode not in {"request", "ship"}:
        mode = "request" if user.is_store else "ship"
    if mode == "request" and user.is_warehouse:
        raise Http404
    own = own_locations(user).filter(is_active=True)
    partners = visible_locations(user).filter(is_active=True)
    if mode == "request":
        sources = partners.filter(kind=Location.Kind.WAREHOUSE)
        targets = own.filter(kind=Location.Kind.STORE)
    else:
        sources = own
        if user.is_warehouse:
            # Склад отгружает подключённым магазинам и другим складам компании.
            targets = (
                Location.objects.filter(company=user.company, is_active=True)
                .filter(Q(warehouses=user.location_id) | Q(kind=Location.Kind.WAREHOUSE))
                .exclude(pk=user.location_id)
                .distinct()
            )
        else:
            targets = partners.exclude(pk=user.location_id) if user.location_id else partners
    data = request.POST if request.method == "POST" else request.GET
    source, target = pick(sources, data.get("source")), pick(targets, data.get("target"))
    context = {
        "mode": mode,
        "sources": sources,
        "targets": targets,
        "source": source or (sources.first() if sources.count() == 1 else None),
        "target": target or (targets.first() if targets.count() == 1 else None),
        "lines": [{"product": p, "qty": ""} for p in request.GET.getlist("product") if to_int(p)],
    }
    if request.method == "POST":
        try:
            if source is None or target is None:
                raise OperationError("Выберите, откуда и куда.")
            comment = request.POST.get("comment", "")
            if mode == "request":
                transfer = services.request_transfer(user, target, source, posted_lines(request), comment=comment)
                messages.success(request, f"Заявка №{transfer.number} отправлена на «{source}».")
            else:
                transfer = services.create_shipment(user, source, target, posted_lines(request), comment=comment)
                messages.success(request, f"Отгрузка №{transfer.number} в пути. «{target}» подтвердит приёмку.")
            return redirect("transfers_detail", transfer.pk)
        except OperationError as e:
            context.update(error=e, lines=posted_lines(request))
    return render(request, "cabinet/transfer_new.html", context)


@cabinet()
def transfer_detail(request, pk):
    user = request.user
    transfer = get_object_or_404(
        my_transfers(user).select_related("source", "target", "created_by", "shipped_by", "received_by"),
        pk=pk,
    )
    S = Transfer.Status
    from_us, to_us = can_act_for(user, transfer.source), can_act_for(user, transfer.target)
    can = {
        "ship": transfer.status == S.REQUESTED and from_us,
        "reject": transfer.status == S.REQUESTED and from_us,
        "receive": transfer.status == S.SHIPPED and to_us,
        "cancel": (transfer.status == S.REQUESTED and to_us) or (transfer.status == S.SHIPPED and from_us),
    }
    posted, error = {}, None
    if request.method == "POST":
        action = request.POST.get("action")
        if not can.get(action):
            raise Http404
        posted = {k[4:]: v for k, v in request.POST.items() if k.startswith("qty_")}
        try:
            if action == "ship":
                services.ship_transfer(user, pk, posted)
                messages.success(request, "Отгружено. Магазин подтвердит приёмку.")
            elif action == "receive":
                services.receive_transfer(user, pk, posted)
                messages.success(request, f"Принято, товар на остатке «{transfer.target}».")
            elif action == "reject":
                services.reject_transfer(user, pk, request.POST.get("reason", ""))
                messages.success(request, "Заявка отклонена.")
            else:
                services.cancel_transfer(user, pk)
                messages.success(request, "Документ отменён.")
            return redirect("transfers_detail", pk)
        except OperationError as e:
            error = e
    items = list(transfer.items.select_related("product"))
    available = {}
    if can["ship"]:
        available = dict(
            Stock.objects.filter(location=transfer.source, product__in=[i.product_id for i in items]).values_list(
                "product_id", "qty"
            )
        )
    for item in items:
        item.available = available.get(item.product_id, 0)
        default = max(min(item.requested_qty, item.available), 0) if can["ship"] else item.shipped_qty
        item.value = posted.get(str(item.pk), "" if default is None else f"{default.normalize():f}" if default else "0")
    return render(
        request,
        "cabinet/transfer_detail.html",
        {
            "transfer": transfer,
            "items": items,
            "can": can,
            "error": error,
            "has_shortage": any(i.shortage for i in items),
            "requested": any(i.requested_qty is not None for i in items),
        },
    )


# --- Списания и пересчёт ---


@cabinet()
def adjustments(request):
    items = (
        Adjustment.objects.filter(location__in=own_locations(request.user))
        .select_related("location", "created_by")
        .annotate(lines=Count("items"))
        .order_by("-id")
    )
    return render(request, "cabinet/adjustments.html", {"page": paginate(request, items)})


@cabinet()
def adjustment_new(request, kind):
    places = own_locations(request.user).filter(is_active=True)
    context = {
        "kind": kind,
        "places": places,
        "lines": [],
        "chosen": places.first() if places.count() == 1 else None,
    }
    if request.method == "POST":
        place = pick(places, request.POST.get("place"))
        try:
            if place is None:
                raise OperationError("Выберите склад или магазин.")
            doc = services.create_adjustment(
                request.user, place, kind, posted_lines(request), reason=request.POST.get("reason", "")
            )
            messages.success(request, f"{doc.get_kind_display()} №{doc.number}: остатки обновлены.")
            return redirect("adjustments_detail", doc.pk)
        except OperationError as e:
            context.update(error=e, lines=posted_lines(request), chosen=place)
    return render(request, "cabinet/adjustment_new.html", context)


@cabinet()
def adjustment_detail(request, pk):
    doc = get_object_or_404(
        Adjustment.objects.select_related("location", "created_by"),
        pk=pk,
        location__in=own_locations(request.user),
    )
    return render(
        request,
        "cabinet/adjustment_detail.html",
        {"doc": doc, "items": doc.items.select_related("product")},
    )

from datetime import timedelta

from django.contrib.auth import authenticate
from django.db.models import Q
from django.shortcuts import get_object_or_404
from django.utils import timezone
from django.utils.dateparse import parse_datetime

from rest_framework.decorators import api_view, authentication_classes, permission_classes
from rest_framework.exceptions import ParseError
from rest_framework.response import Response

from catalog.models import Product
from companies.models import Device
from releases.models import KassaRelease, version_key
from sales.services import parse_uuid, save_sale, save_shift
from stock import services
from stock.models import Stock, Transfer
from stock.services import OperationError
from users import limits

from .auth import issue_token

CATALOG_PAGE = 1000
# Товар, сохранённый в ещё не завершённой транзакции, получит updated_at раньше, чем станет
# виден. Поэтому курсор отстаёт от текущего времени, а касса спокойно получает повторы.
CATALOG_LAG = timedelta(minutes=2)
SYNC_LIMIT = 200


def body(request) -> dict:
    if not isinstance(request.data, dict):
        raise ParseError("Ожидается объект JSON.")
    return request.data


def error(message, status=400):
    return Response({"error": str(message)}, status=status)


@api_view(["POST"])
def logout(request):
    """Касса выходит: сервер забывает её сессию."""
    request.auth.session.delete()
    return Response({"ok": True})


@api_view(["POST"])
@authentication_classes([])
@permission_classes([])
def login(request):
    data = body(request)
    username, password = str(data.get("username") or ""), str(data.get("password") or "")
    if limits.is_blocked(request, username):
        return error(limits.MESSAGE, 429)
    user = authenticate(request, username=username, password=password)
    if user is None:
        limits.note_failure(request, username)
        return error("Неверный логин или пароль.", 401)
    limits.reset(request, username)
    if not user.is_store:
        return error("В кассу входят под аккаунтом магазина.", 403)
    store = user.location
    if not store.is_active or not store.company.is_active:
        return error("Магазин закрыт.", 403)
    try:
        uuid = parse_uuid(data.get("device_uuid"), "номер кассы")
    except OperationError as e:
        return error(e)
    name = str(data.get("device_name") or "Касса").strip()[:100] or "Касса"
    device, _ = Device.objects.get_or_create(uuid=uuid, defaults={"store": store, "name": name})
    if device.store_id != store.pk:
        return error(f"Эта касса привязана к другому магазину: «{device.store}».", 403)
    if not device.is_active:
        return error("Кассу отключили в кабинете компании.", 403)
    device.app_version = str(data.get("app_version") or "")[:20]
    device.last_seen = timezone.now()
    device.save(update_fields=["app_version", "last_seen"])
    return Response(
        {
            "token": issue_token(request, device, user),
            "company": {"name": store.company.name, "tin": store.company.tin},
            "store": {"id": store.pk, "name": store.name, "address": store.address},
            "cashier": user.display_name,
            "device": device.name,
        }
    )


@api_view(["GET"])
def catalog(request):
    """Изменения каталога с прошлого раза. Без cursor отдаёт весь каталог."""
    qs = Product.objects.filter(company_id=request.user.company_id)
    cursor = request.query_params.get("cursor")
    if cursor:
        stamp, _, last_id = cursor.partition("|")
        try:
            moment, last_id = parse_datetime(stamp), int(last_id or 0)
        except ValueError:
            moment = None
        if moment is None or timezone.is_naive(moment):
            return error("Неверный курсор.")
        qs = qs.filter(Q(updated_at__gt=moment) | Q(updated_at=moment, pk__gt=last_id))
    rows = list(qs.order_by("updated_at", "pk").prefetch_related("barcodes")[: CATALOG_PAGE + 1])
    more = len(rows) > CATALOG_PAGE
    rows = rows[:CATALOG_PAGE]
    if rows:
        edge = timezone.now() - CATALOG_LAG
        last = rows[-1]
        if not more and last.updated_at > edge:
            cursor = f"{edge.isoformat()}|0"
        else:
            cursor = f"{last.updated_at.isoformat()}|{last.pk}"
    return Response(
        {
            "products": [
                {
                    "id": p.pk,
                    "name": p.name,
                    "sku": p.sku,
                    "unit": p.get_unit_display(),
                    "whole": p.whole_only,
                    "price": str(p.sale_price),
                    "barcodes": [b.code for b in p.barcodes.all()],
                    "mxik": p.mxik,
                    "package_code": p.package_code,
                    "vat": p.vat_percent,
                    "is_marked": p.is_marked,
                    "active": p.is_active,
                }
                for p in rows
            ],
            "cursor": cursor or "",
            "more": more,
        }
    )


def stock_map(location):
    rows = Stock.objects.filter(location=location).exclude(qty=0).values_list("product_id", "qty")
    return {str(pk): str(qty) for pk, qty in rows}


@api_view(["GET"])
def stock(request):
    """Остатки своего магазина и подключённых складов одним ответом."""
    store = request.auth.store
    latest = KassaRelease.latest()
    return Response(
        {
            "store": stock_map(store),
            "warehouses": [
                {"id": w.pk, "name": w.name, "phone": w.phone, "stock": stock_map(w)}
                for w in store.warehouses.filter(is_active=True)
            ],
            # Касса сравнивает со своей версией и сразу проверяет обновление.
            "kassa_version": latest.version if latest else "",
        }
    )


@api_view(["GET"])
@authentication_classes([])
@permission_classes([])
def kassa_update(request):
    """Обновление для updater-а Tauri: 204, если обновлять нечего.

    Открыт без входа: экран входа тоже проверяет обновления. Установщик кассы не секрет,
    а подменить его нельзя: касса проверяет подпись нашим ключом.
    """
    current = request.GET.get("version", "")
    if request.GET.get("target") != "windows" or request.GET.get("arch") != "x86_64":
        return Response(status=204)
    latest = KassaRelease.latest()
    if latest is None or version_key(latest.version) <= version_key(current):
        return Response(status=204)
    return Response(
        {
            "version": latest.version,
            "notes": latest.notes,
            "pub_date": latest.created_at.isoformat(),
            "url": request.build_absolute_uri(latest.installer.url),
            "signature": latest.signature,
        }
    )


@api_view(["POST"])
def sync(request):
    """Смены и чеки с кассы. Ошибка в одном чеке не мешает принять остальные."""
    data, device = body(request), request.auth
    result = {"shifts": {}, "sales": {}}
    for key, save in (("shifts", save_shift), ("sales", save_sale)):
        rows = data.get(key) or []
        if not isinstance(rows, list) or len(rows) > SYNC_LIMIT:
            return error(f"За один раз не больше {SYNC_LIMIT} записей.")
        for row in rows:
            if not isinstance(row, dict):
                return error("Неверный формат данных.")
            try:
                save(device, request.user, row)
                result[key][str(row.get("uuid"))] = None
            except OperationError as e:
                result[key][str(row.get("uuid"))] = str(e)
    return Response(result)


def transfer_json(t: Transfer, store) -> dict:
    return {
        "id": t.pk,
        "number": t.number,
        "status": t.status,
        "status_label": t.get_status_display(),
        "incoming": t.target_id == store.pk,
        "partner": t.source.name if t.target_id == store.pk else t.target.name,
        "comment": t.comment,
        "reject_reason": t.reject_reason,
        "created_at": t.created_at.isoformat(),
        "items": [
            {
                "id": i.pk,
                "product": i.product_id,
                "name": i.product.name,
                "unit": i.product.get_unit_display(),
                "requested": None if i.requested_qty is None else str(i.requested_qty),
                "shipped": None if i.shipped_qty is None else str(i.shipped_qty),
                "received": None if i.received_qty is None else str(i.received_qty),
            }
            for i in t.items.all()
        ],
    }


def store_transfers(store):
    return (
        Transfer.objects.filter(Q(source=store) | Q(target=store))
        .select_related("source", "target")
        .prefetch_related("items__product")
    )


@api_view(["GET", "POST"])
def transfers(request):
    store = request.auth.store
    if request.method == "GET":
        return Response({"transfers": [transfer_json(t, store) for t in store_transfers(store)[:100]]})
    data = body(request)
    try:
        uuid = parse_uuid(data.get("uuid"), "uuid заявки")
        existing = store_transfers(store).filter(uuid=uuid).first()
        if existing:
            return Response(transfer_json(existing, store))
        warehouse = store.warehouses.filter(pk=data.get("warehouse") or 0).first()
        if warehouse is None:
            return error("Магазин не подключён к этому складу.")
        created = services.request_transfer(
            request.user,
            store,
            warehouse,
            data.get("items"),
            comment=str(data.get("comment") or ""),
            uuid=uuid,
        )
    except (OperationError, ValueError, TypeError) as e:
        return error(e if isinstance(e, OperationError) else "Неверный формат данных.")
    return Response(transfer_json(store_transfers(store).get(pk=created.pk), store), status=201)


@api_view(["POST"])
def transfer_action(request, pk, action):
    store = request.auth.store
    get_object_or_404(store_transfers(store), pk=pk)
    try:
        if action == "receive":
            quantities = body(request).get("quantities") or {}
            if not isinstance(quantities, dict):
                return error("Неверный формат данных.")
            services.receive_transfer(request.user, pk, quantities)
        else:
            services.cancel_transfer(request.user, pk)
    except OperationError as e:
        return error(e)
    return Response(transfer_json(store_transfers(store).get(pk=pk), store))

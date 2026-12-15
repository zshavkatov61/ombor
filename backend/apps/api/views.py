from datetime import timedelta
from decimal import Decimal, InvalidOperation
from functools import wraps

from django.contrib.auth import authenticate
from django.db import IntegrityError, transaction
from django.db.models import Count, Q
from django.shortcuts import get_object_or_404
from django.utils import timezone
from django.utils.dateparse import parse_datetime

from rest_framework.decorators import api_view, authentication_classes, permission_classes
from rest_framework.exceptions import ParseError
from rest_framework.response import Response

from catalog.models import Barcode, Product
from companies.models import Device
from releases.models import KassaRelease, version_key
from sales.services import parse_uuid, save_sale, save_shift
from stock import services
from stock.models import Receipt, Stock, Supplier, Transfer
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


def only(kind):
    """Запрос только для программы магазина (store) или склада (warehouse)."""

    def decorator(view):
        @wraps(view)
        def wrapper(request, *args, **kwargs):
            if request.auth.location.kind != kind:
                what = "кассе магазина" if kind == "store" else "программе склада"
                return error(f"Это доступно только {what}.", 403)
            return view(request, *args, **kwargs)

        return wrapper

    return decorator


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
    if user.is_company:
        return error("В программу входят под аккаунтом магазина или склада.", 403)
    place = user.location
    if not place.is_active or not place.company.is_active:
        return error(f"{place.get_kind_display()} закрыт.", 403)
    try:
        uuid = parse_uuid(data.get("device_uuid"), "номер компьютера")
    except OperationError as e:
        return error(e)
    name = str(data.get("device_name") or "").strip()[:100] or ("Касса" if place.is_store else "Склад")
    device, _ = Device.objects.get_or_create(uuid=uuid, defaults={"location": place, "name": name})
    if device.location_id != place.pk:
        return error(f"Этот компьютер привязан к другому месту: «{device.location}».", 403)
    if not device.is_active:
        return error("Этот компьютер отключили в кабинете компании.", 403)
    device.app_version = str(data.get("app_version") or "")[:20]
    device.last_seen = timezone.now()
    device.save(update_fields=["app_version", "last_seen"])
    about = {"id": place.pk, "name": place.name, "address": place.address, "kind": place.kind}
    return Response(
        {
            "token": issue_token(request, device, user),
            "role": place.kind,
            "company": {"name": place.company.name, "tin": place.company.tin},
            "place": about,
            # Старые кассы читают «store».
            "store": about,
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
    return Response({"products": [product_json(p) for p in rows], "cursor": cursor or "", "more": more})


def product_json(p: Product) -> dict:
    return {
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


def stock_map(location):
    rows = Stock.objects.filter(location=location).exclude(qty=0).values_list("product_id", "qty")
    return {str(pk): str(qty) for pk, qty in rows}


@api_view(["GET"])
def stock(request):
    """Остатки своего места, а магазину ещё и подключённых складов, одним ответом."""
    place = request.auth.location
    latest = KassaRelease.latest()
    own = stock_map(place)
    return Response(
        {
            "own": own,
            "store": own,  # старые кассы
            "warehouses": [
                {"id": w.pk, "name": w.name, "phone": w.phone, "stock": stock_map(w)}
                for w in place.warehouses.filter(is_active=True)
            ]
            if place.is_store
            else [],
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
@only("store")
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
@only("store")
def transfers(request):
    store = request.auth.location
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
@only("store")
def transfer_action(request, pk, action):
    store = request.auth.location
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


# --- Склад ---


def receipt_json(r: Receipt) -> dict:
    return {
        "id": r.pk,
        "uuid": str(r.uuid) if r.uuid else None,
        "number": r.number,
        "created_at": r.created_at.isoformat(),
        "supplier": r.supplier.name if r.supplier else "",
        "comment": r.comment,
        "lines": getattr(r, "line_count", None),
        "canceled": r.canceled_at is not None,
    }


@api_view(["GET", "POST"])
@only("warehouse")
def receipts(request):
    """Приходы склада. POST проводит приход со сканера; повтор с тем же uuid вернёт уже проведённый."""
    warehouse = request.auth.location
    mine = Receipt.objects.filter(warehouse=warehouse).select_related("supplier").annotate(line_count=Count("items"))
    if request.method == "GET":
        return Response({"receipts": [receipt_json(r) for r in mine[:50]]})
    data = body(request)
    try:
        uuid = parse_uuid(data.get("uuid"), "номер документа")
    except OperationError as e:
        return error(e)
    done = mine.filter(uuid=uuid).first()
    if done:
        return Response(receipt_json(done))
    items = data.get("items")
    if not isinstance(items, list) or not all(isinstance(row, dict) for row in items):
        return error("Неверный формат данных.")
    # Цену закупки со сканера не вводят: берём текущую из карточки товара.
    ids = [row.get("product") for row in items]
    costs = dict(
        Product.objects.filter(
            company_id=warehouse.company_id, pk__in=[i for i in ids if isinstance(i, int)]
        ).values_list("pk", "cost_price")
    )
    lines = [
        {**row, "cost": costs.get(row.get("product"), 0) if row.get("cost") in (None, "") else row["cost"]}
        for row in items
    ]
    name = str(data.get("supplier") or "").strip()[:200]
    try:
        with transaction.atomic():
            supplier = Supplier.objects.get_or_create(company_id=warehouse.company_id, name=name)[0] if name else None
            receipt = services.create_receipt(
                request.user, warehouse, lines, supplier=supplier, comment=str(data.get("comment") or ""), uuid=uuid
            )
    except OperationError as e:
        return error(e)
    except IntegrityError:
        # Тот же приход пришёл дважды одновременно: второй получает уже проведённый.
        done = mine.filter(uuid=uuid).first()
        if done is None:
            raise
        return Response(receipt_json(done))
    return Response(receipt_json(mine.get(pk=receipt.pk)), status=201)


@api_view(["GET"])
@only("warehouse")
def suppliers(request):
    names = Supplier.objects.filter(company_id=request.auth.location.company_id).values_list("name", flat=True)
    return Response({"suppliers": list(names[:500])})


@api_view(["POST"])
@only("warehouse")
def products(request):
    """Новый товар по штрихкоду, которого нет в каталоге. Остальное можно дополнить в кабинете."""
    data = body(request)
    company_id = request.auth.location.company_id
    name = str(data.get("name") or "").strip()[:250]
    code = str(data.get("barcode") or "").strip()[:64]
    unit = str(data.get("unit") or Product.Unit.PCS)
    if not name:
        return error("Введите название товара.")
    if unit not in Product.Unit.values:
        return error("Неизвестная единица.")
    try:
        price = Decimal(str(data.get("price") or "0").replace(" ", "").replace(",", "."))
        cost = Decimal(str(data.get("cost") or "0").replace(" ", "").replace(",", "."))
    except InvalidOperation:
        return error("Цена указана неверно.")
    if not (0 <= price < 10**11 and 0 <= cost < 10**11):
        return error("Цена указана неверно.")
    taken = Barcode.objects.filter(company_id=company_id, code=code).select_related("product").first() if code else None
    if taken:
        return Response(
            {"error": f"Штрихкод уже у товара «{taken.product}».", "product": product_json(taken.product)}, status=409
        )
    try:
        with transaction.atomic():
            product = Product.objects.create(
                company_id=company_id,
                name=name,
                unit=unit,
                sale_price=price.quantize(Decimal("0.01")),
                cost_price=cost.quantize(Decimal("0.01")),
            )
            if code:
                Barcode.objects.create(company_id=company_id, product=product, code=code)
    except IntegrityError:
        return error("Такой товар уже есть.", 409)
    return Response(product_json(product), status=201)

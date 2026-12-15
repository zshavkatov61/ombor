from django.contrib import messages
from django.db.models import Count, Q
from django.shortcuts import get_object_or_404, redirect, render
from django.views.decorators.http import require_POST

from companies.models import Device, Location
from users.models import User
from users.sessions import end_everywhere

from ..forms import AccountForm, NewPasswordForm, PlaceForm
from .common import cabinet


@cabinet("company")
def places(request):
    company = request.user.company
    items = (
        company.locations.annotate(
            people=Count("users", filter=Q(users__is_active=True), distinct=True),
            kassas=Count("devices", filter=Q(devices__is_active=True), distinct=True),
        )
        .order_by("name")
        .prefetch_related("warehouses", "stores")
    )
    form = AccountForm(request.POST or None)
    if request.method == "POST" and form.is_valid():
        user = form.save(company)
        messages.success(request, f"Вход «{user.username}» создан.")
        return redirect("places")
    return render(
        request,
        "cabinet/places.html",
        {
            "warehouses": [p for p in items if p.is_warehouse],
            "stores": [p for p in items if p.is_store],
            "owners": company.users.filter(role=User.Role.COMPANY).order_by("id"),
            "form": form,
        },
    )


@cabinet("company")
def place_new(request, kind):
    place = Location(company=request.user.company, kind=kind)
    form = PlaceForm(request.POST or None, instance=place)
    if request.method == "POST" and form.is_valid():
        form.save()
        messages.success(request, f"«{place}» создан. Теперь добавьте вход для сотрудника.")
        return redirect("places_detail", place.pk)
    return render(request, "cabinet/place_new.html", {"form": form, "place": place})


@cabinet("company")
def place_detail(request, pk):
    place = get_object_or_404(Location, pk=pk, company=request.user.company)
    which = request.POST.get("form")
    form = PlaceForm(request.POST if which == "place" else None, instance=place)
    account = AccountForm(request.POST if which == "account" else None, prefix="new")
    if which == "place" and form.is_valid():
        form.save()
        messages.success(request, "Сохранено.")
        return redirect("places_detail", pk)
    if which == "account" and account.is_valid():
        user = account.save(request.user.company, place)
        messages.success(request, f"Вход «{user.username}» создан.")
        return redirect("places_detail", pk)
    return render(
        request,
        "cabinet/place_detail.html",
        {
            "place": place,
            "title": Location.objects.get(pk=pk).name,
            "form": form,
            "account": account,
            "users": place.users.order_by("id"),
            "devices": place.devices.all(),
        },
    )


def _back(user):
    return redirect("places_detail", user.location_id) if user.location_id else redirect("places")


@cabinet("company")
def user_password(request, pk):
    target = get_object_or_404(User, pk=pk, company=request.user.company)
    form = NewPasswordForm(request.POST or None)
    if request.method == "POST" and form.is_valid():
        target.set_password(form.cleaned_data["password"])
        target.save(update_fields=["password"])
        end_everywhere(target)
        messages.success(request, f"Пароль «{target.username}» изменён. Все его сессии завершены, войти нужно заново.")
        return redirect("login") if target == request.user else _back(target)
    return render(request, "cabinet/user_password.html", {"form": form, "target": target})


@cabinet("company")
@require_POST
def user_toggle(request, pk):
    target = get_object_or_404(User, pk=pk, company=request.user.company)
    if target == request.user:
        messages.error(request, "Себя отключить нельзя.")
        return _back(target)
    target.is_active = not target.is_active
    target.save(update_fields=["is_active"])
    if not target.is_active:
        end_everywhere(target)
    messages.success(request, f"Вход «{target.username}» {'включён' if target.is_active else 'отключён'}.")
    return _back(target)


@cabinet("company")
@require_POST
def device_toggle(request, pk):
    device = get_object_or_404(Device, pk=pk, location__company=request.user.company)
    device.is_active = not device.is_active
    device.save(update_fields=["is_active"])
    messages.success(request, f"{device} {'подключена' if device.is_active else 'отключена'}.")
    return redirect("places_detail", device.location_id)

from urllib.parse import urlencode

from django.contrib import messages
from django.shortcuts import get_object_or_404, redirect, render
from django.urls import reverse
from django.views.decorators.http import require_POST

from companies.models import Location
from users import sessions as tracking

from .common import cabinet, paginate


def _filters(request):
    data = request.POST if request.method == "POST" else request.GET
    place, kind = data.get("place") or "", data.get("kind") or ""
    if not request.user.is_company or not (place == "company" or place.isdigit()):
        place = ""
    return place, kind if kind in {"web", "app"} else ""


def _chosen(request):
    """Сессии, видные пользователю, с учётом фильтров."""
    user = request.user
    web, app = tracking.web_sessions(user), tracking.app_sessions(user)
    place, kind = _filters(request)
    if place == "company":
        web, app = web.filter(user__location__isnull=True), app.none()
    elif place:
        web, app = web.filter(user__location_id=place), app.filter(device__location_id=place)
    if kind == "web":
        app = app.none()
    elif kind == "app":
        web = web.none()
    return web, app


def _back(request):
    place, kind = _filters(request)
    query = urlencode({k: v for k, v in {"place": place, "kind": kind}.items() if v})
    return redirect(reverse("sessions") + (f"?{query}" if query else ""))


@cabinet()
def sessions(request):
    web, app = _chosen(request)
    current = request.session.session_key
    rows = [
        {
            "kind": "web",
            "pk": s.pk,
            "user": s.user,
            "place": s.user.location,
            "what": tracking.describe_agent(s.user_agent),
            "ip": s.ip,
            "since": s.created_at,
            "seen": s.last_seen,
            "current": s.session_id == current,
        }
        for s in web
    ] + [
        {
            "kind": "app",
            "pk": t.pk,
            "user": t.user,
            "place": t.device.location,
            "what": f"Касса «{t.device}»" if t.device.location.is_store else f"Программа склада «{t.device}»",
            "version": t.device.app_version,
            "ip": t.ip,
            "since": t.created_at,
            "seen": t.last_seen or t.created_at,
            "current": False,
        }
        for t in app
    ]
    rows.sort(key=lambda r: (not r["current"], -r["seen"].timestamp()))
    place, kind = _filters(request)
    places = (
        Location.objects.filter(company=request.user.company).order_by("name")
        if request.user.is_company
        else Location.objects.none()
    )
    return render(
        request,
        "cabinet/sessions.html",
        {
            "page": paginate(request, rows),
            "place": place,
            "kind": kind,
            "warehouses": [p for p in places if p.is_warehouse],
            "stores": [p for p in places if p.is_store],
            "others": sum(not r["current"] for r in rows),
        },
    )


@cabinet()
@require_POST
def session_end(request, kind, pk):
    if kind == "app":
        token = get_object_or_404(tracking.app_sessions(request.user), pk=pk)
        token.delete()
        messages.success(
            request, f"Сессия кассы «{token.device}» завершена. Кассир войдёт заново, чеки на кассе не пропадут."
        )
        return _back(request)
    web = tracking.web_sessions(request.user).filter(pk=pk)
    target = get_object_or_404(web)
    if target.session_id == request.session.session_key:
        messages.error(request, "Это ваша сессия. Чтобы её закончить, нажмите «Выйти».")
    else:
        tracking.end_web(web)
        messages.success(request, f"Сессия «{target.user.username}» завершена.")
    return _back(request)


@cabinet()
@require_POST
def sessions_others(request):
    web, app = _chosen(request)
    count = tracking.end_web(web.exclude(session_id=request.session.session_key)) + tracking.end_app(app)
    messages.success(request, f"Завершено сессий: {count}." if count else "Других сессий нет.")
    return _back(request)

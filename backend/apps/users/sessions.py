"""Сессии: вход в кабинет из браузера (WebSession) и вход кассы (DeviceToken).

Компания видит и завершает сессии всех своих аккаунтов и касс, склад и магазин только свои.
"""

import ipaddress
from datetime import timedelta
from importlib import import_module

from django.conf import settings
from django.contrib.auth.signals import user_logged_in
from django.db import IntegrityError, transaction
from django.dispatch import receiver
from django.utils import timezone

from .limits import client_ip
from .models import DeviceToken, WebSession

# Чаще отметку «была на связи» не обновляем, чтобы не писать в базу на каждый запрос.
TOUCH_EVERY = timedelta(minutes=1)

BROWSERS = [
    ("YaBrowser/", "Яндекс Браузер"),
    ("Edg", "Edge"),
    ("OPR/", "Opera"),
    ("Firefox/", "Firefox"),
    ("FxiOS/", "Firefox"),
    ("Chrome/", "Chrome"),
    ("CriOS/", "Chrome"),
    ("Safari/", "Safari"),
]
# iPhone и Android раньше macOS и Linux: их строки содержат и то и другое.
SYSTEMS = [
    ("Windows", "Windows"),
    ("Android", "Android"),
    ("iPhone", "iPhone"),
    ("iPad", "iPad"),
    ("Mac OS X", "macOS"),
    ("CrOS", "ChromeOS"),
    ("Linux", "Linux"),
]


def ip_of(request):
    try:
        return str(ipaddress.ip_address(client_ip(request)))
    except ValueError:
        return None


def describe_agent(agent: str) -> str:
    """«Chrome, Windows» из строки User-Agent."""
    browser = next((name for mark, name in BROWSERS if mark in agent), "Браузер")
    system = next((name for mark, name in SYSTEMS if mark in agent), "")
    return f"{browser}, {system}" if system else browser


def track(request, user):
    """Заводит или освежает запись о сессии браузера."""
    key = request.session.session_key
    if not key:
        return
    now = timezone.now()
    seen = WebSession.objects.filter(session_id=key).values_list("last_seen", flat=True).first()
    if seen is None:
        try:
            with transaction.atomic():
                WebSession.objects.create(
                    session_id=key,
                    user=user,
                    ip=ip_of(request),
                    user_agent=request.META.get("HTTP_USER_AGENT", "")[:300],
                    created_at=now,
                    last_seen=now,
                )
        except IntegrityError:
            pass  # сессию только что завершили, или запись уже создал соседний запрос
    elif now - seen > TOUCH_EVERY:
        WebSession.objects.filter(session_id=key).update(last_seen=now, ip=ip_of(request))


@receiver(user_logged_in)
def _on_login(sender, request, user, **kwargs):
    if request is not None and hasattr(request, "session"):
        track(request, user)


class SessionTracking:
    """Отмечает активность вошедшего в кабинет. Стоит после AuthenticationMiddleware."""

    def __init__(self, get_response):
        self.get_response = get_response

    def __call__(self, request):
        if request.user.is_authenticated:
            track(request, request.user)
        return self.get_response(request)


def web_sessions(user):
    """Живые сессии кабинета, которые видит пользователь."""
    sessions = WebSession.objects.filter(
        user__company_id=user.company_id,
        user__is_active=True,
        session__expire_date__gt=timezone.now(),
    ).select_related("user__location")
    return sessions if user.is_company else sessions.filter(user__location_id=user.location_id)


def app_sessions(user):
    """Сессии программы (касс и складов), которые видит пользователь."""
    tokens = DeviceToken.objects.filter(
        device__location__company_id=user.company_id,
        device__is_active=True,
        user__is_active=True,
    ).select_related("device__location", "user")
    return tokens if user.is_company else tokens.filter(device__location_id=user.location_id)


def end_web(sessions) -> int:
    """Завершает сессии кабинета: при следующем запросе браузер попадёт на страницу входа."""
    keys = list(sessions.values_list("session_id", flat=True))
    store = import_module(settings.SESSION_ENGINE).SessionStore
    for key in keys:
        store().delete(key)
    WebSession.objects.filter(session_id__in=keys).delete()
    return len(keys)


def end_app(tokens) -> int:
    """Завершает сессии касс: касса попросит войти заново, неотправленные чеки останутся в ней."""
    return tokens.delete()[0]


def end_everywhere(user):
    """После смены пароля или отключения входа."""
    end_web(WebSession.objects.filter(user=user))
    end_app(DeviceToken.objects.filter(user=user))

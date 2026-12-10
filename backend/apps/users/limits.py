"""Защита от перебора паролей: общая для веба и кассы."""

import hashlib

from django.core.cache import cache

from common.request import get_ip_from_request

MAX_FAILURES = 10
WINDOW = 15 * 60
MESSAGE = "Слишком много попыток входа. Подождите 15 минут."


def client_ip(request) -> str:
    # Адрес клиента по правилу шаблона: первый X-Forwarded-For от внешнего прокси.
    return get_ip_from_request(request) or ""


def _key(request, username):
    raw = f"{client_ip(request)}|{username.strip().lower()}"
    return "login:" + hashlib.sha256(raw.encode()).hexdigest()


def is_blocked(request, username) -> bool:
    return cache.get(_key(request, username), 0) >= MAX_FAILURES


def note_failure(request, username):
    key = _key(request, username)
    cache.set(key, cache.get(key, 0) + 1, WINDOW)


def reset(request, username):
    cache.delete(_key(request, username))

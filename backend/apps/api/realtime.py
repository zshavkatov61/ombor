"""WebSocket кассы: основной канал связи с сервером. HTTP остаётся запасным.

Касса держит одно соединение /ws/kassa/ и шлёт по нему те же запросы, что и по HTTP:
{"type": "request", "id": 7, "method": "POST", "path": "sync", "body": {...}}.
Ответ приходит с тем же id: {"type": "response", "id": 7, "status": 200, "body": {...}}.
Запрос обрабатывают те же view из api/views.py, поэтому правила у двух каналов не расходятся.

Сервер сам сообщает кассе, что что-то поменялось: {"type": "event", "what": "stock"}.
what: stock, catalog, transfers, update (новая версия кассы), denied (сессию завершили).
"""

import io
import json
import logging

from django.conf import settings
from django.core.handlers.wsgi import WSGIRequest
from django.db import transaction
from django.urls import Resolver404, resolve
from django.utils import translation

from asgiref.sync import async_to_sync
from channels.db import database_sync_to_async
from channels.generic.websocket import AsyncJsonWebsocketConsumer
from channels.layers import get_channel_layer
from rest_framework.exceptions import AuthenticationFailed

from .auth import check_token

logger = logging.getLogger(__name__)

API_PREFIX = "/api/v1/"
ALL_KASSAS = "kassas"


def place_group(location_id) -> str:
    """Программы одного места: кассы магазина или компьютеры склада."""
    return f"place.{location_id}"


def company_group(company_id) -> str:
    return f"company.{company_id}"


def token_group(token_id) -> str:
    return f"token.{token_id}"


def device_group(device_id) -> str:
    return f"device.{device_id}"


def _send(group: str, what: str):
    layer = get_channel_layer()
    if layer is None:
        return
    try:
        async_to_sync(layer.group_send)(group, {"type": "kassa.event", "what": what})
    except Exception:
        # Без уведомления касса всё равно получит данные при очередном обмене.
        logger.warning("realtime: не удалось отправить %s в %s", what, group, exc_info=True)


def notify(group: str, what: str):
    """Сообщить кассам после фиксации транзакции: до неё изменений ещё не видно."""
    transaction.on_commit(lambda: _send(group, what))


def notify_stock(location):
    """Остаток поменялся: сообщаем программам этого места, а остаток склада ещё и подключённым магазинам."""

    def send():
        _send(place_group(location.pk), "stock")
        if location.is_warehouse:
            for store_id in location.stores.values_list("pk", flat=True):
                _send(place_group(store_id), "stock")

    transaction.on_commit(send)


def _header(scope, name: bytes) -> bytes:
    for key, value in scope.get("headers", []):
        if key == name:
            return value
    return b""


def dispatch(scope, message: dict) -> dict:
    """Выполняет запрос кассы тем же view, что обслуживает HTTP."""
    method = str(message.get("method") or "GET").upper()
    path = str(message.get("path") or "")
    if method not in {"GET", "POST"} or path.startswith("/") or ".." in path:
        return {"status": 400, "body": {"error": "Неверный запрос."}}
    url_path, _, query = (API_PREFIX + path).partition("?")
    try:
        match = resolve(url_path)
    except Resolver404:
        return {"status": 404, "body": {"error": "Нет такого адреса."}}
    body = json.dumps(message.get("body") or {}).encode() if method == "POST" else b""
    client = scope.get("client") or ("", 0)
    server = scope.get("server") or ("localhost", 80)
    environ = {
        "REQUEST_METHOD": method,
        "PATH_INFO": url_path,
        "SCRIPT_NAME": "",
        "QUERY_STRING": query,
        "CONTENT_TYPE": "application/json",
        "CONTENT_LENGTH": str(len(body)),
        "SERVER_NAME": str(server[0]),
        "SERVER_PORT": str(server[1]),
        "REMOTE_ADDR": client[0] or "",
        "wsgi.input": io.BytesIO(body),
        "wsgi.url_scheme": "https" if scope.get("scheme") == "wss" else "http",
    }
    # Заголовки рукопожатия (Authorization, Host, X-Forwarded-*, X-Kassa-Version) как у HTTP-запроса.
    for key, value in scope.get("headers", []):
        name = "HTTP_" + key.decode("latin-1").upper().replace("-", "_")
        if name not in {"HTTP_CONTENT_TYPE", "HTTP_CONTENT_LENGTH"}:
            environ[name] = value.decode("latin-1")
    # Так же запрос создаёт WSGIHandler самого Django; заглушки ошибочно не ждут аргументов.
    request = WSGIRequest(environ)  # pyright: ignore[reportCallIssue]
    try:
        with translation.override(settings.LANGUAGE_CODE):
            # Заглушки Django не знают, что ResolverMatch.func это view(request, ...).
            response = match.func(request, *match.args, **match.kwargs)  # pyright: ignore[reportCallIssue]
            if hasattr(response, "render"):
                response.render()
    except Exception:
        logger.exception("realtime: ошибка при %s %s", method, path)
        return {"status": 500, "body": {"error": "Ошибка на сервере."}}
    try:
        content = json.loads(response.content) if response.content else None
    except ValueError:
        content = None
    return {"status": response.status_code, "body": content}


class KassaConsumer(AsyncJsonWebsocketConsumer):
    """Одно соединение на программу (касса или склад). Без действующей сессии рукопожатие отклоняется."""

    async def connect(self):
        self.joined = []
        try:
            token = await database_sync_to_async(check_token)(_header(self.scope, b"authorization"))
        except AuthenticationFailed:
            await self.close(code=4401)
            return
        device = token.device
        self.joined = [
            ALL_KASSAS,
            place_group(device.location_id),
            company_group(device.location.company_id),
            token_group(token.pk),
            device_group(device.pk),
        ]
        for group in self.joined:
            await self.channel_layer.group_add(group, self.channel_name)
        await self.accept()

    async def disconnect(self, code):
        for group in self.joined:
            await self.channel_layer.group_discard(group, self.channel_name)

    async def receive_json(self, content, **kwargs):
        if not isinstance(content, dict) or content.get("type") != "request":
            return
        # Запросы разных касс идут параллельно, запросы одной кассы по очереди.
        answer = await database_sync_to_async(dispatch, thread_sensitive=False)(self.scope, content)
        await self.send_json({"type": "response", "id": content.get("id"), **answer})

    async def kassa_event(self, event):
        await self.send_json({"type": "event", "what": event["what"]})
        if event["what"] == "denied":
            await self.close(code=4401)

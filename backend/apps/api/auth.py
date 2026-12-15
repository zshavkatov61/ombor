import hashlib
import secrets

from django.utils import timezone

from rest_framework.authentication import BaseAuthentication, get_authorization_header
from rest_framework.exceptions import AuthenticationFailed

from companies.models import Device
from users.models import DeviceToken
from users.sessions import TOUCH_EVERY, ip_of


def hash_token(token: str) -> str:
    return hashlib.sha256(token.encode()).hexdigest()


def issue_token(request, device, user) -> str:
    token = secrets.token_urlsafe(32)
    DeviceToken.objects.filter(device=device, user=user).delete()
    DeviceToken.objects.create(
        device=device,
        user=user,
        token_hash=hash_token(token),
        ip=ip_of(request),
        last_seen=timezone.now(),
    )
    return token


def check_token(header: bytes) -> DeviceToken:
    """Сессия кассы по заголовку «Token <токен>». Общая проверка для HTTP и WebSocket."""
    parts = header.split()
    if len(parts) != 2 or parts[0].lower() != b"token":
        raise AuthenticationFailed("Неверный токен.")
    token = (
        DeviceToken.objects.select_related("device__location__company", "user")
        .filter(token_hash=hash_token(parts[1].decode("latin-1")))
        .first()
    )
    if token is None:
        raise AuthenticationFailed("Сессия кассы завершена. Войдите заново.")
    device, user = token.device, token.user
    if not device.is_active:
        raise AuthenticationFailed("Этот компьютер отключили в кабинете компании.")
    if (
        not user.is_active
        or user.location_id != device.location_id
        or not device.location.is_active
        or not device.location.company.is_active
    ):
        raise AuthenticationFailed("Доступ закрыт.")
    return token


class DeviceTokenAuthentication(BaseAuthentication):
    """Authorization: Token <токен>. request.auth это касса, request.user кассир.

    Сама сессия лежит в request.auth.session: по ней касса выходит.
    """

    def authenticate(self, request):
        header = get_authorization_header(request)
        if not header.split() or header.split()[0].lower() != b"token":
            return None
        token = check_token(header)
        device, user = token.device, token.user
        now = timezone.now()
        if not token.last_seen or now - token.last_seen > TOUCH_EVERY:
            DeviceToken.objects.filter(pk=token.pk).update(last_seen=now, ip=ip_of(request))
        if not device.last_seen or now - device.last_seen > TOUCH_EVERY:
            Device.objects.filter(pk=device.pk).update(last_seen=now)
        # После обновления касса не входит заново, поэтому версию она сообщает в каждом запросе.
        version = request.META.get("HTTP_X_KASSA_VERSION", "")[:20]
        if version and version != device.app_version:
            Device.objects.filter(pk=device.pk).update(app_version=version)
            device.app_version = version
        device.session = token
        return user, device

    def authenticate_header(self, request):
        return "Token"

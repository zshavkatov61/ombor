"""
ASGI config for config project.

Ombor: HTTP идёт в Django как обычно, WebSocket кассы (/ws/kassa/) в Channels.

For more information on this file, see
https://docs.djangoproject.com/en/5.2/howto/deployment/asgi/
"""

import os

from django.core.asgi import get_asgi_application

os.environ.setdefault("DJANGO_SETTINGS_MODULE", "config.settings")

# Сначала Django: настройки добавляют apps/ в sys.path, без этого api.routing не импортируется.
django_asgi_app = get_asgi_application()

from channels.routing import ProtocolTypeRouter, URLRouter  # noqa: E402

from api.routing import websocket_urlpatterns  # noqa: E402

application = ProtocolTypeRouter(
    {
        "http": django_asgi_app,
        # Без проверки Origin: касса не браузер, а вход только по токену кассы в заголовке,
        # который чужая страница в браузере подставить не может.
        "websocket": URLRouter(websocket_urlpatterns),
    }
)

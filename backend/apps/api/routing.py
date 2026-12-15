from django.urls import path

from .realtime import KassaConsumer

websocket_urlpatterns = [
    # Так маршрутизирует Channels; заглушки Django ждут в path() обычный view.
    path("ws/kassa/", KassaConsumer.as_asgi()),  # pyright: ignore[reportCallIssue, reportArgumentType]
]

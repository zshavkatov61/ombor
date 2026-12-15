from django.dispatch import Signal

# Остаток места изменился (внутри транзакции). Аргумент: location.
# Слушает api.signals, чтобы сообщить кассам по WebSocket.
stock_moved = Signal()

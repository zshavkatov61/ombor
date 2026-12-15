"""Что меняется в базе и о чём сразу узнают кассы по WebSocket."""

from django.db.models.signals import post_delete, post_save
from django.dispatch import receiver

from catalog.models import Barcode, Product
from companies.models import Device
from releases.models import KassaRelease
from stock.models import Transfer
from stock.signals import stock_moved
from users.models import DeviceToken

from .realtime import ALL_KASSAS, company_group, device_group, notify, notify_stock, place_group, token_group


@receiver(stock_moved)
def stock_changed(sender, location, **kwargs):
    notify_stock(location)


@receiver([post_save, post_delete], sender=Product)
def product_changed(sender, instance, **kwargs):
    notify(company_group(instance.company_id), "catalog")


@receiver([post_save, post_delete], sender=Barcode)
def barcode_changed(sender, instance, **kwargs):
    notify(company_group(instance.company_id), "catalog")


@receiver(post_save, sender=Transfer)
def transfer_changed(sender, instance, **kwargs):
    for place in (instance.source, instance.target):
        notify(place_group(place.pk), "transfers")


@receiver(post_save, sender=KassaRelease)
def release_published(sender, instance, **kwargs):
    if instance.is_published:
        notify(ALL_KASSAS, "update")


@receiver(post_delete, sender=DeviceToken)
def session_ended(sender, instance, **kwargs):
    notify(token_group(instance.pk), "denied")


@receiver(post_save, sender=Device)
def device_switched_off(sender, instance, **kwargs):
    if not instance.is_active:
        notify(device_group(instance.pk), "denied")

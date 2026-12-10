"""Кто что видит и от чьего имени действует. Используется и вебом, и API кассы."""

from django.db.models import Q

from users.models import User

from .models import Location


def own_locations(user: User):
    """Места, от имени которых пользователь может проводить документы."""
    qs = Location.objects.filter(company_id=user.company_id)
    return qs if user.is_company else qs.filter(pk=user.location_id)


def visible_locations(user: User):
    """Места, чьи остатки пользователь может смотреть.

    Магазин видит себя и подключённые склады, склад видит себя и подключённые магазины.
    """
    qs = Location.objects.filter(company_id=user.company_id)
    if user.is_company:
        return qs
    return qs.filter(Q(pk=user.location_id) | Q(stores=user.location_id) | Q(warehouses=user.location_id)).distinct()


def can_act_for(user: User, location: Location) -> bool:
    if location.company_id != user.company_id:
        return False
    return user.is_company or user.location_id == location.pk

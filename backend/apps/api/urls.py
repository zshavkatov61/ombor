from django.urls import path, re_path

from . import views

urlpatterns = [
    path("login", views.login),
    path("logout", views.logout),
    path("catalog", views.catalog),
    path("stock", views.stock),
    path("sync", views.sync),
    path("kassa/update", views.kassa_update),
    path("transfers", views.transfers),
    path("receipts", views.receipts),
    path("suppliers", views.suppliers),
    path("products", views.products),
    re_path(r"^transfers/(?P<pk>\d+)/(?P<action>receive|cancel)$", views.transfer_action),
]

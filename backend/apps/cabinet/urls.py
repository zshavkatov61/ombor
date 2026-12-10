from django.contrib.auth.views import LoginView, LogoutView
from django.urls import path, re_path

from .forms import LoginForm
from .views import docs, entry, goods, home, places, sales, sessions

# Первое слово имени адреса (до "_") подсвечивает пункт меню, см. cabinet/context.py.
urlpatterns = [
    path("", home.home, name="home"),
    path(
        "login/",
        LoginView.as_view(
            template_name="cabinet/login.html",
            authentication_form=LoginForm,
            redirect_authenticated_user=True,
        ),
        name="login",
    ),
    path("logout/", LogoutView.as_view(), name="logout"),
    path("signup/", entry.signup, name="signup"),
    path("stock/", goods.stock, name="stock"),
    path("goods/", goods.goods, name="goods"),
    path("lookup/", goods.lookup, name="lookup"),
    path("products/", goods.products, name="products"),
    path("products/new/", goods.product_edit, name="products_new"),
    path("products/<int:pk>/", goods.product_edit, name="products_edit"),
    path("receipts/", docs.receipts, name="receipts"),
    path("receipts/new/", docs.receipt_new, name="receipts_new"),
    path("receipts/<int:pk>/", docs.receipt_detail, name="receipts_detail"),
    path("receipts/<int:pk>/cancel/", docs.receipt_cancel, name="receipts_cancel"),
    path("transfers/", docs.transfers, name="transfers"),
    path("transfers/new/", docs.transfer_new, name="transfers_new"),
    path("transfers/<int:pk>/", docs.transfer_detail, name="transfers_detail"),
    path("adjustments/", docs.adjustments, name="adjustments"),
    re_path(r"^adjustments/new/(?P<kind>writeoff|count)/$", docs.adjustment_new, name="adjustments_new"),
    path("adjustments/<int:pk>/", docs.adjustment_detail, name="adjustments_detail"),
    path("sales/", sales.sales, name="sales"),
    path("sales/<int:pk>/", sales.sale_detail, name="sales_detail"),
    path("places/", places.places, name="places"),
    re_path(r"^places/new/(?P<kind>warehouse|store)/$", places.place_new, name="places_new"),
    path("places/<int:pk>/", places.place_detail, name="places_detail"),
    path("places/users/<int:pk>/password/", places.user_password, name="places_password"),
    path("places/users/<int:pk>/toggle/", places.user_toggle, name="places_user_toggle"),
    path("places/devices/<int:pk>/toggle/", places.device_toggle, name="places_device_toggle"),
    path("sessions/", sessions.sessions, name="sessions"),
    re_path(r"^sessions/(?P<kind>web|app)/(?P<pk>\d+)/end/$", sessions.session_end, name="sessions_end"),
    path("sessions/end-others/", sessions.sessions_others, name="sessions_others"),
]

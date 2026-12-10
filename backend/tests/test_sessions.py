from datetime import timedelta

from django.contrib.sessions.models import Session
from django.core.cache import cache
from django.test import Client, TestCase
from django.urls import reverse
from django.utils import timezone

from rest_framework.test import APIClient

from users.models import DeviceToken, WebSession

from .base import make_world

CHROME = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"
IPHONE = (
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) "
    "Version/18.0 Mobile/15E148 Safari/604.1"
)


class Sessions(TestCase):
    def setUp(self):
        cache.clear()
        self.w = make_world()
        self.other = make_world("b")

    def browser(self, user, agent=CHROME):
        client = Client(HTTP_USER_AGENT=agent, REMOTE_ADDR="10.0.0.7")
        response = client.post(reverse("login"), {"username": user.username, "password": "Parol-2026"})
        self.assertEqual(response.status_code, 302)
        return client

    def kassa(self, user, device=None):
        client = APIClient()
        response = client.post(
            "/api/v1/login",
            {
                "username": user.username,
                "password": "Parol-2026",
                "device_uuid": str((device or self.w.device).uuid),
                "device_name": "Касса",
            },
            format="json",
        )
        self.assertEqual(response.status_code, 200, response.content)
        client.credentials(HTTP_AUTHORIZATION="Token " + response.json()["token"])
        return client

    def logged_in(self, client):
        return client.get(reverse("home")).status_code == 200

    def test_login_is_recorded_and_listed(self):
        boss = self.browser(self.w.boss)
        self.browser(self.w.shop1_user, IPHONE)
        self.kassa(self.w.shop1_user)
        web = WebSession.objects.get(user=self.w.boss)
        self.assertEqual((web.ip, web.user_agent), ("10.0.0.7", CHROME))
        page = boss.get(reverse("sessions")).content.decode()
        for text in ("Chrome, Windows", "Safari, iPhone", "Касса «Касса 1»", "Ваша сессия", self.w.shop1_user.username):
            self.assertIn(text, page)
        for key in Session.objects.values_list("session_key", flat=True):
            self.assertNotIn(key, page)  # ключ сессии это пароль от неё

    def test_company_ends_store_sessions(self):
        boss, shop, till = self.browser(self.w.boss), self.browser(self.w.shop1_user), self.kassa(self.w.shop1_user)
        web = WebSession.objects.get(user=self.w.shop1_user)
        token = DeviceToken.objects.get(user=self.w.shop1_user)
        boss.post(reverse("sessions_end", args=["web", web.pk]))
        boss.post(reverse("sessions_end", args=["app", token.pk]))
        self.assertFalse(self.logged_in(shop))
        answer = till.get("/api/v1/stock")
        self.assertEqual(answer.status_code, 401)
        self.assertIn("завершена", answer.json()["detail"])
        self.assertTrue(self.logged_in(boss))

    def test_own_session_is_ended_by_logout_only(self):
        boss = self.browser(self.w.boss)
        mine = WebSession.objects.get(user=self.w.boss)
        boss.post(reverse("sessions_end", args=["web", mine.pk]))
        self.assertTrue(self.logged_in(boss))
        boss.post(reverse("logout"))
        self.assertFalse(WebSession.objects.exists())

    def test_end_others_keeps_mine(self):
        first, second = self.browser(self.w.shop1_user), self.browser(self.w.shop1_user)
        till = self.kassa(self.w.shop1_user)
        neighbour = self.browser(self.w.shop2_user)
        first.post(reverse("sessions_others"))
        self.assertTrue(self.logged_in(first))
        self.assertFalse(self.logged_in(second))
        self.assertEqual(till.get("/api/v1/stock").status_code, 401)
        self.assertTrue(self.logged_in(neighbour))

    def test_company_filter_limits_end_others(self):
        boss = self.browser(self.w.boss)
        shop1, shop2 = self.browser(self.w.shop1_user), self.browser(self.w.shop2_user)
        boss.post(reverse("sessions_others"), {"place": self.w.shop1.pk})
        self.assertFalse(self.logged_in(shop1))
        self.assertTrue(self.logged_in(shop2))

    def test_scope(self):
        shop1, wh1 = self.browser(self.w.shop1_user), self.browser(self.w.wh1_user)
        self.kassa(self.w.shop1_user)
        self.browser(self.w.shop2_user)
        shop2_web = WebSession.objects.get(user=self.w.shop2_user)
        stranger = self.browser(self.other.boss)
        stranger_web = WebSession.objects.get(user=self.other.boss)
        own_token = DeviceToken.objects.get()

        page = shop1.get(reverse("sessions")).content.decode()
        self.assertIn("Касса «Касса 1»", page)
        self.assertNotIn(self.w.shop2_user.username, page)
        self.assertNotIn("Касса «", wh1.get(reverse("sessions")).content.decode())
        self.assertNotIn(self.w.shop1_user.username, stranger.get(reverse("sessions")).content.decode())

        self.assertEqual(shop1.post(reverse("sessions_end", args=["web", shop2_web.pk])).status_code, 404)
        self.assertEqual(wh1.post(reverse("sessions_end", args=["app", own_token.pk])).status_code, 404)
        self.assertEqual(stranger.post(reverse("sessions_end", args=["app", own_token.pk])).status_code, 404)
        self.assertEqual(shop1.post(reverse("sessions_end", args=["web", stranger_web.pk])).status_code, 404)
        stranger.post(reverse("sessions_others"))
        self.assertTrue(DeviceToken.objects.exists())
        self.assertEqual(shop1.get(reverse("sessions_end", args=["web", shop2_web.pk])).status_code, 405)

    def test_password_change_and_disable_end_everything(self):
        boss = self.browser(self.w.boss)
        shop, till = self.browser(self.w.shop1_user), self.kassa(self.w.shop1_user)
        boss.post(
            reverse("places_password", args=[self.w.shop1_user.pk]),
            {"password": "Novyi-parol-2026", "password2": "Novyi-parol-2026"},
        )
        self.assertFalse(WebSession.objects.filter(user=self.w.shop1_user).exists())
        self.assertFalse(DeviceToken.objects.exists())
        self.assertFalse(self.logged_in(shop))

        wh = self.browser(self.w.wh1_user)
        boss.post(reverse("places_user_toggle", args=[self.w.wh1_user.pk]))
        self.assertFalse(WebSession.objects.filter(user=self.w.wh1_user).exists())
        self.assertFalse(self.logged_in(wh))
        self.assertEqual(till.get("/api/v1/stock").status_code, 401)

    def test_kassa_logout_forgets_token(self):
        till = self.kassa(self.w.shop1_user)
        self.assertEqual(till.post("/api/v1/logout", {}, format="json").status_code, 200)
        self.assertFalse(DeviceToken.objects.exists())
        self.assertEqual(till.get("/api/v1/stock").status_code, 401)

    def test_expired_and_cleared_sessions_disappear(self):
        boss = self.browser(self.w.boss)
        self.browser(self.w.shop1_user)
        Session.objects.exclude(session_key=boss.session.session_key).update(
            expire_date=timezone.now() - timedelta(minutes=1)
        )
        self.assertNotIn(self.w.shop1_user.username, boss.get(reverse("sessions")).content.decode())
        Session.objects.filter(expire_date__lt=timezone.now()).delete()
        self.assertEqual(WebSession.objects.count(), 1)

    def test_old_session_without_record_is_picked_up(self):
        boss = self.browser(self.w.boss)
        WebSession.objects.all().delete()
        self.assertTrue(self.logged_in(boss))
        self.assertTrue(WebSession.objects.filter(user=self.w.boss).exists())

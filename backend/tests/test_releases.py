from django.core.cache import cache
from django.core.files.uploadedfile import SimpleUploadedFile
from django.test import TestCase

from rest_framework.test import APIClient

from companies.models import Device
from releases.models import KassaRelease
from users.models import User

from .base import make_world

UPDATE = "/api/v1/kassa/update"


def release(version, published=True):
    return KassaRelease.objects.create(
        version=version,
        installer=SimpleUploadedFile(f"Ombor Kassa_{version}_x64-setup.exe", b"MZ installer"),
        signature=f"sig-{version}",
        notes=f"Что нового в {version}",
        is_published=published,
    )


class KassaUpdate(TestCase):
    def setUp(self):
        cache.clear()
        self.client = APIClient()

    def ask(self, version, target="windows", arch="x86_64"):
        return self.client.get(UPDATE, {"version": version, "target": target, "arch": arch})

    def test_nothing_to_update(self):
        self.assertEqual(self.ask("0.1.0").status_code, 204)
        release("0.1.0")
        self.assertEqual(self.ask("0.1.0").status_code, 204)
        self.assertEqual(self.ask("0.2.0").status_code, 204)

    def test_newer_version_is_offered_with_signature(self):
        release("0.2.0")
        answer = self.ask("0.1.0")
        self.assertEqual(answer.status_code, 200)
        data = answer.json()
        self.assertEqual(
            (data["version"], data["signature"], data["notes"]), ("0.2.0", "sig-0.2.0", "Что нового в 0.2.0")
        )
        self.assertTrue(data["url"].startswith("http"), data["url"])
        self.assertIn("pub_date", data)

    def test_versions_compare_as_numbers_and_drafts_are_hidden(self):
        release("0.9.0")
        release("0.10.0")
        release("0.11.0", published=False)
        self.assertEqual(self.ask("0.9.5").json()["version"], "0.10.0")

    def test_only_windows_builds(self):
        release("0.2.0")
        self.assertEqual(self.ask("0.1.0", target="darwin", arch="aarch64").status_code, 204)

    def test_bad_token_does_not_block_the_check(self):
        release("0.2.0")
        self.client.credentials(HTTP_AUTHORIZATION="Token stale")
        self.assertEqual(self.ask("0.1.0").status_code, 200)


class KassaVersionOnSync(TestCase):
    def setUp(self):
        cache.clear()
        self.w = make_world()
        self.client = APIClient()
        answer = self.client.post(
            "/api/v1/login",
            {
                "username": "a_shop1",
                "password": "Parol-2026",
                "device_uuid": str(self.w.device.uuid),
                "device_name": "Касса",
            },
            format="json",
        )
        self.client.credentials(HTTP_AUTHORIZATION="Token " + answer.json()["token"])

    def test_stock_tells_latest_version(self):
        self.assertEqual(self.client.get("/api/v1/stock").json()["kassa_version"], "")
        release("0.3.0")
        self.assertEqual(self.client.get("/api/v1/stock").json()["kassa_version"], "0.3.0")

    def test_kassa_reports_its_version_after_update(self):
        self.client.get("/api/v1/stock", HTTP_X_KASSA_VERSION="0.3.0")
        self.assertEqual(Device.objects.get(pk=self.w.device.pk).app_version, "0.3.0")


class ReleaseUpload(TestCase):
    def setUp(self):
        self.root = User.objects.create_superuser(username="root0", password="Parol-2026")
        self.client.force_login(self.root)

    def upload(self, name="Ombor Kassa_0.4.0_x64-setup.exe", signature=b"dW50cnVzdGVkIGNvbW1lbnQ="):
        return self.client.post(
            "/admin/releases/kassarelease/add/",
            {
                "version": "0.4.0",
                "installer": SimpleUploadedFile(name, b"MZ installer"),
                "signature_file": SimpleUploadedFile(name + ".sig", signature),
                "notes": "Исправления",
                "is_published": "on",
            },
        )

    def test_upload_reads_signature_file(self):
        self.assertEqual(self.upload().status_code, 302)
        saved = KassaRelease.objects.get()
        self.assertEqual((saved.version, saved.signature), ("0.4.0", "dW50cnVzdGVkIGNvbW1lbnQ="))

    def test_only_windows_installer(self):
        self.assertEqual(self.upload(name="kassa.dmg").status_code, 200)
        self.assertFalse(KassaRelease.objects.exists())

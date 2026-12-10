from django.core.validators import RegexValidator
from django.db import models


def version_key(version: str) -> tuple[int, ...]:
    """«1.10.0» больше «1.9.3»: версии сравниваются по числам, а не как строки."""
    try:
        return tuple(int(part) for part in version.split("."))
    except ValueError:
        return ()


class KassaRelease(models.Model):
    """Версия программы кассы для Windows.

    Загружает администратор сервиса. Кассы узнают о ней при обмене, скачивают установщик
    из хранилища и проверяют подпись: без подписи от нашего ключа касса не обновится.
    """

    version = models.CharField(
        "версия",
        max_length=20,
        unique=True,
        validators=[RegexValidator(r"^\d+\.\d+\.\d+$", "Версия пишется так: 1.2.3")],
        help_text="Та же, что в kassa/src-tauri/tauri.conf.json при сборке.",
    )
    installer = models.FileField("установщик", upload_to="kassa/")
    signature = models.TextField("подпись", help_text="Содержимое файла .sig рядом с установщиком.")
    notes = models.TextField("что нового", blank=True, help_text="Кассир увидит это в окне обновления.")
    is_published = models.BooleanField(
        "выпущена", default=True, help_text="Снимите, чтобы кассы перестали получать эту версию."
    )
    created_at = models.DateTimeField("загружена", auto_now_add=True)

    class Meta:
        verbose_name = "версия кассы"
        verbose_name_plural = "версии кассы"
        ordering = ["-created_at"]

    def __str__(self):
        return self.version

    @classmethod
    def latest(cls):
        return max(cls.objects.filter(is_published=True), key=lambda r: version_key(r.version), default=None)

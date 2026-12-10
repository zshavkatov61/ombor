from django import forms
from django.contrib import admin

from .models import KassaRelease


class KassaReleaseForm(forms.ModelForm):
    signature_file = forms.FileField(
        label="Файл подписи (.sig)",
        required=False,
        help_text="Лежит рядом с установщиком после сборки: «…-setup.exe.sig». Можно вместо поля «Подпись».",
    )

    class Meta:
        model = KassaRelease
        fields = ("version", "installer", "signature_file", "signature", "notes", "is_published")

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.fields["signature"].required = False

    def clean_installer(self):
        installer = self.cleaned_data["installer"]
        if installer and not installer.name.lower().endswith(".exe"):
            raise forms.ValidationError("Нужен установщик Windows (.exe) из папки dist.")
        return installer

    def clean(self):
        super().clean()
        data = self.cleaned_data
        upload = data.get("signature_file")
        if upload:
            try:
                data["signature"] = upload.read(64 * 1024).decode("ascii").strip()
            except UnicodeDecodeError:
                self.add_error("signature_file", "Это не файл подписи Tauri.")
        if not data.get("signature"):
            self.add_error("signature_file", "Загрузите файл .sig или вставьте подпись.")
        return data


@admin.register(KassaRelease)
class KassaReleaseAdmin(admin.ModelAdmin):
    form = KassaReleaseForm
    list_display = ("version", "is_published", "created_at")
    list_filter = ("is_published",)

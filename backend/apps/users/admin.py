from django.contrib import admin
from django.contrib.admin.models import LogEntry
from django.contrib.auth.admin import UserAdmin as AuthUserAdmin
from django.utils.html import format_html
from django.utils.translation import gettext_lazy as _

from .models import DeviceToken, User, WebSession
from .sessions import end_web


@admin.register(User)
class UserAdmin(AuthUserAdmin):
    fieldsets = (
        (None, {"fields": ("username", "password")}),
        (
            _("Personal info"),
            {
                "fields": (
                    "name",
                    "date_of_birth",
                    "gender",
                    ("picture", "picture_preview"),
                )
            },
        ),
        (
            _("Permissions"),
            {
                "fields": (
                    "is_active",
                    "is_staff",
                    "is_superuser",
                    "groups",
                    "user_permissions",
                ),
            },
        ),
        ("Ombor", {"fields": ("company", "role", "location")}),
        (_("Important dates"), {"fields": ("last_login", "date_joined")}),
    )
    add_fieldsets = (
        (
            None,
            {
                "classes": ("wide",),
                "fields": ("username", "password1", "password2"),
            },
        ),
    )
    list_display = (
        "username",
        "company",
        "role",
        "location",
        "is_active",
        "is_staff",
        "is_superuser",
        "last_login",
        "date_joined",
    )
    list_filter = ("role", "is_active", "is_staff", "is_superuser", "groups")
    raw_id_fields = ("company", "location")
    search_fields = ("username", "name")
    readonly_fields = ("picture_preview",)
    save_on_top = True

    @admin.display(description=_("Preview"), ordering="picture")
    def picture_preview(self, obj):
        if obj.picture:
            return format_html('<img src="{}" height="200" />', obj.picture.small.url)
        return "No Image"


class LogEntryUserFilter(admin.SimpleListFilter):
    title = _("User")
    parameter_name = "logentry_user"

    def lookups(self, request, model_admin):
        out = []
        # # sqlite3
        # for i in LogEntry.objects.values(
        #     "user_id", "user__username"
        # ).distinct():
        #     out += [(f"{i['user_id']}", f"{i['user__username']}")]
        # postgres
        for i in LogEntry.objects.all().order_by("user_id").distinct("user_id"):
            out += [(f"{i.user_id}", f"{i.user.username}")]
        return out

    def queryset(self, request, queryset):
        value = self.value()
        if value is None:
            return queryset
        return queryset.filter(user_id=int(value))


@admin.register(LogEntry)
class LogEntryAdmin(admin.ModelAdmin):
    list_display = (
        "__str__",
        "action_flag",
        "content_type",
        "object_id",
        "user",
        "action_time",
    )
    list_filter = (
        LogEntryUserFilter,
        "action_flag",
        "content_type",
    )

    def has_add_permission(self, request) -> bool:
        return False

    def has_change_permission(self, request, obj=None) -> bool:
        return False

    def has_delete_permission(self, request, obj=None) -> bool:
        return False

    # def has_view_permission(self, request, obj=None) -> bool:
    #     return request.user.is_superuser


@admin.register(WebSession)
class WebSessionAdmin(admin.ModelAdmin):
    """Сессии кабинета для поддержки сервиса. Удаление завершает сессию."""

    list_display = fields = readonly_fields = ("user", "ip", "user_agent", "created_at", "last_seen")
    search_fields = ["user__username", "user__company__name", "ip"]

    def has_add_permission(self, request):
        return False

    def delete_model(self, request, obj):
        end_web(WebSession.objects.filter(pk=obj.pk))

    def delete_queryset(self, request, queryset):
        end_web(queryset)


@admin.register(DeviceToken)
class DeviceTokenAdmin(admin.ModelAdmin):
    list_display = fields = readonly_fields = ("device", "user", "ip", "created_at", "last_seen")
    search_fields = ["user__username", "device__name", "device__location__company__name"]

    def has_add_permission(self, request):
        return False

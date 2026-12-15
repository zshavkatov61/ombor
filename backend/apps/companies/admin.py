from django.contrib import admin

from .models import Company, Device, Location


@admin.register(Company)
class CompanyAdmin(admin.ModelAdmin):
    list_display = ["name", "tin", "phone", "is_active", "created_at"]
    list_filter = ["is_active"]
    search_fields = ["name", "tin", "phone"]


@admin.register(Location)
class LocationAdmin(admin.ModelAdmin):
    list_display = ["name", "kind", "company", "is_active"]
    list_filter = ["kind", "is_active"]
    search_fields = ["name", "company__name"]
    raw_id_fields = ["company", "warehouses"]


@admin.register(Device)
class DeviceAdmin(admin.ModelAdmin):
    list_display = ["name", "location", "is_active", "app_version", "last_seen"]
    raw_id_fields = ["location"]

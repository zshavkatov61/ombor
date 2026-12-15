import django.db.models.deletion
from django.db import migrations, models


class Migration(migrations.Migration):
    """Программа Ombor привязывается к любому месту: кассы к магазину, склад к складу."""

    dependencies = [
        ("companies", "0001_initial"),
    ]

    operations = [
        migrations.RenameField(model_name="device", old_name="store", new_name="location"),
        migrations.AlterField(
            model_name="device",
            name="location",
            field=models.ForeignKey(
                on_delete=django.db.models.deletion.CASCADE,
                related_name="devices",
                to="companies.location",
                verbose_name="место",
            ),
        ),
        migrations.AlterModelOptions(
            name="device",
            options={"ordering": ["name"], "verbose_name": "программа", "verbose_name_plural": "программы (кассы и склады)"},
        ),
    ]

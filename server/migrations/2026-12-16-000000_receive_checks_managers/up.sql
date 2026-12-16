-- Проверка поставки в магазине, решение склада по расхождениям, менеджеры программы.
-- Только новые столбцы, у каждого значение по умолчанию в базе: Django о них не знает,
-- и после возврата на него его INSERT без этих столбцов продолжит работать.
-- IF NOT EXISTS: после восстановления старой копии поверх нашей базы миграция выполняется
-- снова (db.rs, SERVER_MIGRATIONS), и уже существующее не должно ей мешать.

-- Менеджер места: добавляет и списывает товар в программе склада или магазина.
ALTER TABLE users_user ADD COLUMN IF NOT EXISTS is_manager boolean NOT NULL DEFAULT false;

-- Общий комментарий получателя к приёмке.
ALTER TABLE stock_transfer ADD COLUMN IF NOT EXISTS receive_note varchar(300) NOT NULL DEFAULT '';

-- Расхождение строки при приёмке (short, damaged, wrong, extra) и комментарий к ней;
-- решение склада по недостаче (returned, lost), кто и когда его принял.
ALTER TABLE stock_transferitem ADD COLUMN IF NOT EXISTS problem varchar(10) NOT NULL DEFAULT '';
ALTER TABLE stock_transferitem ADD COLUMN IF NOT EXISTS note varchar(300) NOT NULL DEFAULT '';
ALTER TABLE stock_transferitem ADD COLUMN IF NOT EXISTS settled varchar(10) NOT NULL DEFAULT '';
ALTER TABLE stock_transferitem ADD COLUMN IF NOT EXISTS settled_at timestamptz NULL;
ALTER TABLE stock_transferitem ADD COLUMN IF NOT EXISTS settled_by_id bigint NULL
  REFERENCES users_user (id) DEFERRABLE INITIALLY DEFERRED;

-- uuid из программы (повторная отправка не проводит документ дважды) и менеджер,
-- который подтвердил изменение своим логином и паролем.
ALTER TABLE stock_adjustment ADD COLUMN IF NOT EXISTS uuid uuid NULL;
ALTER TABLE stock_adjustment ADD COLUMN IF NOT EXISTS approved_by_id bigint NULL
  REFERENCES users_user (id) DEFERRABLE INITIALLY DEFERRED;

CREATE INDEX IF NOT EXISTS stock_transferitem_settled_by_id ON stock_transferitem (settled_by_id);
CREATE INDEX IF NOT EXISTS stock_adjustment_approved_by_id ON stock_adjustment (approved_by_id);
CREATE UNIQUE INDEX IF NOT EXISTS stock_adjustment_location_uuid
  ON stock_adjustment (location_id, uuid) WHERE uuid IS NOT NULL;

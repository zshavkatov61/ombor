-- Программа кассы у версии: tauri (установщик NSIS) или gpui (один переносимый .exe). Касса
-- получает обновления только своей программы: установщик чужой ей не подходит.
-- Значение по умолчанию в базе: Django о столбце не знает, после возврата на него его INSERT
-- без столбца продолжит работать, а все прежние версии остаются версиями Tauri.
-- IF [NOT] EXISTS: после восстановления старой копии поверх нашей базы миграция выполняется
-- снова (db.rs, SERVER_MIGRATIONS), и уже сделанное не должно ей мешать.
ALTER TABLE releases_kassarelease ADD COLUMN IF NOT EXISTS app varchar(10) NOT NULL DEFAULT 'tauri';

-- Номер версии уникален в пределах программы: у Tauri и GPUI своя нумерация.
ALTER TABLE releases_kassarelease DROP CONSTRAINT IF EXISTS releases_kassarelease_version_key;
CREATE UNIQUE INDEX IF NOT EXISTS releases_kassarelease_app_version ON releases_kassarelease (app, version);

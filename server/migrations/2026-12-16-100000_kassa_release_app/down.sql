-- Убирает всё, что добавила up.sql, в обратном порядке. Версии GPUI удаляются: без столбца
-- они выглядели бы как версии Tauri, и кассы на Tauri получили бы чужой .exe (заодно не мешают
-- прежней уникальности номера).
DROP INDEX IF EXISTS releases_kassarelease_app_version;
DELETE FROM releases_kassarelease WHERE app <> 'tauri';
ALTER TABLE releases_kassarelease ADD CONSTRAINT releases_kassarelease_version_key UNIQUE (version);
ALTER TABLE releases_kassarelease DROP COLUMN IF EXISTS app;

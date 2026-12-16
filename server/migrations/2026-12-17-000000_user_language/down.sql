-- Убирает то, что добавила up.sql.
ALTER TABLE users_user DROP COLUMN IF EXISTS language;

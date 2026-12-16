-- Язык кабинета, который выбрал пользователь (ru, en, uz, uz-Cyrl, uz-new); пусто — по cookie
-- и языку браузера. Значение по умолчанию в базе: Django о столбце не знает, и после возврата
-- на него его INSERT без этого столбца продолжит работать.
-- IF NOT EXISTS: после восстановления старой копии поверх нашей базы миграция выполняется
-- снова (db.rs, SERVER_MIGRATIONS), и уже существующее не должно ей мешать.
ALTER TABLE users_user ADD COLUMN IF NOT EXISTS language varchar(10) NOT NULL DEFAULT '';

-- Одобрение компании администратором: компания, зарегистрированная на сайте, ждёт его, и до
-- одобрения её пользователи не входят ни в кабинет, ни в кассу. Уже существующие компании и те,
-- что заводит администратор, одобрены сразу (значение по умолчанию; Django о столбце не знает).
-- IF NOT EXISTS: см. db.rs, SERVER_MIGRATIONS.
ALTER TABLE companies_company ADD COLUMN IF NOT EXISTS is_approved boolean NOT NULL DEFAULT true;

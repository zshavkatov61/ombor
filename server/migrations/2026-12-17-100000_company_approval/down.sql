-- Убирает то, что добавила up.sql.
ALTER TABLE companies_company DROP COLUMN IF EXISTS is_approved;

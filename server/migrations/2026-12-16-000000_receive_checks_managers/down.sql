-- Убирает всё, что добавила up.sql, в обратном порядке.
DROP INDEX IF EXISTS stock_adjustment_location_uuid;
DROP INDEX IF EXISTS stock_adjustment_approved_by_id;
DROP INDEX IF EXISTS stock_transferitem_settled_by_id;

ALTER TABLE stock_adjustment DROP COLUMN IF EXISTS approved_by_id;
ALTER TABLE stock_adjustment DROP COLUMN IF EXISTS uuid;

ALTER TABLE stock_transferitem DROP COLUMN IF EXISTS settled_by_id;
ALTER TABLE stock_transferitem DROP COLUMN IF EXISTS settled_at;
ALTER TABLE stock_transferitem DROP COLUMN IF EXISTS settled;
ALTER TABLE stock_transferitem DROP COLUMN IF EXISTS note;
ALTER TABLE stock_transferitem DROP COLUMN IF EXISTS problem;

ALTER TABLE stock_transfer DROP COLUMN IF EXISTS receive_note;

ALTER TABLE users_user DROP COLUMN IF EXISTS is_manager;

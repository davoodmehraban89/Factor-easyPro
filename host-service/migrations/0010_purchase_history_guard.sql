-- Protect purchase history from bulk truncation as well as row changes.
CREATE TRIGGER purchase_receipts_no_truncate BEFORE TRUNCATE ON purchase_receipts
FOR EACH STATEMENT EXECUTE FUNCTION reject_stock_movement_mutation();

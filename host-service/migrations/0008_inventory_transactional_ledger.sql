ALTER TABLE stock_movements ADD COLUMN fiscal_period_id UUID;
ALTER TABLE stock_movements ADD CONSTRAINT stock_movement_period_scope
    FOREIGN KEY (company_id,fiscal_period_id) REFERENCES fiscal_periods(company_id,id);

CREATE FUNCTION require_open_stock_period() RETURNS trigger AS $$
DECLARE period_id UUID;
BEGIN
    SELECT id INTO period_id FROM fiscal_periods
    WHERE company_id=NEW.company_id AND NEW.business_date BETWEEN starts_on AND ends_on AND NOT closed
    FOR SHARE;
    IF period_id IS NULL THEN
        RAISE EXCEPTION 'No open fiscal period for stock movement date' USING ERRCODE='23514';
    END IF;
    NEW.fiscal_period_id := period_id;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER stock_movement_period_guard
BEFORE INSERT ON stock_movements FOR EACH ROW EXECUTE FUNCTION require_open_stock_period();

CREATE FUNCTION assert_inventory_balance_matches_ledger() RETURNS trigger AS $$
DECLARE
    target_company UUID;
    target_warehouse UUID;
    target_product UUID;
    ledger_quantity NUMERIC;
    ledger_value NUMERIC;
    balance_quantity NUMERIC;
    balance_value NUMERIC;
BEGIN
    IF TG_TABLE_NAME = 'stock_movements' THEN
        target_company := NEW.company_id;
        target_warehouse := NEW.warehouse_id;
        target_product := NEW.product_id;
    ELSIF TG_OP = 'DELETE' THEN
        target_company := OLD.company_id;
        target_warehouse := OLD.warehouse_id;
        target_product := OLD.product_id;
    ELSE
        target_company := NEW.company_id;
        target_warehouse := NEW.warehouse_id;
        target_product := NEW.product_id;
    END IF;

    SELECT
        COALESCE(SUM(CASE WHEN direction='in' THEN quantity_milli ELSE -quantity_milli END),0),
        COALESCE(SUM(CASE WHEN direction='in' THEN cost_rial ELSE -cost_rial END),0)
    INTO ledger_quantity, ledger_value
    FROM stock_movements
    WHERE company_id=target_company AND warehouse_id=target_warehouse AND product_id=target_product;

    SELECT quantity_milli,value_rial INTO balance_quantity,balance_value
    FROM inventory_balances
    WHERE company_id=target_company AND warehouse_id=target_warehouse AND product_id=target_product;

    IF NOT FOUND THEN
        balance_quantity := 0;
        balance_value := 0;
    END IF;

    IF ledger_quantity <> balance_quantity OR ledger_value <> balance_value THEN
        RAISE EXCEPTION 'Inventory balance does not reconcile to immutable stock movement ledger'
            USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER stock_movement_balance_reconciliation
AFTER INSERT ON stock_movements
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION assert_inventory_balance_matches_ledger();

CREATE CONSTRAINT TRIGGER inventory_balance_ledger_reconciliation
AFTER INSERT OR UPDATE ON inventory_balances
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION assert_inventory_balance_matches_ledger();

CREATE FUNCTION guard_inventory_balance_mutation() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Inventory balance projections cannot be deleted; post a correcting movement'
            USING ERRCODE='55000';
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF NEW.company_id <> OLD.company_id
           OR NEW.warehouse_id <> OLD.warehouse_id
           OR NEW.product_id <> OLD.product_id
           OR NEW.version <> OLD.version + 1 THEN
            RAISE EXCEPTION 'Inventory balance identity is immutable and version must increment by one'
                USING ERRCODE='55000';
        END IF;
        NEW.updated_at := now();
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER inventory_balance_guard
BEFORE UPDATE OR DELETE ON inventory_balances
FOR EACH ROW EXECUTE FUNCTION guard_inventory_balance_mutation();

-- P0: preserve the posting-time account roles and reconcile exact stock source lines.
-- A legacy PoC invoice has no historical mapping snapshot: backfill only from
-- current mappings and reject any mismatch, requiring manual review before upgrade.
LOCK TABLE purchase_account_mappings, purchase_invoices, purchase_invoice_lines,
    journal_lines, stock_movements IN SHARE ROW EXCLUSIVE MODE;

CREATE TABLE purchase_invoice_account_snapshots (
    company_id UUID NOT NULL,
    invoice_id UUID NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('inventory','expense','input_vat','payable')),
    account_id UUID NOT NULL,
    PRIMARY KEY (company_id,invoice_id,role),
    UNIQUE (company_id,invoice_id,account_id),
    FOREIGN KEY (company_id,invoice_id) REFERENCES purchase_invoices(company_id,id),
    FOREIGN KEY (company_id,account_id) REFERENCES accounts(company_id,id)
);

INSERT INTO purchase_invoice_account_snapshots(company_id,invoice_id,role,account_id)
SELECT h.company_id,h.id,m.role,m.account_id
FROM purchase_invoices h JOIN purchase_account_mappings m USING(company_id);

CREATE FUNCTION guard_purchase_snapshot_insert() RETURNS trigger AS $$
DECLARE is_sealed BOOLEAN;
BEGIN
    SELECT sealed INTO is_sealed FROM purchase_invoices
    WHERE company_id=NEW.company_id AND id=NEW.invoice_id FOR UPDATE;
    IF is_sealed IS DISTINCT FROM FALSE THEN
        RAISE EXCEPTION 'Cannot append account snapshot to sealed purchase' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER purchase_snapshot_insert_guard BEFORE INSERT ON purchase_invoice_account_snapshots
FOR EACH ROW EXECUTE FUNCTION guard_purchase_snapshot_insert();
CREATE TRIGGER purchase_snapshot_immutable BEFORE UPDATE OR DELETE ON purchase_invoice_account_snapshots
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER purchase_snapshot_no_truncate BEFORE TRUNCATE ON purchase_invoice_account_snapshots
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE FUNCTION snapshot_purchase_accounts() RETURNS trigger AS $$
BEGIN
    INSERT INTO purchase_invoice_account_snapshots(company_id,invoice_id,role,account_id)
    SELECT NEW.company_id,NEW.id,m.role,m.account_id
    FROM purchase_account_mappings m WHERE m.company_id=NEW.company_id
    ORDER BY m.role FOR SHARE;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER purchase_snapshot_on_header AFTER INSERT ON purchase_invoices
FOR EACH ROW EXECUTE FUNCTION snapshot_purchase_accounts();

CREATE UNIQUE INDEX purchase_stock_line_ref_unique
ON stock_movements(company_id,reference_id,note)
WHERE reference_type='purchase_invoice';

CREATE FUNCTION guard_purchase_stock_reference() RETURNS trigger AS $$
DECLARE invoice_uuid UUID; is_sealed BOOLEAN;
BEGIN
    IF NEW.reference_type <> 'purchase_invoice' THEN RETURN NEW; END IF;
    BEGIN
        invoice_uuid := NEW.reference_id::uuid;
    EXCEPTION WHEN invalid_text_representation THEN
        RAISE EXCEPTION 'Invalid purchase stock reference' USING ERRCODE='23514';
    END;
    IF NEW.reference_id <> invoice_uuid::text THEN
        RAISE EXCEPTION 'Purchase reference must be canonical UUID' USING ERRCODE='23514';
    END IF;
    SELECT sealed INTO is_sealed FROM purchase_invoices
    WHERE company_id=NEW.company_id AND id=invoice_uuid FOR UPDATE;
    IF is_sealed IS DISTINCT FROM FALSE THEN
        RAISE EXCEPTION 'Cannot add stock movement to sealed or missing purchase' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER purchase_stock_reference_guard BEFORE INSERT ON stock_movements
FOR EACH ROW EXECUTE FUNCTION guard_purchase_stock_reference();

CREATE FUNCTION reconcile_purchase_sources(c UUID, invoice_uuid UUID) RETURNS void AS $$
DECLARE h purchase_invoices%ROWTYPE;
DECLARE inventory_amount NUMERIC; expense_amount NUMERIC;
BEGIN
    SELECT * INTO STRICT h FROM purchase_invoices WHERE company_id=c AND id=invoice_uuid;
    SELECT COALESCE(sum(net_rial) FILTER (WHERE track_inventory),0),
           COALESCE(sum(net_rial) FILTER (WHERE NOT track_inventory),0)
    INTO inventory_amount,expense_amount
    FROM purchase_invoice_lines WHERE company_id=c AND invoice_id=invoice_uuid;

    IF EXISTS (
        WITH required_roles(role,debit,credit) AS (
            VALUES ('inventory',inventory_amount,0::numeric),
                   ('expense',expense_amount,0::numeric),
                   ('input_vat',h.vat_rial::numeric,0::numeric),
                   ('payable',0::numeric,h.total_rial::numeric)
        ), expected AS (
            SELECT s.account_id,r.debit,r.credit FROM required_roles r
            LEFT JOIN purchase_invoice_account_snapshots s
              ON s.company_id=c AND s.invoice_id=invoice_uuid AND s.role=r.role
            WHERE r.debit<>0 OR r.credit<>0
        ), actual AS (
            SELECT account_id,sum(debit_rial) AS debit,sum(credit_rial) AS credit
            FROM journal_lines WHERE company_id=c AND journal_entry_id=h.journal_entry_id
            GROUP BY account_id
        )
        SELECT 1 FROM expected e FULL JOIN actual a ON a.account_id=e.account_id
        WHERE e.account_id IS NULL OR a.account_id IS NULL
           OR e.debit IS DISTINCT FROM a.debit OR e.credit IS DISTINCT FROM a.credit
    ) THEN
        RAISE EXCEPTION 'Purchase account roles do not reconcile to invoice' USING ERRCODE='23514';
    END IF;

    IF EXISTS (
        WITH expected AS (
            SELECT format('line %s',position) AS line_ref,product_id,quantity_milli,net_rial
            FROM purchase_invoice_lines WHERE company_id=c AND invoice_id=invoice_uuid AND track_inventory
        ), actual AS (
            SELECT note AS line_ref,product_id,warehouse_id,direction,quantity_milli,cost_rial,business_date
            FROM stock_movements WHERE company_id=c AND reference_type='purchase_invoice'
                AND reference_id=invoice_uuid::text
        )
        SELECT 1 FROM expected e FULL JOIN actual a USING(line_ref)
        WHERE e.line_ref IS NULL OR a.line_ref IS NULL
           OR e.product_id IS DISTINCT FROM a.product_id
           OR e.quantity_milli IS DISTINCT FROM a.quantity_milli
           OR e.net_rial IS DISTINCT FROM a.cost_rial
           OR a.warehouse_id IS DISTINCT FROM h.warehouse_id
           OR a.direction IS DISTINCT FROM 'in'
           OR a.business_date IS DISTINCT FROM h.business_date
    ) THEN
        RAISE EXCEPTION 'Purchase stock movements do not reconcile to invoice lines' USING ERRCODE='23514';
    END IF;
END;
$$ LANGUAGE plpgsql;

DO $$
DECLARE invoice_row RECORD;
BEGIN
    IF EXISTS (
        SELECT 1 FROM stock_movements m
        WHERE m.reference_type='purchase_invoice' AND NOT EXISTS (
            SELECT 1 FROM purchase_invoices h WHERE h.company_id=m.company_id AND h.id::text=m.reference_id
        )
    ) THEN
        RAISE EXCEPTION 'Orphan historical purchase stock reference: review required' USING ERRCODE='23514';
    END IF;
    FOR invoice_row IN SELECT company_id,id FROM purchase_invoices LOOP
        PERFORM reconcile_purchase_sources(invoice_row.company_id,invoice_row.id);
    END LOOP;
END;
$$;

CREATE OR REPLACE FUNCTION verify_purchase_invoice() RETURNS trigger AS $$
DECLARE h purchase_invoices%ROWTYPE; n BIGINT; s NUMERIC; v NUMERIC; debit_total NUMERIC; credit_total NUMERIC;
BEGIN
 SELECT * INTO h FROM purchase_invoices WHERE company_id=NEW.company_id AND id=NEW.id;
 SELECT count(*),sum(gross_rial-line_discount_rial),sum(net_rial) INTO n,s,v
 FROM purchase_invoice_lines WHERE company_id=h.company_id AND invoice_id=h.id;
 SELECT COALESCE(sum(debit_rial),0),COALESCE(sum(credit_rial),0)
 INTO debit_total,credit_total
 FROM journal_lines WHERE company_id=h.company_id AND journal_entry_id=h.journal_entry_id;
 IF debit_total IS DISTINCT FROM h.total_rial::numeric OR credit_total IS DISTINCT FROM h.total_rial::numeric
 THEN RAISE EXCEPTION 'Purchase journal amount does not reconcile to invoice total' USING ERRCODE='23514';
 END IF;
 IF NOT h.sealed OR n=0 OR s IS DISTINCT FROM h.subtotal_rial::numeric OR v IS DISTINCT FROM h.net_rial::numeric
    OR NOT EXISTS (SELECT 1 FROM purchase_invoice_commands WHERE company_id=h.company_id AND id=h.id)
    OR NOT EXISTS (SELECT 1 FROM journal_entries WHERE company_id=h.company_id AND id=h.journal_entry_id AND sealed AND business_date=h.business_date)
 THEN RAISE EXCEPTION 'Purchase invoice is incomplete or inconsistent' USING ERRCODE='23514';
 END IF;
 PERFORM reconcile_purchase_sources(h.company_id,h.id);
 RETURN NULL;
END;
$$ LANGUAGE plpgsql;


